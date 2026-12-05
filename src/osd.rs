use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW,
    EndPaint, FillRect, InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor,
    DT_CALCRECT, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FW_BOLD, FW_MEDIUM,
    PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetForegroundWindow, GetGUIThreadInfo,
    GetWindowThreadProcessId, KillTimer, RegisterClassW, SetLayeredWindowAttributes, SetTimer,
    SetWindowPos, ShowWindow, SystemParametersInfoW, GUITHREADINFO, HWND_TOPMOST, LWA_ALPHA,
    LWA_COLORKEY, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_DESTROY, WM_PAINT,
    WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::config::OsdPosition;

const OSD_CLASS_NAME: &str = "PimpidMiniOsdClass";
const TIMER_HOLD: usize = 1001;
const TIMER_FADE: usize = 1002;

/// Magenta key color rendered 100% transparent outside the rounded pill.
const TRANSPARENT_KEY: COLORREF = rgb(255, 0, 255);

#[inline]
pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdBadgeStyle {
    Thai,     // Emerald green
    English,  // Sky blue
    Amber,    // Manual / Undo / Mode notice
    Muted,    // Disabled notice
}

impl OsdBadgeStyle {
    fn color(self) -> COLORREF {
        match self {
            OsdBadgeStyle::Thai => rgb(16, 185, 129),
            OsdBadgeStyle::English => rgb(59, 130, 246),
            OsdBadgeStyle::Amber => rgb(245, 158, 11),
            OsdBadgeStyle::Muted => rgb(100, 116, 139),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OsdPayload {
    pub badge: String,
    pub style: OsdBadgeStyle,
    pub main_text: String,
    pub hint_text: String,
    pub position: OsdPosition,
    pub duration_ms: u32,
    pub max_opacity: u8,
}

struct OsdState {
    payload: OsdPayload,
    current_alpha: u8,
}

static OSD_STATE: OnceLock<Mutex<OsdState>> = OnceLock::new();

fn state_lock() -> &'static Mutex<OsdState> {
    OSD_STATE.get_or_init(|| {
        Mutex::new(OsdState {
            payload: OsdPayload {
                badge: "TH".into(),
                style: OsdBadgeStyle::Thai,
                main_text: String::new(),
                hint_text: String::new(),
                position: OsdPosition::Caret,
                duration_ms: 1600,
                max_opacity: 235,
            },
            current_alpha: 235,
        })
    })
}

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub unsafe fn create_osd_window() -> HWND {
    let hinstance = GetModuleHandleW(null());
    let class_w = to_wide(OSD_CLASS_NAME);

    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(osd_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_w.as_ptr(),
    };
    RegisterClassW(&wc);

    let ex_style =
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT;
    let hwnd = CreateWindowExW(
        ex_style,
        class_w.as_ptr(),
        to_wide("Pimpid OSD").as_ptr(),
        WS_POPUP,
        0,
        0,
        260,
        40,
        null_mut(),
        null_mut(),
        hinstance,
        null(),
    );

    if !hwnd.is_null() {
        SetLayeredWindowAttributes(hwnd, TRANSPARENT_KEY, 0, LWA_COLORKEY | LWA_ALPHA);
    }
    hwnd
}

pub unsafe fn show_osd(osd_hwnd: HWND, payload: OsdPayload) {
    if osd_hwnd.is_null() {
        return;
    }

    let alpha = payload.max_opacity;
    let duration = payload.duration_ms.max(400);
    let pos_mode = payload.position;

    // Measure required width dynamically
    let (win_w, win_h) = measure_osd_size(osd_hwnd, &payload);
    let (x, y) = resolve_osd_coordinates(pos_mode, win_w, win_h);

    if let Ok(mut st) = state_lock().lock() {
        st.payload = payload;
        st.current_alpha = alpha;
    }

    KillTimer(osd_hwnd, TIMER_HOLD);
    KillTimer(osd_hwnd, TIMER_FADE);

    SetLayeredWindowAttributes(osd_hwnd, TRANSPARENT_KEY, alpha, LWA_COLORKEY | LWA_ALPHA);
    SetWindowPos(
        osd_hwnd,
        HWND_TOPMOST,
        x,
        y,
        win_w,
        win_h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    InvalidateRect(osd_hwnd, null(), 1);
    SetTimer(osd_hwnd, TIMER_HOLD, duration, None);
}

unsafe fn measure_osd_size(hwnd: HWND, payload: &OsdPayload) -> (i32, i32) {
    let hdc = windows_sys::Win32::Graphics::Gdi::GetDC(hwnd);
    if hdc.is_null() {
        return (280, 42);
    }

    let font_main = CreateFontW(
        -18,
        0,
        0,
        0,
        FW_MEDIUM as i32,
        0,
        0,
        0,
        1,
        0,
        0,
        5, // CLEARTYPE_QUALITY
        0,
        to_wide("Leelawadee UI").as_ptr(),
    );
    let old_font = SelectObject(hdc, font_main);

    let mut rc_main = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut main_w = to_wide(&payload.main_text);
    let main_len = main_w.len().saturating_sub(1) as i32;
    DrawTextW(
        hdc,
        main_w.as_mut_ptr(),
        main_len,
        &mut rc_main,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );

    let mut hint_px = 0;
    if !payload.hint_text.is_empty() {
        let font_hint = CreateFontW(
            -13,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            to_wide("Segoe UI").as_ptr(),
        );
        SelectObject(hdc, font_hint);
        let mut rc_hint = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let mut hint_w = to_wide(&payload.hint_text);
        let hint_len = hint_w.len().saturating_sub(1) as i32;
        DrawTextW(
            hdc,
            hint_w.as_mut_ptr(),
            hint_len,
            &mut rc_hint,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        hint_px = (rc_hint.right - rc_hint.left) + 14;
        SelectObject(hdc, font_main);
        DeleteObject(font_hint);
    }

    SelectObject(hdc, old_font);
    DeleteObject(font_main);
    windows_sys::Win32::Graphics::Gdi::ReleaseDC(hwnd, hdc);

    let badge_px = 48;
    let total_w = (badge_px + (rc_main.right - rc_main.left) + hint_px + 34).clamp(160, 620);
    (total_w, 42)
}

unsafe fn resolve_osd_coordinates(mode: OsdPosition, win_w: i32, win_h: i32) -> (i32, i32) {
    let mut work_area = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        (&mut work_area as *mut RECT).cast(),
        0,
    );

    if mode == OsdPosition::Caret {
        if let Some((cx, cy)) = query_active_caret_screen_pos() {
            let x = cx.clamp(work_area.left + 12, (work_area.right - win_w - 12).max(12));
            let mut y = cy - win_h - 10;
            if y < work_area.top + 8 {
                y = cy + 26;
            }
            y = y.clamp(work_area.top + 8, (work_area.bottom - win_h - 8).max(8));
            return (x, y);
        }
    }

    // Bottom-right corner cleanly above Taskbar
    let x = (work_area.right - win_w - 20).max(work_area.left + 12);
    let y = (work_area.bottom - win_h - 18).max(work_area.top + 12);
    (x, y)
}

unsafe fn query_active_caret_screen_pos() -> Option<(i32, i32)> {
    let fg = GetForegroundWindow();
    if fg.is_null() {
        return None;
    }
    let tid = GetWindowThreadProcessId(fg, null_mut());
    if tid == 0 {
        return None;
    }
    let mut gui: GUITHREADINFO = std::mem::zeroed();
    gui.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
    if GetGUIThreadInfo(tid, &mut gui) == 0 || gui.hwndCaret.is_null() {
        return None;
    }
    if gui.rcCaret.left == 0 && gui.rcCaret.top == 0 && gui.rcCaret.bottom == 0 {
        return None;
    }
    let mut pt = POINT {
        x: gui.rcCaret.left,
        y: gui.rcCaret.top,
    };
    if ClientToScreen(gui.hwndCaret, &mut pt) == 0 {
        return None;
    }
    if pt.x <= 0 && pt.y <= 0 {
        return None;
    }
    Some((pt.x, pt.y))
}

unsafe extern "system" fn osd_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            if wparam == TIMER_HOLD {
                KillTimer(hwnd, TIMER_HOLD);
                SetTimer(hwnd, TIMER_FADE, 25, None);
            } else if wparam == TIMER_FADE {
                let mut hide_now = false;
                let mut next_alpha = 0u8;
                if let Ok(mut st) = state_lock().lock() {
                    if st.current_alpha <= 28 {
                        st.current_alpha = 0;
                        hide_now = true;
                    } else {
                        st.current_alpha -= 28;
                        next_alpha = st.current_alpha;
                    }
                }
                if hide_now {
                    KillTimer(hwnd, TIMER_FADE);
                    ShowWindow(hwnd, SW_HIDE);
                } else {
                    SetLayeredWindowAttributes(
                        hwnd,
                        TRANSPARENT_KEY,
                        next_alpha,
                        LWA_COLORKEY | LWA_ALPHA,
                    );
                }
            }
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_null() {
                let mut client = RECT {
                    left: 0,
                    top: 0,
                    right: 280,
                    bottom: 42,
                };
                windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client);

                // 1. Fill transparent colorkey outside pill
                let key_brush = CreateSolidBrush(TRANSPARENT_KEY);
                FillRect(hdc, &client, key_brush);
                DeleteObject(key_brush);

                let payload = state_lock().lock().ok().map(|s| s.payload.clone());
                if let Some(p) = payload {
                    // 2. Draw sleek dark slate rounded pill
                    let bg_brush = CreateSolidBrush(rgb(24, 26, 35));
                    let border_pen = CreatePen(PS_SOLID, 1, rgb(64, 70, 92));
                    let old_brush = SelectObject(hdc, bg_brush);
                    let old_pen = SelectObject(hdc, border_pen);
                    RoundRect(hdc, 0, 0, client.right, client.bottom, 16, 16);

                    // 3. Draw colored language/status badge on the left
                    let badge_color = p.style.color();
                    let badge_brush = CreateSolidBrush(badge_color);
                    let badge_pen = CreatePen(PS_SOLID, 1, badge_color);
                    SelectObject(hdc, badge_brush);
                    SelectObject(hdc, badge_pen);
                    RoundRect(hdc, 7, 7, 47, client.bottom - 7, 10, 10);

                    SetBkMode(hdc, TRANSPARENT as i32);

                    // Badge text
                    let font_badge = CreateFontW(
                        -13,
                        0,
                        0,
                        0,
                        FW_BOLD as i32,
                        0,
                        0,
                        0,
                        1,
                        0,
                        0,
                        5,
                        0,
                        to_wide("Segoe UI").as_ptr(),
                    );
                    let old_font = SelectObject(hdc, font_badge);
                    SetTextColor(hdc, rgb(255, 255, 255));
                    let mut rc_badge = RECT {
                        left: 7,
                        top: 7,
                        right: 47,
                        bottom: client.bottom - 7,
                    };
                    let mut badge_w = to_wide(&p.badge);
                    let badge_len = badge_w.len().saturating_sub(1) as i32;
                    DrawTextW(
                        hdc,
                        badge_w.as_mut_ptr(),
                        badge_len,
                        &mut rc_badge,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );

                    // Main conversion text
                    let font_main = CreateFontW(
                        -18,
                        0,
                        0,
                        0,
                        FW_MEDIUM as i32,
                        0,
                        0,
                        0,
                        1,
                        0,
                        0,
                        5,
                        0,
                        to_wide("Leelawadee UI").as_ptr(),
                    );
                    SelectObject(hdc, font_main);
                    SetTextColor(hdc, rgb(245, 247, 250));

                    let mut rc_main = RECT {
                        left: 56,
                        top: 0,
                        right: client.right - 12,
                        bottom: client.bottom,
                    };
                    let mut main_w = to_wide(&p.main_text);
                    let main_len = main_w.len().saturating_sub(1) as i32;
                    DrawTextW(
                        hdc,
                        main_w.as_mut_ptr(),
                        main_len,
                        &mut rc_main,
                        DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );

                    // Optional subtle hint on the right
                    if !p.hint_text.is_empty() {
                        let font_hint = CreateFontW(
                            -12,
                            0,
                            0,
                            0,
                            400,
                            0,
                            0,
                            0,
                            1,
                            0,
                            0,
                            5,
                            0,
                            to_wide("Segoe UI").as_ptr(),
                        );
                        SelectObject(hdc, font_hint);
                        SetTextColor(hdc, rgb(148, 163, 184));
                        let mut rc_hint = RECT {
                            left: 56,
                            top: 0,
                            right: client.right - 12,
                            bottom: client.bottom,
                        };
                        let mut hint_w = to_wide(&p.hint_text);
                        let hint_len = hint_w.len().saturating_sub(1) as i32;
                        DrawTextW(
                            hdc,
                            hint_w.as_mut_ptr(),
                            hint_len,
                            &mut rc_hint,
                            0x00000002 /* DT_RIGHT */ | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                        SelectObject(hdc, font_main);
                        DeleteObject(font_hint);
                    }

                    SelectObject(hdc, old_font);
                    DeleteObject(font_badge);
                    DeleteObject(font_main);

                    SelectObject(hdc, old_brush);
                    SelectObject(hdc, old_pen);
                    DeleteObject(badge_brush);
                    DeleteObject(badge_pen);
                    DeleteObject(bg_brush);
                    DeleteObject(border_pen);
                }

                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_DESTROY => 0,
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
