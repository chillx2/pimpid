#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::fs;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, GetDeviceCaps,
    GetStockObject, InvalidateRect, ReleaseDC, RoundRect, ScreenToClient, SelectObject, SetBkMode,
    SetTextColor, UpdateWindow, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, HDC, HFONT, LOGPIXELSX, NULL_BRUSH, PAINTSTRUCT,
    PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyIcon, DispatchMessageW, DrawIconEx,
    FindWindowW, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, LoadCursorW,
    LoadImageW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, SetCursor, ShowWindow,
    TranslateMessage, DI_NORMAL, HICON, IDC_ARROW, IDC_HAND, IMAGE_ICON, MB_ICONERROR, MB_OK, MSG,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_SETCURSOR, WNDCLASSW, WS_CAPTION, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const EMBEDDED_APP_EXE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/embedded_pimpid.exe"));

const UNINSTALL_REG_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Pimpid";
const RUN_REG_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_REG_NAME: &str = "Pimpid";
const SETUP_CLASS_NAME: &str = "PimpidModernSetupWizardClass";

#[inline]
const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WizardPage {
    Configure,
    Completed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitZone {
    None,
    ChkStartup,
    ChkStartMenu,
    ChkDesktop,
    ChkLaunchNow,
    BtnPrimary,
    BtnCancel,
}

struct SetupUiState {
    scale: f32,
    page: WizardPage,
    is_upgrade: bool,
    install_dir: PathBuf,
    opt_startup: bool,
    opt_start_menu: bool,
    opt_desktop: bool, // FALSE by default per user preference ("ไม่ต้องทำ shortcut desktop")
    opt_launch_now: bool,
    hover: HitZone,
    logo_icon: HICON,
}

unsafe impl Send for SetupUiState {}

static SETUP_STATE: Mutex<Option<SetupUiState>> = Mutex::new(None);

fn default_install_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local).join("Programs").join("Pimpid")
    } else {
        PathBuf::from("C:\\Pimpid")
    }
}

fn resolve_payload_bytes() -> Result<Vec<u8>, String> {
    if EMBEDDED_APP_EXE.len() >= 65_536 && &EMBEDDED_APP_EXE[0..2] == b"MZ" {
        return Ok(EMBEDDED_APP_EXE.to_vec());
    }
    // Fallback during local dev if someone runs non-bundled `Pimpid-Setup.exe` next to `pimpid.exe`
    if let Ok(self_exe) = std::env::current_exe() {
        if let Some(dir) = self_exe.parent() {
            let sibling = dir.join("pimpid.exe");
            if sibling.exists() {
                if let Ok(bytes) = fs::read(&sibling) {
                    if bytes.len() >= 65_536 && &bytes[0..2] == b"MZ" {
                        return Ok(bytes);
                    }
                }
            }
        }
    }
    Err("ไม่พบข้อมูลโปรแกรม pimpid.exe ที่ฝังอยู่ในตัวติดตั้ง (กรุณาสร้างด้วย build-installer.ps1)".into())
}

unsafe fn stop_running_pimpid() {
    let cls = to_wide("PimpidTrayHostClass");
    for _ in 0..18 {
        let hwnd = FindWindowW(cls.as_ptr(), null());
        if hwnd.is_null() {
            break;
        }
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
        thread::sleep(Duration::from_millis(120));
    }
}

unsafe fn set_startup_registry(exe_path: &Path, enable: bool) {
    let mut hkey: HKEY = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        to_wide(RUN_REG_PATH).as_ptr(),
        0,
        KEY_WRITE,
        &mut hkey,
    ) != 0
    {
        return;
    }
    let val_name = to_wide(RUN_REG_NAME);
    if enable {
        let quoted = format!("\"{}\"", exe_path.display());
        let data = to_wide(&quoted);
        RegSetValueExW(
            hkey,
            val_name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr() as *const u8,
            (data.len() * 2) as u32,
        );
    } else {
        RegDeleteValueW(hkey, val_name.as_ptr());
    }
    RegCloseKey(hkey);
}

unsafe fn register_uninstaller(install_dir: &Path, exe_path: &Path) {
    let mut hkey: HKEY = null_mut();
    if RegCreateKeyExW(
        HKEY_CURRENT_USER,
        to_wide(UNINSTALL_REG_KEY).as_ptr(),
        0,
        null_mut(),
        0,
        KEY_WRITE,
        null(),
        &mut hkey,
        null_mut(),
    ) != 0
    {
        return;
    }

    let set_str = |name: &str, val: &str| {
        let n = to_wide(name);
        let v = to_wide(val);
        RegSetValueExW(
            hkey,
            n.as_ptr(),
            0,
            REG_SZ,
            v.as_ptr() as *const u8,
            (v.len() * 2) as u32,
        );
    };
    let set_dword = |name: &str, val: u32| {
        let n = to_wide(name);
        RegSetValueExW(hkey, n.as_ptr(), 0, REG_DWORD, &val as *const u32 as *const u8, 4);
    };

    let exe_s = exe_path.to_string_lossy();
    set_str("DisplayName", "Pimpid (พิมพ์ผิด)");
    set_str("DisplayVersion", APP_VERSION);
    set_str("Publisher", "Pimpid Contributors");
    set_str("DisplayIcon", &format!("{exe_s},0"));
    set_str("InstallLocation", &install_dir.to_string_lossy());
    set_str("UninstallString", &format!("\"{exe_s}\" --uninstall"));
    set_str(
        "QuietUninstallString",
        &format!("\"{exe_s}\" --uninstall-silent"),
    );
    set_dword("NoModify", 1);
    set_dword("NoRepair", 1);
    set_dword("EstimatedSize", 2600);

    RegCloseKey(hkey);
}

unsafe fn create_windows_shortcut(lnk_path: &Path, target_exe: &Path, work_dir: &Path) {
    if let Some(parent) = lnk_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let escape_ps = |p: &Path| p.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut('{}'); \
         $s.TargetPath = '{}'; \
         $s.WorkingDirectory = '{}'; \
         $s.IconLocation = '{},0'; \
         $s.Description = 'Pimpid (พิมพ์ผิด) — ผู้ช่วยแก้พิมพ์ผิดภาษา ไทย/อังกฤษ อัตโนมัติ'; \
         $s.Save()",
        escape_ps(lnk_path),
        escape_ps(target_exe),
        escape_ps(work_dir),
        escape_ps(target_exe),
    );
    let cmd = format!(
        "powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -Command \"{script}\""
    );
    let mut cmd_w = to_wide(&cmd);
    let mut si: STARTUPINFOW = zeroed();
    si.cb = size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = zeroed();
    if CreateProcessW(
        null(),
        cmd_w.as_mut_ptr(),
        null(),
        null(),
        FALSE,
        CREATE_NO_WINDOW,
        null(),
        null(),
        &si,
        &mut pi,
    ) != FALSE
    {
        WaitForSingleObject(pi.hProcess, 4_000);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }
}

unsafe fn launch_installed_app(exe_path: &Path, install_dir: &Path, updated_to: Option<&str>) {
    let cmd = match updated_to {
        Some(ver) => format!("\"{}\" --updated-to {ver}", exe_path.display()),
        None => format!("\"{}\"", exe_path.display()),
    };
    let mut cmd_w = to_wide(&cmd);
    let dir_w = to_wide(&install_dir.to_string_lossy());
    let mut si: STARTUPINFOW = zeroed();
    si.cb = size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = zeroed();
    if CreateProcessW(
        null(),
        cmd_w.as_mut_ptr(),
        null(),
        null(),
        FALSE,
        0,
        null(),
        dir_w.as_ptr(),
        &si,
        &mut pi,
    ) != FALSE
    {
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }
}

unsafe fn perform_installation(
    install_dir: &Path,
    enable_startup: bool,
    create_start_menu: bool,
    create_desktop: bool,
) -> Result<PathBuf, String> {
    let payload = resolve_payload_bytes()?;

    stop_running_pimpid();

    fs::create_dir_all(install_dir)
        .map_err(|e| format!("ไม่สามารถสร้างโฟลเดอร์ติดตั้ง {} ได้: {e}", install_dir.display()))?;
    let _ = fs::create_dir_all(install_dir.join("dict"));

    let target_exe = install_dir.join("pimpid.exe");

    // Write atomically via `.tmp` if existing binary is still releasing handle
    let tmp_exe = install_dir.join("pimpid.setup.tmp");
    fs::write(&tmp_exe, &payload)
        .map_err(|e| format!("ไม่สามารถคัดลอกไฟล์โปรแกรมลงเครื่องได้: {e}"))?;

    let mut replaced = false;
    for _ in 0..15 {
        let _ = fs::remove_file(&target_exe);
        if fs::rename(&tmp_exe, &target_exe).is_ok() {
            replaced = true;
            break;
        }
        thread::sleep(Duration::from_millis(150));
    }
    if !replaced {
        let _ = fs::remove_file(&tmp_exe);
        return Err("ไม่สามารถเขียนทับไฟล์ pimpid.exe เดิมได้ (กรุณาปิดโปรแกรม Pimpid แล้วลองอีกครั้ง)".into());
    }

    register_uninstaller(install_dir, &target_exe);
    set_startup_registry(&target_exe, enable_startup);

    if create_start_menu {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let lnk = PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
                .join("Pimpid (พิมพ์ผิด).lnk");
            create_windows_shortcut(&lnk, &target_exe, install_dir);
        }
    }

    if create_desktop {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let lnk = PathBuf::from(profile)
                .join("Desktop")
                .join("Pimpid (พิมพ์ผิด).lnk");
            create_windows_shortcut(&lnk, &target_exe, install_dir);
        }
    }

    Ok(target_exe)
}

#[inline]
fn sc(v: i32, scale: f32) -> i32 {
    ((v as f32) * scale).round() as i32
}

struct LayoutRects {
    chk_startup: RECT,
    chk_start_menu: RECT,
    chk_desktop: RECT,
    chk_launch: RECT,
    btn_primary: RECT,
    btn_cancel: RECT,
}

fn compute_layout(client_w: i32, client_h: i32, scale: f32, page: WizardPage) -> LayoutRects {
    let pad = sc(24, scale);
    let row_h = sc(34, scale);
    let start_y = sc(178, scale);

    let mk_row = |idx: i32| RECT {
        left: pad,
        top: start_y + idx * sc(38, scale),
        right: client_w - pad,
        bottom: start_y + idx * sc(38, scale) + row_h,
    };

    let footer_y = client_h - sc(56, scale);
    let btn_h = sc(38, scale);

    match page {
        WizardPage::Configure => LayoutRects {
            chk_startup: mk_row(0),
            chk_start_menu: mk_row(1),
            chk_desktop: mk_row(2),
            chk_launch: mk_row(3),
            btn_primary: RECT {
                left: client_w - pad - sc(168, scale),
                top: footer_y,
                right: client_w - pad,
                bottom: footer_y + btn_h,
            },
            btn_cancel: RECT {
                left: client_w - pad - sc(168, scale) - sc(104, scale),
                top: footer_y,
                right: client_w - pad - sc(178, scale),
                bottom: footer_y + btn_h,
            },
        },
        WizardPage::Completed => LayoutRects {
            chk_startup: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            chk_start_menu: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            chk_desktop: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            chk_launch: RECT {
                left: pad,
                top: sc(292, scale),
                right: client_w - pad,
                bottom: sc(292, scale) + row_h,
            },
            btn_primary: RECT {
                left: client_w - pad - sc(168, scale),
                top: footer_y,
                right: client_w - pad,
                bottom: footer_y + btn_h,
            },
            btn_cancel: RECT { left: 0, top: 0, right: 0, bottom: 0 },
        },
    }
}

fn pt_in_rect(pt: POINT, r: RECT) -> bool {
    r.right > r.left && pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

fn hit_test(st: &SetupUiState, client_w: i32, client_h: i32, pt: POINT) -> HitZone {
    let l = compute_layout(client_w, client_h, st.scale, st.page);
    if pt_in_rect(pt, l.btn_primary) {
        HitZone::BtnPrimary
    } else if pt_in_rect(pt, l.btn_cancel) {
        HitZone::BtnCancel
    } else if pt_in_rect(pt, l.chk_startup) {
        HitZone::ChkStartup
    } else if pt_in_rect(pt, l.chk_start_menu) {
        HitZone::ChkStartMenu
    } else if pt_in_rect(pt, l.chk_desktop) {
        HitZone::ChkDesktop
    } else if pt_in_rect(pt, l.chk_launch) {
        HitZone::ChkLaunchNow
    } else {
        HitZone::None
    }
}

unsafe fn make_font(px: i32, weight: i32) -> HFONT {
    CreateFontW(
        -px,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1,
        0,
        0,
        5, // CLEARTYPE_QUALITY
        0,
        to_wide("Segoe UI").as_ptr(),
    )
}

unsafe fn draw_text_str(hdc: HDC, text: &str, mut rc: RECT, flags: u32, color: u32, font: HFONT) {
    let old_font = SelectObject(hdc, font as *mut _);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, color);
    let mut w = to_wide(text);
    let len = (w.len().saturating_sub(1)) as i32;
    DrawTextW(hdc, w.as_mut_ptr(), len, &mut rc, flags | DT_NOPREFIX);
    SelectObject(hdc, old_font);
}

unsafe fn fill_round_rect(
    hdc: HDC,
    rc: RECT,
    radius: i32,
    fill_color: u32,
    border_color: u32,
    border_px: i32,
) {
    let brush = CreateSolidBrush(fill_color);
    let pen = CreatePen(PS_SOLID, border_px, border_color);
    let old_b = SelectObject(hdc, brush as *mut _);
    let old_p = SelectObject(hdc, pen as *mut _);
    RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    DeleteObject(brush as *mut _);
    DeleteObject(pen as *mut _);
}

unsafe fn draw_checkbox_row(
    hdc: HDC,
    rc: RECT,
    checked: bool,
    hovered: bool,
    label: &str,
    scale: f32,
    font_body: HFONT,
    font_check: HFONT,
) {
    if hovered {
        fill_round_rect(
            hdc,
            rc,
            sc(8, scale),
            rgb(241, 245, 249),
            rgb(226, 232, 240),
            1,
        );
    }

    let box_sz = sc(20, scale);
    let box_x = rc.left + sc(8, scale);
    let box_y = rc.top + ((rc.bottom - rc.top) - box_sz) / 2;
    let box_rc = RECT {
        left: box_x,
        top: box_y,
        right: box_x + box_sz,
        bottom: box_y + box_sz,
    };

    if checked {
        fill_round_rect(
            hdc,
            box_rc,
            sc(5, scale),
            rgb(16, 185, 129),
            rgb(5, 150, 105),
            1,
        );
        draw_text_str(
            hdc,
            "✓",
            box_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            rgb(255, 255, 255),
            font_check,
        );
    } else {
        fill_round_rect(
            hdc,
            box_rc,
            sc(5, scale),
            rgb(255, 255, 255),
            rgb(148, 163, 184),
            1,
        );
    }

    let text_rc = RECT {
        left: box_rc.right + sc(12, scale),
        top: rc.top,
        right: rc.right - sc(8, scale),
        bottom: rc.bottom,
    };
    draw_text_str(
        hdc,
        label,
        text_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        rgb(15, 23, 42),
        font_body,
    );
}

unsafe fn paint_wizard(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let screen_hdc = BeginPaint(hwnd, &mut ps);

    let mut client: RECT = zeroed();
    GetClientRect(hwnd, &mut client);
    let cw = client.right - client.left;
    let ch = client.bottom - client.top;

    // Double-buffered painting for silky-smooth zero-flicker hover states
    let mem_dc = CreateCompatibleDC(screen_hdc);
    let mem_bmp = CreateCompatibleBitmap(screen_hdc, cw, ch);
    let old_bmp = SelectObject(mem_dc, mem_bmp as *mut _);

    if let Ok(guard) = SETUP_STATE.lock() {
        if let Some(st) = guard.as_ref() {
            let s = st.scale;
            let pad = sc(24, s);

            // 1. Clean slate-white window background
            let bg_brush = CreateSolidBrush(rgb(248, 250, 252));
            FillRect(mem_dc, &client, bg_brush);
            DeleteObject(bg_brush as *mut _);

            // 2. Deep Midnight-Navy Hero Header (`#0F172A`)
            let header_h = sc(108, s);
            let header_rc = RECT {
                left: 0,
                top: 0,
                right: cw,
                bottom: header_h,
            };
            let hdr_brush = CreateSolidBrush(rgb(15, 23, 42));
            FillRect(mem_dc, &header_rc, hdr_brush);
            DeleteObject(hdr_brush as *mut _);

            // Emerald accent line below header
            let accent_rc = RECT {
                left: 0,
                top: header_h,
                right: cw,
                bottom: header_h + sc(3, s),
            };
            let acc_brush = CreateSolidBrush(rgb(16, 185, 129));
            FillRect(mem_dc, &accent_rc, acc_brush);
            DeleteObject(acc_brush as *mut _);

            // Draw custom Pimpid Logo (`A ↔ ก`)
            let icon_sz = sc(68, s);
            let icon_x = pad;
            let icon_y = (header_h - icon_sz) / 2;
            if !st.logo_icon.is_null() {
                DrawIconEx(
                    mem_dc,
                    icon_x,
                    icon_y,
                    st.logo_icon,
                    icon_sz,
                    icon_sz,
                    0,
                    null_mut(),
                    DI_NORMAL,
                );
            }

            let font_title = make_font(sc(21, s), FW_BOLD as i32);
            let font_sub = make_font(sc(13, s), FW_NORMAL as i32);
            let font_body = make_font(sc(14, s), FW_NORMAL as i32);
            let font_bold = make_font(sc(14, s), FW_SEMIBOLD as i32);
            let font_small = make_font(sc(12, s), FW_NORMAL as i32);
            let font_check = make_font(sc(14, s), FW_BOLD as i32);

            let title_x = icon_x + icon_sz + sc(18, s);
            let title_text = match (st.page, st.is_upgrade) {
                (WizardPage::Completed, _) => format!("ติดตั้ง Pimpid v{APP_VERSION} สำเร็จแล้ว!"),
                (_, true) => format!("อัปเดต Pimpid (พิมพ์ผิด) v{APP_VERSION}"),
                (_, false) => format!("ติดตั้ง Pimpid (พิมพ์ผิด) v{APP_VERSION}"),
            };
            draw_text_str(
                mem_dc,
                &title_text,
                RECT {
                    left: title_x,
                    top: sc(24, s),
                    right: cw - pad,
                    bottom: sc(56, s),
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                rgb(255, 255, 255),
                font_title,
            );
            draw_text_str(
                mem_dc,
                "แก้พิมพ์ผิดภาษา ไทย ↔ อังกฤษ อัตโนมัติ • รองรับแจ้งเตือนและอัปเดตเวอร์ชันในคลิกเดียว",
                RECT {
                    left: title_x,
                    top: sc(58, s),
                    right: cw - pad,
                    bottom: sc(86, s),
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                rgb(110, 231, 183),
                font_sub,
            );

            let layout = compute_layout(cw, ch, s, st.page);

            match st.page {
                WizardPage::Configure => {
                    // Destination info card
                    let info_rc = RECT {
                        left: pad,
                        top: sc(124, s),
                        right: cw - pad,
                        bottom: sc(168, s),
                    };
                    fill_round_rect(
                        mem_dc,
                        info_rc,
                        sc(8, s),
                        rgb(255, 255, 255),
                        rgb(226, 232, 240),
                        1,
                    );
                    let loc_text = format!(
                        "โฟลเดอร์ติดตั้ง: {}   (ไม่ต้องใช้สิทธิ์ Admin)",
                        st.install_dir.display()
                    );
                    draw_text_str(
                        mem_dc,
                        &loc_text,
                        RECT {
                            left: info_rc.left + sc(12, s),
                            top: info_rc.top,
                            right: info_rc.right - sc(12, s),
                            bottom: info_rc.bottom,
                        },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                        rgb(71, 85, 105),
                        font_small,
                    );

                    draw_checkbox_row(
                        mem_dc,
                        layout.chk_startup,
                        st.opt_startup,
                        st.hover == HitZone::ChkStartup,
                        "เริ่มทำงานอัตโนมัติเมื่อเปิดเครื่อง Windows (แนะนำ)",
                        s,
                        font_body,
                        font_check,
                    );
                    draw_checkbox_row(
                        mem_dc,
                        layout.chk_start_menu,
                        st.opt_start_menu,
                        st.hover == HitZone::ChkStartMenu,
                        "เพิ่มโปรแกรมในเมนู Start ของ Windows (ค้นหาชื่อ Pimpid ได้สะดวก)",
                        s,
                        font_body,
                        font_check,
                    );
                    draw_checkbox_row(
                        mem_dc,
                        layout.chk_desktop,
                        st.opt_desktop,
                        st.hover == HitZone::ChkDesktop,
                        "สร้างไอคอนโลโก้โปรแกรมบนหน้าจอ Desktop (เลือกได้)",
                        s,
                        font_body,
                        font_check,
                    );
                    draw_checkbox_row(
                        mem_dc,
                        layout.chk_launch,
                        st.opt_launch_now,
                        st.hover == HitZone::ChkLaunchNow,
                        "เปิดใช้งาน Pimpid ทันทีหลังติดตั้งเสร็จ",
                        s,
                        font_body,
                        font_check,
                    );
                }
                WizardPage::Completed => {
                    let card_rc = RECT {
                        left: pad,
                        top: sc(126, s),
                        right: cw - pad,
                        bottom: sc(282, s),
                    };
                    fill_round_rect(
                        mem_dc,
                        card_rc,
                        sc(10, s),
                        rgb(255, 255, 255),
                        rgb(203, 213, 225),
                        1,
                    );

                    let tips = "ติดตั้งเสร็จสมบูรณ์! โปรแกรมจะทำงานอยู่บน System Tray มุมขวาล่าง และแจ้งเตือนอัตโนมัติเมื่อมีเวอร์ชันใหม่\n\n\
                        ปุ่มลัดที่ใช้งานบ่อย:\n\
                        • Shift + Backspace  —  ย้อนกลับคำที่เพิ่งแก้ หรือสั่งสลับภาษาคำที่กำลังพิมพ์\n\
                        • Shift + Caps Lock   —  สลับภาษาข้อความที่ลากคลุมดำไว้\n\
                        • Ctrl + Caps Lock    —  สลับโหมด อัตโนมัติ (Auto) ↔ กดสลับเอง (Manual)";
                    draw_text_str(
                        mem_dc,
                        tips,
                        RECT {
                            left: card_rc.left + sc(16, s),
                            top: card_rc.top + sc(14, s),
                            right: card_rc.right - sc(16, s),
                            bottom: card_rc.bottom - sc(12, s),
                        },
                        DT_LEFT | DT_WORDBREAK,
                        rgb(30, 41, 59),
                        font_body,
                    );

                    draw_checkbox_row(
                        mem_dc,
                        layout.chk_launch,
                        st.opt_launch_now,
                        st.hover == HitZone::ChkLaunchNow,
                        "เปิดใช้งาน Pimpid บน System Tray ทันทีเมื่อกดปุ่มเสร็จสิ้น",
                        s,
                        font_body,
                        font_check,
                    );
                }
            }

            // Footer divider line
            let footer_line_y = ch - sc(68, s);
            let line_rc = RECT {
                left: 0,
                top: footer_line_y,
                right: cw,
                bottom: footer_line_y + 1,
            };
            let line_brush = CreateSolidBrush(rgb(226, 232, 240));
            FillRect(mem_dc, &line_rc, line_brush);
            DeleteObject(line_brush as *mut _);

            // Cancel button (only on Configure page)
            if st.page == WizardPage::Configure {
                let cancel_bg = if st.hover == HitZone::BtnCancel {
                    rgb(226, 232, 240)
                } else {
                    rgb(255, 255, 255)
                };
                fill_round_rect(
                    mem_dc,
                    layout.btn_cancel,
                    sc(8, s),
                    cancel_bg,
                    rgb(203, 213, 225),
                    1,
                );
                draw_text_str(
                    mem_dc,
                    "ยกเลิก",
                    layout.btn_cancel,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    rgb(51, 65, 85),
                    font_body,
                );
            }

            // Primary emerald button
            let pri_bg = if st.hover == HitZone::BtnPrimary {
                rgb(5, 150, 105)
            } else {
                rgb(16, 185, 129)
            };
            fill_round_rect(
                mem_dc,
                layout.btn_primary,
                sc(8, s),
                pri_bg,
                rgb(4, 120, 87),
                1,
            );
            let pri_label = match (st.page, st.is_upgrade) {
                (WizardPage::Completed, _) => "เสร็จสิ้น (Finish)",
                (_, true) => "อัปเดตทันที",
                (_, false) => "ติดตั้งทันที (Install)",
            };
            draw_text_str(
                mem_dc,
                pri_label,
                layout.btn_primary,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                rgb(255, 255, 255),
                font_bold,
            );

            let _ = GetStockObject(NULL_BRUSH as i32);
            DeleteObject(font_title as *mut _);
            DeleteObject(font_sub as *mut _);
            DeleteObject(font_body as *mut _);
            DeleteObject(font_bold as *mut _);
            DeleteObject(font_small as *mut _);
            DeleteObject(font_check as *mut _);
        }
    }

    BitBlt(screen_hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    DeleteObject(mem_bmp as *mut _);
    DeleteDC(mem_dc);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn setup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_wizard(hwnd);
            0
        }
        WM_SETCURSOR => {
            let is_interactive = SETUP_STATE
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|s| s.hover != HitZone::None))
                .unwrap_or(false);
            let cursor_id = if is_interactive { IDC_HAND } else { IDC_ARROW };
            SetCursor(LoadCursorW(null_mut(), cursor_id));
            1
        }
        WM_MOUSEMOVE => {
            let mut client: RECT = zeroed();
            GetClientRect(hwnd, &mut client);
            let pt = POINT {
                x: (lparam as i16) as i32,
                y: ((lparam >> 16) as i16) as i32,
            };
            let mut changed = false;
            if let Ok(mut guard) = SETUP_STATE.lock() {
                if let Some(st) = guard.as_mut() {
                    let next_hit = hit_test(st, client.right, client.bottom, pt);
                    if next_hit != st.hover {
                        st.hover = next_hit;
                        changed = true;
                    }
                }
            }
            if changed {
                InvalidateRect(hwnd, null(), FALSE);
            }
            0
        }
        WM_LBUTTONUP => {
            let mut client: RECT = zeroed();
            GetClientRect(hwnd, &mut client);
            let pt = POINT {
                x: (lparam as i16) as i32,
                y: ((lparam >> 16) as i16) as i32,
            };

            let mut do_install: Option<(PathBuf, bool, bool, bool)> = None;
            let mut do_finish_launch: Option<(PathBuf, bool)> = None;
            let mut do_cancel = false;

            if let Ok(mut guard) = SETUP_STATE.lock() {
                if let Some(st) = guard.as_mut() {
                    let zone = hit_test(st, client.right, client.bottom, pt);
                    match zone {
                        HitZone::ChkStartup => st.opt_startup = !st.opt_startup,
                        HitZone::ChkStartMenu => st.opt_start_menu = !st.opt_start_menu,
                        HitZone::ChkDesktop => st.opt_desktop = !st.opt_desktop,
                        HitZone::ChkLaunchNow => st.opt_launch_now = !st.opt_launch_now,
                        HitZone::BtnCancel => do_cancel = true,
                        HitZone::BtnPrimary => match st.page {
                            WizardPage::Configure => {
                                do_install = Some((
                                    st.install_dir.clone(),
                                    st.opt_startup,
                                    st.opt_start_menu,
                                    st.opt_desktop,
                                ));
                            }
                            WizardPage::Completed => {
                                do_finish_launch =
                                    Some((st.install_dir.clone(), st.opt_launch_now));
                            }
                        },
                        HitZone::None => {}
                    }
                }
            }

            if do_cancel {
                PostQuitMessage(0);
                return 0;
            }

            if let Some((dir, startup, start_menu, desktop)) = do_install {
                match perform_installation(&dir, startup, start_menu, desktop) {
                    Ok(_exe) => {
                        if let Ok(mut guard) = SETUP_STATE.lock() {
                            if let Some(st) = guard.as_mut() {
                                st.page = WizardPage::Completed;
                                st.hover = HitZone::None;
                            }
                        }
                        let mut cur = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut cur);
                        ScreenToClient(hwnd, &mut cur);
                        InvalidateRect(hwnd, null(), FALSE);
                    }
                    Err(err_msg) => {
                        MessageBoxW(
                            hwnd,
                            to_wide(&err_msg).as_ptr(),
                            to_wide("ติดตั้ง Pimpid ไม่สำเร็จ").as_ptr(),
                            MB_OK | MB_ICONERROR,
                        );
                    }
                }
                return 0;
            }

            if let Some((dir, launch_now)) = do_finish_launch {
                if launch_now {
                    let exe = dir.join("pimpid.exe");
                    if exe.exists() {
                        launch_installed_app(&exe, &dir, None);
                    }
                }
                PostQuitMessage(0);
                return 0;
            }

            InvalidateRect(hwnd, null(), FALSE);
            0
        }
        WM_CLOSE | WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let args: Vec<String> = std::env::args().skip(1).collect();
        let silent = args.iter().any(|a| a == "--silent" || a == "/SILENT" || a == "/S");
        let mut updated_to: Option<String> = None;
        for i in 0..args.len() {
            if args[i] == "--updated-to" {
                updated_to = args.get(i + 1).cloned();
            }
        }

        let install_dir = default_install_dir();
        let existing_exe = install_dir.join("pimpid.exe");
        let is_upgrade = existing_exe.exists();

        // Headless silent installation / auto-update upgrade path
        if silent {
            if let Ok(exe_path) = perform_installation(&install_dir, true, true, false) {
                launch_installed_app(&exe_path, &install_dir, updated_to.as_deref());
            }
            return;
        }

        let screen_dc = GetDC(null_mut());
        let dpi_x = GetDeviceCaps(screen_dc, LOGPIXELSX as i32);
        ReleaseDC(null_mut(), screen_dc);
        let scale = if dpi_x > 0 {
            (dpi_x as f32 / 96.0).clamp(1.0, 3.0)
        } else {
            1.0
        };

        let hinstance = GetModuleHandleW(null());
        let icon_px = sc(72, scale);
        let logo_icon =
            LoadImageW(hinstance, 1 as *const u16, IMAGE_ICON, icon_px, icon_px, 0) as HICON;
        let window_icon = LoadImageW(hinstance, 1 as *const u16, IMAGE_ICON, 32, 32, 0) as HICON;

        if let Ok(mut guard) = SETUP_STATE.lock() {
            *guard = Some(SetupUiState {
                scale,
                page: WizardPage::Configure,
                is_upgrade,
                install_dir,
                opt_startup: true,
                opt_start_menu: true,
                opt_desktop: false, // Unchecked by default!
                opt_launch_now: true,
                hover: HitZone::None,
                logo_icon,
            });
        }

        let class_w = to_wide(SETUP_CLASS_NAME);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(setup_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: window_icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_w.as_ptr(),
        };
        RegisterClassW(&wc);

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut win_rc = RECT {
            left: 0,
            top: 0,
            right: sc(560, scale),
            bottom: sc(418, scale),
        };
        AdjustWindowRectEx(&mut win_rc, style, FALSE, 0);
        let win_w = win_rc.right - win_rc.left;
        let win_h = win_rc.bottom - win_rc.top;
        let pos_x = (GetSystemMetrics(SM_CXSCREEN) - win_w) / 2;
        let pos_y = (GetSystemMetrics(SM_CYSCREEN) - win_h) / 2;

        let win_title = format!("Pimpid (พิมพ์ผิด) v{APP_VERSION} Setup");
        let hwnd = CreateWindowExW(
            0,
            class_w.as_ptr(),
            to_wide(&win_title).as_ptr(),
            style,
            pos_x,
            pos_y,
            win_w,
            win_h,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );

        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if !logo_icon.is_null() {
            DestroyIcon(logo_icon);
        }
        if !window_icon.is_null() {
            DestroyIcon(window_icon);
        }
    }
}
