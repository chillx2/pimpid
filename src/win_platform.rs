use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, FALSE, HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DeleteDC,
    DeleteObject, DrawTextW, GetDC, ReleaseDC, RoundRect, SelectObject, SetBkMode,
    SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, FW_BOLD, TRANSPARENT,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, GetKeyboardLayoutList, GetKeyState, LoadKeyboardLayoutW, MapVirtualKeyExW,
    SendInput, ToUnicodeEx, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_HOME, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_NEXT, VK_PRIOR, VK_RCONTROL,
    VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO,
    NIIF_LARGE_ICON, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DispatchMessageW, DrawIconEx, GetCursorPos,
    GetForegroundWindow, GetGUIThreadInfo, GetMessageW, GetSystemMetrics, GetWindowLongW,
    GetWindowRect, GetWindowThreadProcessId, KillTimer, LoadImageW, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer, SetWindowsHookExW,
    TrackPopupMenu, TranslateMessage, UnhookWindowsHookEx, DI_NORMAL, GUITHREADINFO, GWL_STYLE,
    HHOOK, HICON, ICONINFO, IMAGE_ICON, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MB_ICONERROR,
    MB_ICONINFORMATION, MB_OK, MB_YESNO, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    SetWindowLongPtrW, SM_CXSCREEN, SM_CYSCREEN, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY,
    WM_INPUTLANGCHANGEREQUEST, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSW,
    WS_CAPTION, WS_THICKFRAME,
};

use crate::config::{AppConfig, OperatingMode};
use crate::engine::{CorrectionAction, Lang, TypingEngine};
use crate::osd::{create_osd_window, rgb, show_osd, to_wide, OsdBadgeStyle, OsdPayload};
use crate::thai_cell::merge_thai_cell;
use crate::updater::{self, UpdateReleaseInfo, APP_VERSION};

const TRAY_CLASS_NAME: &str = "PimpidTrayHostClass";
const RUN_REG_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_REG_NAME: &str = "Pimpid";

const WM_TRAYICON: u32 = WM_APP + 1;
const WM_APP_SHOW_OSD: u32 = WM_APP + 2;
const WM_APP_SYNC_TRAY: u32 = WM_APP + 3;
const WM_APP_UPDATE_CHECK_DONE: u32 = WM_APP + 4;
const WM_APP_UPDATE_APPLY_DONE: u32 = WM_APP + 5;

const NIN_BALLOONUSERCLICK_MSG: u32 = 0x0405;

const TIMER_WATCHDOG: usize = 2001;
const TIMER_INITIAL_UPDATE_CHECK: usize = 2002;
const TIMER_PERIODIC_UPDATE_CHECK: usize = 2003;

// Tray menu command IDs
const CMD_MODE_AUTO: usize = 101;
const CMD_MODE_MANUAL: usize = 102;
const CMD_MODE_DISABLED: usize = 103;
const CMD_TOGGLE_OSD: usize = 104;
const CMD_TOGGLE_STARTUP: usize = 105;
const CMD_OPEN_FOLDER: usize = 106;
const CMD_RELOAD_CONFIG: usize = 107;
const CMD_ABOUT: usize = 108;
const CMD_EXIT: usize = 109;
const CMD_CHECK_UPDATE: usize = 110;
const CMD_APPLY_UPDATE: usize = 111;

const CF_UNICODETEXT_FMT: u32 = 13;
const VK_C_CODE: u16 = 0x43;
const VK_V_CODE: u16 = 0x56;
const VK_OEM_3_GRAVE: u32 = 0xC0;

// Atomic lock-free state shared with Low-Level Hooks (`WH_KEYBOARD_LL` / `WH_MOUSE_LL`)
static LSHIFT_DOWN: AtomicBool = AtomicBool::new(false);
static RSHIFT_DOWN: AtomicBool = AtomicBool::new(false);
static GSHIFT_DOWN: AtomicBool = AtomicBool::new(false);
static LCTRL_DOWN: AtomicBool = AtomicBool::new(false);
static RCTRL_DOWN: AtomicBool = AtomicBool::new(false);
static LALT_DOWN: AtomicBool = AtomicBool::new(false);
static RALT_DOWN: AtomicBool = AtomicBool::new(false);
static LWIN_DOWN: AtomicBool = AtomicBool::new(false);
static RWIN_DOWN: AtomicBool = AtomicBool::new(false);

/// `0 = Disabled`, `1 = Manual`, `2 = Auto`
static HOOK_MODE: AtomicU8 = AtomicU8::new(2);
static CAN_SHIFT_BACKSPACE: AtomicBool = AtomicBool::new(false);
static OSD_ENABLED_FLAG: AtomicBool = AtomicBool::new(true);
static HOOK_FG_EXCLUDED: AtomicBool = AtomicBool::new(false);

// Lock-free HID Barcode Scanner Burst & Post-Switch Fast-Typing Transition state
const ATOMIC_FALSE: AtomicBool = AtomicBool::new(false);
static PHYS_VK_DOWN: [AtomicBool; 256] = [ATOMIC_FALSE; 256];
static SWALLOWED_VK_DOWN: [AtomicBool; 256] = [ATOMIC_FALSE; 256];
static BURST_STREAK: AtomicU32 = AtomicU32::new(0);
static BURST_LAST_MS: AtomicU32 = AtomicU32::new(0);
static BURST_HAS_CODE_CHAR: AtomicBool = AtomicBool::new(false);
static BURST_SWALLOWING: AtomicBool = AtomicBool::new(false);
/// `0 = None`, `1 = English`, `2 = Thai`: active while waiting for target app to apply `WM_INPUTLANGCHANGEREQUEST`
static PENDING_SWITCH_LANG: AtomicU8 = AtomicU8::new(0);
static PENDING_SWITCH_MS: AtomicU32 = AtomicU32::new(0);
static INFLIGHT_LAG_KEYS: AtomicU32 = AtomicU32::new(0);
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static HOOK_EPOCH: OnceLock<Instant> = OnceLock::new();

#[derive(Debug, Clone)]
enum WorkerEvent {
    KeyDown {
        vk: u32,
        scan: u32,
        shift: bool,
        ctrl: bool,
        alt: bool,
        win: bool,
        caps_lock: bool,
        swallowed: bool,
        lag_swallowed: bool,
        dt_ms: u32,
    },
    MouseClick,
    ToggleMode,
    ManualSwitchOrUndo,
    ConvertSelection,
    SetMode(OperatingMode),
    SetOsdEnabled(bool),
    ReloadAll,
    Shutdown,
}

static WORKER_TX: OnceLock<Mutex<Sender<WorkerEvent>>> = OnceLock::new();
static PENDING_OSD: OnceLock<Mutex<Option<OsdPayload>>> = OnceLock::new();
static AVAILABLE_UPDATE: OnceLock<Mutex<Option<UpdateReleaseInfo>>> = OnceLock::new();
static UPDATE_CHECK_RESULT: OnceLock<Mutex<Option<(bool, Result<Option<UpdateReleaseInfo>, String>)>>> =
    OnceLock::new();
static UPDATE_APPLY_RESULT: OnceLock<Mutex<Option<Result<String, String>>>> = OnceLock::new();
static CHECKING_UPDATE_NOW: AtomicBool = AtomicBool::new(false);
static APPLYING_UPDATE_NOW: AtomicBool = AtomicBool::new(false);

struct UiHostState {
    base_dir: PathBuf,
    osd_hwnd: HWND,
    kb_hook: HHOOK,
    ms_hook: HHOOK,
    icon_auto: HICON,
    icon_manual: HICON,
    icon_disabled: HICON,
    app_logo_icon: HICON,
}

static UI_STATE: OnceLock<Mutex<UiHostState>> = OnceLock::new();

unsafe impl Send for UiHostState {}

/// Writes panic details to `pimpid-crash.log` next to the exe so crashes are diagnosable.
fn install_crash_logger(base_dir: &Path) {
    let path = base_dir.join("pimpid-crash.log");
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        if let Ok(md) = std::fs::metadata(&path) {
            if md.len() > 256 * 1024 {
                let _ = std::fs::remove_file(&path);
            }
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "[v{}] panic: {}", APP_VERSION, info);
        }
    }));
}

fn try_send_worker(ev: WorkerEvent) -> bool {
    if let Some(lock) = WORKER_TX.get() {
        if let Ok(tx) = lock.lock() {
            return tx.send(ev).is_ok();
        }
    }
    false
}

fn send_worker(ev: WorkerEvent) {
    let _ = try_send_worker(ev);
}

#[inline]
fn monotonic_ms() -> u32 {
    HOOK_EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis() as u32
}

#[inline]
fn arm_pending_switch(target: Lang) {
    let code = match target {
        Lang::English => 1,
        Lang::Thai => 2,
    };
    PENDING_SWITCH_MS.store(monotonic_ms(), Ordering::Relaxed);
    PENDING_SWITCH_LANG.store(code, Ordering::Release);
}

#[inline]
fn clear_pending_switch() {
    PENDING_SWITCH_LANG.store(0, Ordering::Release);
}

fn mode_to_u8(m: OperatingMode) -> u8 {
    match m {
        OperatingMode::Disabled => 0,
        OperatingMode::Manual => 1,
        OperatingMode::Auto => 2,
    }
}

fn u8_to_mode(v: u8) -> OperatingMode {
    match v {
        0 => OperatingMode::Disabled,
        1 => OperatingMode::Manual,
        _ => OperatingMode::Auto,
    }
}

/// Starts the full Windows 10/11 System Tray + Mini OSD + Worker Thread + Low-Level Hooks runtime.
pub unsafe fn run_windows_app(base_dir: PathBuf, just_updated_to: Option<String>) {
    updater::cleanup_post_update_files(&base_dir);

    let initial_cfg = AppConfig::load_or_create(&base_dir);
    HOOK_MODE.store(mode_to_u8(initial_cfg.mode), Ordering::SeqCst);
    OSD_ENABLED_FLAG.store(initial_cfg.osd.enabled, Ordering::SeqCst);
    let auto_check_updates = initial_cfg.updater.auto_check;
    let check_interval_hours = initial_cfg.updater.check_interval_hours.max(1);

    let (tx, rx) = mpsc::channel::<WorkerEvent>();
    let _ = WORKER_TX.set(Mutex::new(tx));
    let _ = PENDING_OSD.set(Mutex::new(None));
    let _ = AVAILABLE_UPDATE.set(Mutex::new(None));
    let _ = UPDATE_CHECK_RESULT.set(Mutex::new(None));
    let _ = UPDATE_APPLY_RESULT.set(Mutex::new(None));

    install_crash_logger(&base_dir);
    TASKBAR_CREATED_MSG.store(
        RegisterWindowMessageW(to_wide("TaskbarCreated").as_ptr()),
        Ordering::Relaxed,
    );

    let hinstance = GetModuleHandleW(null());
    let app_logo_icon = LoadImageW(hinstance, 1 as *const u16, IMAGE_ICON, 48, 48, 0) as HICON;

    let class_w = to_wide(TRAY_CLASS_NAME);
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(tray_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: app_logo_icon,
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_w.as_ptr(),
    };
    RegisterClassW(&wc);

    let host_hwnd = CreateWindowExW(
        0,
        class_w.as_ptr(),
        to_wide("Pimpid Host").as_ptr(),
        0,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        hinstance,
        null(),
    );

    let osd_hwnd = create_osd_window();

    let icon_auto = create_badge_icon(16, 185, 129);
    let icon_manual = create_badge_icon(245, 158, 11);
    let icon_disabled = create_badge_icon(100, 116, 139);

    let kb_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), hinstance, 0);
    let ms_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hinstance, 0);

    let _ = UI_STATE.set(Mutex::new(UiHostState {
        base_dir: base_dir.clone(),
        osd_hwnd,
        kb_hook,
        ms_hook,
        icon_auto,
        icon_manual,
        icon_disabled,
        app_logo_icon,
    }));

    // Add System Tray icon
    add_or_update_tray_icon(host_hwnd, true);

    // Watchdog timer every 45s to re-ensure hooks stay alive across sleep/resume
    SetTimer(host_hwnd, TIMER_WATCHDOG, 45_000, None);

    // Background GitHub Release update check: initial check 6s after launch, then periodic interval
    if auto_check_updates {
        SetTimer(host_hwnd, TIMER_INITIAL_UPDATE_CHECK, 6_000, None);
        let interval_ms = check_interval_hours.saturating_mul(3_600_000);
        SetTimer(host_hwnd, TIMER_PERIODIC_UPDATE_CHECK, interval_ms, None);
    }

    // Spawn dedicated non-UI typing engine worker thread
    let worker_hwnd = host_hwnd as usize;
    let worker_dir = base_dir.clone();
    thread::Builder::new()
        .name("pimpid-engine".into())
        .spawn(move || {
            let mut cfg = Some(initial_cfg);
            let mut restarts = 0u32;
            loop {
                let c = cfg.take().unwrap_or_else(|| AppConfig::load_or_create(&worker_dir));
                let dir = worker_dir.clone();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                    run_worker_loop(&rx, dir, c, worker_hwnd as HWND);
                }));
                match r {
                    Ok(_) => break,
                    Err(_) => {
                        // Engine panicked: reset shared hook state and restart the worker instead of dying
                        BURST_SWALLOWING.store(false, Ordering::Release);
                        BURST_STREAK.store(0, Ordering::Relaxed);
                        BURST_HAS_CODE_CHAR.store(false, Ordering::Relaxed);
                        PENDING_SWITCH_LANG.store(0, Ordering::Release);
                        INFLIGHT_LAG_KEYS.store(0, Ordering::Release);
                        for f in SWALLOWED_VK_DOWN.iter() {
                            f.store(false, Ordering::Relaxed);
                        }
                        restarts += 1;
                        if restarts > 200 {
                            break;
                        }
                        thread::sleep(Duration::from_millis(250));
                    }
                }
            }
        })
        .expect("Failed to spawn pimpid-engine thread");

    // Startup / Post-Update greeting
    if let Some(new_ver) = just_updated_to {
        show_tray_balloon_notification(
            host_hwnd,
            &format!("อัปเดตเป็น Pimpid v{new_ver} สำเร็จแล้ว!"),
            "โปรแกรมพร้อมทำงานต่อด้วยเวอร์ชันล่าสุดเรียบร้อยครับ",
        );
        if OSD_ENABLED_FLAG.load(Ordering::SeqCst) {
            queue_osd_from_any_thread(
                host_hwnd,
                OsdPayload {
                    badge: "NEW".into(),
                    style: OsdBadgeStyle::Thai,
                    main_text: format!("อัปเดตเป็น Pimpid v{new_ver} สำเร็จแล้ว!"),
                    hint_text: "พร้อมใช้งานทันที".into(),
                    position: crate::config::OsdPosition::BottomRight,
                    duration_ms: 2800,
                    max_opacity: 240,
                },
            );
        }
    } else if OSD_ENABLED_FLAG.load(Ordering::SeqCst) {
        queue_osd_from_any_thread(
            host_hwnd,
            OsdPayload {
                badge: "ON".into(),
                style: OsdBadgeStyle::Thai,
                main_text: format!("Pimpid (พิมพ์ผิด) v{APP_VERSION} พร้อมทำงาน"),
                hint_text: "Ctrl+Caps สลับโหมด".into(),
                position: crate::config::OsdPosition::BottomRight,
                duration_ms: 2000,
                max_opacity: 235,
            },
        );
    }

    let _ = SetWindowLongPtrW; // keep import clean if unused
    let mut msg: MSG = zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    // Graceful teardown
    send_worker(WorkerEvent::Shutdown);
    KillTimer(host_hwnd, TIMER_WATCHDOG);
    KillTimer(host_hwnd, TIMER_INITIAL_UPDATE_CHECK);
    KillTimer(host_hwnd, TIMER_PERIODIC_UPDATE_CHECK);
    remove_tray_icon(host_hwnd);
    if let Some(st_lock) = UI_STATE.get() {
        if let Ok(mut st) = st_lock.lock() {
            if !st.kb_hook.is_null() {
                UnhookWindowsHookEx(st.kb_hook);
                st.kb_hook = null_mut();
            }
            if !st.ms_hook.is_null() {
                UnhookWindowsHookEx(st.ms_hook);
                st.ms_hook = null_mut();
            }
            DestroyIcon(st.icon_auto);
            DestroyIcon(st.icon_manual);
            DestroyIcon(st.icon_disabled);
            if !st.app_logo_icon.is_null() {
                DestroyIcon(st.app_logo_icon);
            }
        }
    }
}

fn queue_osd_from_any_thread(host_hwnd: HWND, payload: OsdPayload) {
    if let Some(lock) = PENDING_OSD.get() {
        if let Ok(mut slot) = lock.lock() {
            *slot = Some(payload);
        }
    }
    unsafe {
        PostMessageW(host_hwnd, WM_APP_SHOW_OSD, 0, 0);
    }
}

#[inline]
fn is_barcode_printable_vk(vk: u32) -> bool {
    (0x30..=0x39).contains(&vk)
        || (0x41..=0x5A).contains(&vk)
        || matches!(vk, 0xBD | 0xBE | 0xBF | 0xBB | 0xBA)
}

#[inline]
fn is_typing_printable_or_space_vk(vk: u32) -> bool {
    vk == VK_SPACE as u32
        || (0x30..=0x39).contains(&vk)
        || (0x41..=0x5A).contains(&vk)
        || matches!(
            vk,
            0xBA | 0xBB | 0xBC | 0xBD | 0xBE | 0xBF | 0xDB | 0xDC | 0xDD | 0xDE
        )
}

#[inline]
fn is_fifo_serializable_vk(vk: u32) -> bool {
    is_typing_printable_or_space_vk(vk)
        || vk == VK_BACK as u32
        || vk == VK_RETURN as u32
        || vk == VK_TAB as u32
}

#[inline]
unsafe fn resolve_active_input_targets(fg: HWND) -> (HWND, HWND, u32) {
    let fg_tid = GetWindowThreadProcessId(fg, null_mut());
    let mut gui: GUITHREADINFO = zeroed();
    gui.cbSize = size_of::<GUITHREADINFO>() as u32;
    let mut got = GetGUIThreadInfo(0, &mut gui) != 0
        && (!gui.hwndFocus.is_null() || !gui.hwndActive.is_null());
    if !got && fg_tid != 0 {
        gui = zeroed();
        gui.cbSize = size_of::<GUITHREADINFO>() as u32;
        got = GetGUIThreadInfo(fg_tid, &mut gui) != 0;
    }
    let focus = if got && !gui.hwndFocus.is_null() {
        gui.hwndFocus
    } else {
        fg
    };
    let active = if got && !gui.hwndActive.is_null() {
        gui.hwndActive
    } else {
        fg
    };
    let mut target_tid = 0;
    if got && !gui.hwndFocus.is_null() {
        target_tid = GetWindowThreadProcessId(gui.hwndFocus, null_mut());
    }
    if target_tid == 0 && got && !gui.hwndActive.is_null() {
        target_tid = GetWindowThreadProcessId(gui.hwndActive, null_mut());
    }
    if target_tid == 0 {
        target_tid = fg_tid;
    }
    (active, focus, target_tid)
}

#[inline]
unsafe fn is_foreground_thai_fast() -> bool {
    let fg = GetForegroundWindow();
    if fg.is_null() {
        return false;
    }
    let (_, _, target_tid) = resolve_active_input_targets(fg);
    let hkl = GetKeyboardLayout(target_tid);
    ((hkl as usize) & 0xFFFF) == 0x041E
}

/// Ultra-fast, zero-blocking Low-Level Keyboard Hook (`WH_KEYBOARD_LL`).
/// Never calls cross-thread Win32 functions so Windows will never drop the hook on `LowLevelHooksTimeout`.
unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(|| unsafe { keyboard_proc_inner(code, wparam, lparam) }) {
        Ok(r) => r,
        Err(_) => CallNextHookEx(null_mut(), code, wparam, lparam),
    }
}

unsafe fn keyboard_proc_inner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        let kb = &*(lparam as *const KBDLLHOOKSTRUCT);

        // Ignore synthetic keystrokes injected by Pimpid (`SendInput`)
        if (kb.flags & LLKHF_INJECTED) != 0 {
            return CallNextHookEx(null_mut(), code, wparam, lparam);
        }

        let msg = wparam as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        let vk = kb.vkCode;

        // Track physical modifier keys atomically (and clear pending programmatic switch on Alt+Shift / Ctrl+Shift)
        match vk as u16 {
            VK_LSHIFT => {
                LSHIFT_DOWN.store(is_down, Ordering::Relaxed);
                if is_down
                    && (LALT_DOWN.load(Ordering::Relaxed)
                        || RALT_DOWN.load(Ordering::Relaxed)
                        || LCTRL_DOWN.load(Ordering::Relaxed)
                        || RCTRL_DOWN.load(Ordering::Relaxed))
                {
                    clear_pending_switch();
                }
                if !is_down && !RSHIFT_DOWN.load(Ordering::Relaxed) {
                    GSHIFT_DOWN.store(false, Ordering::Relaxed);
                }
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            VK_RSHIFT => {
                RSHIFT_DOWN.store(is_down, Ordering::Relaxed);
                if is_down
                    && (LALT_DOWN.load(Ordering::Relaxed)
                        || RALT_DOWN.load(Ordering::Relaxed)
                        || LCTRL_DOWN.load(Ordering::Relaxed)
                        || RCTRL_DOWN.load(Ordering::Relaxed))
                {
                    clear_pending_switch();
                }
                if !is_down && !LSHIFT_DOWN.load(Ordering::Relaxed) {
                    GSHIFT_DOWN.store(false, Ordering::Relaxed);
                }
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            VK_SHIFT => {
                GSHIFT_DOWN.store(is_down, Ordering::Relaxed);
                if is_down
                    && (LALT_DOWN.load(Ordering::Relaxed)
                        || RALT_DOWN.load(Ordering::Relaxed)
                        || LCTRL_DOWN.load(Ordering::Relaxed)
                        || RCTRL_DOWN.load(Ordering::Relaxed))
                {
                    clear_pending_switch();
                }
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            VK_LCONTROL => {
                LCTRL_DOWN.store(is_down, Ordering::Relaxed);
                if is_down
                    && (LSHIFT_DOWN.load(Ordering::Relaxed)
                        || RSHIFT_DOWN.load(Ordering::Relaxed)
                        || GSHIFT_DOWN.load(Ordering::Relaxed))
                {
                    clear_pending_switch();
                }
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            VK_RCONTROL => {
                RCTRL_DOWN.store(is_down, Ordering::Relaxed);
                if is_down
                    && (LSHIFT_DOWN.load(Ordering::Relaxed)
                        || RSHIFT_DOWN.load(Ordering::Relaxed)
                        || GSHIFT_DOWN.load(Ordering::Relaxed))
                {
                    clear_pending_switch();
                }
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            VK_LMENU => {
                LALT_DOWN.store(is_down, Ordering::Relaxed);
                if is_down
                    && (LSHIFT_DOWN.load(Ordering::Relaxed)
                        || RSHIFT_DOWN.load(Ordering::Relaxed)
                        || GSHIFT_DOWN.load(Ordering::Relaxed))
                {
                    clear_pending_switch();
                }
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            VK_RMENU => {
                RALT_DOWN.store(is_down, Ordering::Relaxed);
                if is_down
                    && (LSHIFT_DOWN.load(Ordering::Relaxed)
                        || RSHIFT_DOWN.load(Ordering::Relaxed)
                        || GSHIFT_DOWN.load(Ordering::Relaxed))
                {
                    clear_pending_switch();
                }
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            VK_LWIN => {
                LWIN_DOWN.store(is_down, Ordering::Relaxed);
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            VK_RWIN => {
                RWIN_DOWN.store(is_down, Ordering::Relaxed);
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            _ => {}
        }

        let shift = LSHIFT_DOWN.load(Ordering::Relaxed)
            || RSHIFT_DOWN.load(Ordering::Relaxed)
            || GSHIFT_DOWN.load(Ordering::Relaxed);
        let ctrl = LCTRL_DOWN.load(Ordering::Relaxed) || RCTRL_DOWN.load(Ordering::Relaxed);
        let alt = LALT_DOWN.load(Ordering::Relaxed) || RALT_DOWN.load(Ordering::Relaxed);
        let win = LWIN_DOWN.load(Ordering::Relaxed) || RWIN_DOWN.load(Ordering::Relaxed);
        let mode = HOOK_MODE.load(Ordering::Relaxed);

        // Hotkey 1: `Ctrl + Caps Lock` -> Toggle Auto / Manual mode
        if vk == VK_CAPITAL as u32 && ctrl && !shift && !alt {
            if is_up {
                let _ = send_worker(WorkerEvent::ToggleMode);
            }
            return 1; // Swallow Caps Lock so LED does not flip
        }

        // Handle key-up: clear physical down flag and swallow matching key-ups of swallowed keys
        // (Critical for Vue / Element UI apps like J&T JMS that listen to `@keyup.enter.native`!)
        if is_up && (vk as usize) < 256 {
            PHYS_VK_DOWN[vk as usize].store(false, Ordering::Relaxed);
            if SWALLOWED_VK_DOWN[vk as usize].swap(false, Ordering::Relaxed) {
                return 1;
            }
        }

        if mode != 0 {
            // Hotkey 2: `Shift + Caps Lock` -> Convert highlighted selection
            if vk == VK_CAPITAL as u32 && shift && !ctrl && !alt {
                if is_down {
                    let _ = send_worker(WorkerEvent::ConvertSelection);
                }
                return 1;
            }

            // Hotkey 3: `Shift + Backspace` -> Undo recent auto-correction OR manual buffer switch
            if vk == VK_BACK as u32
                && shift
                && !ctrl
                && !alt
                && CAN_SHIFT_BACKSPACE.load(Ordering::Relaxed)
            {
                if is_down {
                    let _ = send_worker(WorkerEvent::ManualSwitchOrUndo);
                }
                return 1;
            }

            if is_down && (vk == VK_OEM_3_GRAVE || (win && vk == VK_SPACE as u32)) {
                clear_pending_switch();
                BURST_SWALLOWING.store(false, Ordering::Release);
                BURST_STREAK.store(0, Ordering::Relaxed);
                BURST_HAS_CODE_CHAR.store(false, Ordering::Relaxed);
            }

            if is_down && msg == WM_KEYDOWN {
                let was_already_down = if (vk as usize) < 256 {
                    PHYS_VK_DOWN[vk as usize].swap(true, Ordering::Relaxed)
                } else {
                    false
                };

                let mono_now = monotonic_ms();
                let now_ms = if kb.time != 0 { kb.time } else { mono_now };
                let prev_ms = BURST_LAST_MS.load(Ordering::Relaxed);
                let dt_ms = now_ms.wrapping_sub(prev_ms);
                let fg_excluded = HOOK_FG_EXCLUDED.load(Ordering::Relaxed);
                let caps_lock = (GetKeyState(VK_CAPITAL as i32) & 1) != 0;

                // 1. Post-Switch Fast-Typing Shield & Strict FIFO Serializer:
                // When Pimpid just issued `WM_INPUTLANGCHANGEREQUEST` and the target app (e.g. Chrome,
                // Electron, LINE, Win11 Notepad) hasn't applied the new HKL yet, intercept the keystroke
                // before the wrong-layout character ever reaches the app, and inject the exact target
                // character in strict FIFO order via Worker.
                if !fg_excluded && !BURST_SWALLOWING.load(Ordering::Acquire) && !ctrl && !alt && !win
                {
                    let inflight = INFLIGHT_LAG_KEYS.load(Ordering::Acquire);
                    let pending_target = PENDING_SWITCH_LANG.load(Ordering::Acquire);
                    let mut lag_swallow = false;

                    if inflight > 0 && is_fifo_serializable_vk(vk) {
                        lag_swallow = true;
                    } else if pending_target != 0 && is_typing_printable_or_space_vk(vk) {
                        let sw_elapsed =
                            mono_now.wrapping_sub(PENDING_SWITCH_MS.load(Ordering::Relaxed));
                        if sw_elapsed <= 600 {
                            let expected_thai = pending_target == 2;
                            if is_foreground_thai_fast() != expected_thai {
                                lag_swallow = true;
                            } else {
                                clear_pending_switch();
                            }
                        } else {
                            clear_pending_switch();
                        }
                    }

                    if lag_swallow {
                        BURST_STREAK.store(0, Ordering::Relaxed);
                        BURST_HAS_CODE_CHAR.store(false, Ordering::Relaxed);
                        BURST_LAST_MS.store(now_ms, Ordering::Relaxed);
                        INFLIGHT_LAG_KEYS.fetch_add(1, Ordering::AcqRel);
                        if (vk as usize) < 256 {
                            SWALLOWED_VK_DOWN[vk as usize].store(true, Ordering::Relaxed);
                        }
                        if try_send_worker(WorkerEvent::KeyDown {
                            vk,
                            scan: kb.scanCode,
                            shift,
                            ctrl,
                            alt,
                            win,
                            caps_lock,
                            swallowed: false,
                            lag_swallowed: true,
                            dt_ms,
                        }) {
                            return 1;
                        }
                        INFLIGHT_LAG_KEYS.fetch_sub(1, Ordering::AcqRel);
                        if (vk as usize) < 256 {
                            SWALLOWED_VK_DOWN[vk as usize].store(false, Ordering::Relaxed);
                        }
                    }
                }

                // 2. Machine-Speed HID Barcode Scanner Burst Detector (never triggers on normal fast human typing)
                let mut swallow_this_key = false;
                if mode == 2 && !ctrl && !alt && !win && !fg_excluded {
                    let currently_swallowing = BURST_SWALLOWING.load(Ordering::Acquire);
                    if is_barcode_printable_vk(vk) {
                        let is_code_like = (0x30..=0x39).contains(&vk) || shift;
                        BURST_LAST_MS.store(now_ms, Ordering::Relaxed);
                        if was_already_down {
                            // Human holding down a single key (OS auto-repeat without WM_KEYUP): not a scanner
                            if !currently_swallowing {
                                BURST_STREAK.store(0, Ordering::Relaxed);
                                BURST_HAS_CODE_CHAR.store(false, Ordering::Relaxed);
                            }
                        } else if currently_swallowing {
                            if dt_ms <= 35 {
                                BURST_STREAK.fetch_add(1, Ordering::Relaxed);
                                swallow_this_key = true;
                            } else {
                                BURST_SWALLOWING.store(false, Ordering::Release);
                                BURST_STREAK.store(1, Ordering::Relaxed);
                                BURST_HAS_CODE_CHAR.store(is_code_like, Ordering::Relaxed);
                            }
                        } else if is_foreground_thai_fast() {
                            let prev_streak = BURST_STREAK.load(Ordering::Relaxed);
                            if prev_streak >= 1 && dt_ms <= 25 {
                                let next_streak = prev_streak + 1;
                                let has_code =
                                    BURST_HAS_CODE_CHAR.load(Ordering::Relaxed) || is_code_like;
                                BURST_HAS_CODE_CHAR.store(has_code, Ordering::Relaxed);
                                BURST_STREAK.store(next_streak, Ordering::Relaxed);
                                let trigger = (has_code && next_streak >= 3)
                                    || (!has_code && dt_ms <= 15 && next_streak >= 5);
                                if trigger {
                                    BURST_SWALLOWING.store(true, Ordering::Release);
                                    swallow_this_key = true;
                                }
                            } else {
                                BURST_STREAK.store(1, Ordering::Relaxed);
                                BURST_HAS_CODE_CHAR.store(is_code_like, Ordering::Relaxed);
                            }
                        } else {
                            BURST_STREAK.store(0, Ordering::Relaxed);
                            BURST_HAS_CODE_CHAR.store(false, Ordering::Relaxed);
                        }
                    } else if (vk == VK_RETURN as u32
                        || vk == VK_TAB as u32
                        || vk == VK_SPACE as u32)
                        && currently_swallowing
                    {
                        BURST_SWALLOWING.store(false, Ordering::Release);
                        BURST_STREAK.store(0, Ordering::Relaxed);
                        BURST_HAS_CODE_CHAR.store(false, Ordering::Relaxed);
                        if dt_ms <= 45 {
                            // Hold trailing Enter/Tab/Space until Worker injects the converted barcode!
                            swallow_this_key = true;
                        }
                    } else {
                        BURST_SWALLOWING.store(false, Ordering::Release);
                        BURST_STREAK.store(0, Ordering::Relaxed);
                        BURST_HAS_CODE_CHAR.store(false, Ordering::Relaxed);
                    }
                } else {
                    BURST_SWALLOWING.store(false, Ordering::Release);
                    BURST_STREAK.store(0, Ordering::Relaxed);
                    BURST_HAS_CODE_CHAR.store(false, Ordering::Relaxed);
                }

                if swallow_this_key {
                    if (vk as usize) < 256 {
                        SWALLOWED_VK_DOWN[vk as usize].store(true, Ordering::Relaxed);
                    }
                    if try_send_worker(WorkerEvent::KeyDown {
                        vk,
                        scan: kb.scanCode,
                        shift,
                        ctrl,
                        alt,
                        win,
                        caps_lock,
                        swallowed: true,
                        lag_swallowed: false,
                        dt_ms,
                    }) {
                        return 1;
                    }
                    if (vk as usize) < 256 {
                        SWALLOWED_VK_DOWN[vk as usize].store(false, Ordering::Relaxed);
                    }
                }

                let _ = send_worker(WorkerEvent::KeyDown {
                    vk,
                    scan: kb.scanCode,
                    shift,
                    ctrl,
                    alt,
                    win,
                    caps_lock,
                    swallowed: false,
                    lag_swallowed: false,
                    dt_ms,
                });
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn low_level_mouse_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let _ = std::panic::catch_unwind(|| {
        mouse_proc_inner(code, wparam);
    });
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

fn mouse_proc_inner(code: i32, wparam: WPARAM) {
    if code >= 0 {
        let msg = wparam as u32;
        if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN || msg == WM_MBUTTONDOWN {
            BURST_SWALLOWING.store(false, Ordering::Release);
            BURST_STREAK.store(0, Ordering::Relaxed);
            BURST_HAS_CODE_CHAR.store(false, Ordering::Relaxed);
            if INFLIGHT_LAG_KEYS.load(Ordering::Acquire) == 0 {
                clear_pending_switch();
            }
            let _ = send_worker(WorkerEvent::MouseClick);
        }
    }
}

#[derive(Debug, Clone)]
struct ScanBurstItem {
    en_char: char,
    en_typed: char,
    th_char: char,
    is_top_row_digit: bool,
    swallowed: bool,
}

#[allow(clippy::too_many_arguments)]
unsafe fn flush_scanner_burst(
    engine: &mut TypingEngine,
    burst_active: &mut bool,
    burst_items: &mut Vec<ScanBurstItem>,
    burst_leaked_backspaces: usize,
    fg_hwnd: HWND,
    active_hwnd: HWND,
    focus_hwnd: HWND,
    trailing_submit: Option<(u16, bool)>,
    hkl_en: HKL,
    hkl_th: HKL,
    host_hwnd: HWND,
    last_prog_switch: &mut Option<(Instant, Lang)>,
) {
    BURST_SWALLOWING.store(false, Ordering::Release);
    BURST_STREAK.store(0, Ordering::Relaxed);
    BURST_HAS_CODE_CHAR.store(false, Ordering::Relaxed);
    *burst_active = false;

    if burst_items.is_empty() {
        return;
    }

    let items = std::mem::take(burst_items);
    let en_text: String = items.iter().map(|i| i.en_char).collect();
    let th_text: String = items.iter().map(|i| i.th_char).collect();
    let digit_count = items.iter().filter(|i| i.is_top_row_digit).count();

    if engine.should_convert_scanner_burst(&en_text, &th_text, digit_count) {
        let mut inject_text = en_text.clone();
        if let Some((submit_vk, true)) = trailing_submit {
            if submit_vk == VK_RETURN {
                inject_text.push('\n');
            } else if submit_vk == VK_TAB {
                inject_text.push('\t');
            } else if submit_vk == VK_SPACE {
                inject_text.push(' ');
            }
        }

        let send_act = CorrectionAction {
            target_lang: Lang::English,
            backspaces: burst_leaked_backspaces,
            replacement_text: inject_text,
            original_text: th_text.clone(),
            is_manual: false,
            is_undo: false,
        };
        arm_pending_switch(Lang::English);
        apply_correction_atomic(&send_act, fg_hwnd, active_hwnd, focus_hwnd, hkl_en, hkl_th);
        *last_prog_switch = Some((Instant::now(), Lang::English));

        let notify_act = engine.commit_scanner_conversion(
            burst_leaked_backspaces,
            th_text,
            en_text,
            trailing_submit.is_some(),
        );
        CAN_SHIFT_BACKSPACE.store(engine.can_manual_or_undo(), Ordering::Relaxed);
        maybe_notify_correction(engine, host_hwnd, &notify_act);
    } else {
        // Not a barcode: evaluate swallowed items cleanly in engine first so any auto-switch
        // (e.g. fast 3-letter English word + Space) executes in a single exact atomic SendInput!
        let mut cur_lang = Lang::Thai;
        let mut switched_act: Option<CorrectionAction> = None;

        for item in &items {
            if !item.swallowed {
                continue;
            }
            if let Some(ref mut act) = switched_act {
                let ch = match cur_lang {
                    Lang::English => item.en_typed,
                    Lang::Thai => item.th_char,
                };
                act.replacement_text.push(ch);
                let _ = engine.on_printable_key(
                    cur_lang,
                    item.en_typed,
                    item.th_char,
                    item.is_top_row_digit,
                );
            } else if let Some(mut act) = engine.on_printable_key(
                Lang::Thai,
                item.en_typed,
                item.th_char,
                item.is_top_row_digit,
            ) {
                act.backspaces = burst_leaked_backspaces;
                cur_lang = act.target_lang;
                switched_act = Some(act);
            }
        }

        if let Some((submit_vk, submit_swallowed)) = trailing_submit {
            let ws = match submit_vk {
                VK_TAB => '\t',
                VK_SPACE => ' ',
                _ => '\n',
            };
            if let Some(ref mut act) = switched_act {
                if !submit_swallowed {
                    act.backspaces += 1;
                }
                act.replacement_text.push(ws);
                let _ = engine.on_printable_key(cur_lang, ws, ws, false);
            } else if let Some(mut act) = engine.on_printable_key(Lang::Thai, ws, ws, false) {
                act.backspaces = burst_leaked_backspaces + usize::from(!submit_swallowed);
                switched_act = Some(act);
            }
        }

        if let Some(act) = switched_act {
            arm_pending_switch(act.target_lang);
            apply_correction_atomic(&act, fg_hwnd, active_hwnd, focus_hwnd, hkl_en, hkl_th);
            *last_prog_switch = Some((Instant::now(), act.target_lang));
            maybe_notify_correction(engine, host_hwnd, &act);
        } else {
            let mut replay_th = String::new();
            for item in &items {
                if item.swallowed {
                    replay_th.push(item.th_char);
                }
            }
            if let Some((submit_vk, true)) = trailing_submit {
                if submit_vk == VK_RETURN {
                    replay_th.push('\n');
                } else if submit_vk == VK_TAB {
                    replay_th.push('\t');
                } else if submit_vk == VK_SPACE {
                    replay_th.push(' ');
                }
            }
            if !replay_th.is_empty() {
                let replay_act = CorrectionAction {
                    target_lang: Lang::Thai,
                    backspaces: 0,
                    replacement_text: replay_th,
                    original_text: String::new(),
                    is_manual: true,
                    is_undo: false,
                };
                apply_correction_atomic(
                    &replay_act,
                    fg_hwnd,
                    active_hwnd,
                    focus_hwnd,
                    hkl_en,
                    hkl_th,
                );
            }
        }
        CAN_SHIFT_BACKSPACE.store(engine.can_manual_or_undo(), Ordering::Relaxed);
    }
}

/// Drains any unswallowed printable / Space keystrokes that already slipped past `WH_KEYBOARD_LL`
/// into `rx` right before `arm_pending_switch`, folding their screen backspaces and target characters
/// into the single atomic `CorrectionAction`.
unsafe fn fold_inflight_rollover_keys(
    act: &mut CorrectionAction,
    engine: &mut TypingEngine,
    rx: &Receiver<WorkerEvent>,
    pending_events: &mut VecDeque<WorkerEvent>,
    hkl_en: HKL,
    hkl_th: HKL,
) {
    let prev_lang = act.target_lang.opposite();
    let (mut screen_last_th, mut screen_cell) = engine.pre_switch_thai_state();

    while let Some(next_ev) = pending_events.pop_front().or_else(|| rx.try_recv().ok()) {
        match next_ev {
            WorkerEvent::KeyDown {
                vk: q_vk,
                ctrl: false,
                alt: false,
                win: false,
                swallowed: false,
                lag_swallowed: false,
                ..
            } if q_vk == VK_SPACE as u32 => {
                act.backspaces += 1;
                act.replacement_text.push(' ');
                screen_last_th = ' ';
                screen_cell.reset();
                let _ = engine.on_printable_key(act.target_lang, ' ', ' ', false);
            }
            WorkerEvent::KeyDown {
                vk: q_vk,
                scan: q_scan,
                shift: q_shift,
                ctrl: false,
                alt: false,
                win: false,
                caps_lock: q_caps,
                swallowed: false,
                lag_swallowed: false,
                ..
            } if q_vk != VK_BACK as u32
                && q_vk != VK_RETURN as u32
                && q_vk != VK_TAB as u32
                && q_vk != VK_OEM_3_GRAVE =>
            {
                if let Some((q_en, q_th)) = translate_key_pair(
                    q_vk,
                    q_scan,
                    q_shift,
                    q_caps,
                    hkl_en,
                    hkl_th,
                    &engine.mapper,
                ) {
                    match prev_lang {
                        Lang::English => {
                            act.backspaces += 1;
                        }
                        Lang::Thai => {
                            let d = merge_thai_cell(
                                screen_last_th,
                                q_th,
                                engine.active_sequence_rule(),
                                &mut screen_cell,
                            );
                            if d > 0 {
                                screen_last_th = q_th;
                            }
                            act.backspaces =
                                (act.backspaces as isize + d as isize).max(0) as usize;
                        }
                    }
                    let target_ch = match act.target_lang {
                        Lang::English => q_en,
                        Lang::Thai => q_th,
                    };
                    act.replacement_text.push(target_ch);
                    let q_digit = (0x30..=0x39).contains(&q_vk) && !q_shift;
                    let _ = engine.on_printable_key(act.target_lang, q_en, q_th, q_digit);
                } else {
                    pending_events.push_front(next_ev);
                    break;
                }
            }
            other => {
                pending_events.push_front(other);
                break;
            }
        }
    }
}

unsafe fn run_worker_loop(
    rx: &Receiver<WorkerEvent>,
    base_dir: PathBuf,
    initial_cfg: AppConfig,
    host_hwnd: HWND,
) {
    let mut engine = TypingEngine::new(&base_dir, initial_cfg);
    let (hkl_en, hkl_th) = resolve_en_th_hkls();
    let mut last_fg_hwnd: HWND = null_mut();
    let mut active_excluded = false;

    let mut pending_events: VecDeque<WorkerEvent> = VecDeque::with_capacity(16);
    let mut unswallowed_prefix: Vec<ScanBurstItem> = Vec::with_capacity(8);
    let mut burst_active = false;
    let mut burst_items: Vec<ScanBurstItem> = Vec::with_capacity(32);
    let mut burst_leaked_backspaces: usize = 0;
    let mut burst_fg: HWND = null_mut();
    let mut burst_active_hwnd: HWND = null_mut();
    let mut burst_focus: HWND = null_mut();
    let mut last_prog_switch: Option<(Instant, Lang)> = None;
    let mut last_repost_switch: Option<Instant> = None;
    let mut en_machine_streak: u32 = 0;

    loop {
        let ev = if let Some(queued) = pending_events.pop_front() {
            queued
        } else if burst_active {
            // 45ms > 35ms hook continuation threshold so Worker never times out while Hook is still swallowing
            match rx.recv_timeout(Duration::from_millis(45)) {
                Ok(ev) => ev,
                Err(RecvTimeoutError::Timeout) => {
                    flush_scanner_burst(
                        &mut engine,
                        &mut burst_active,
                        &mut burst_items,
                        burst_leaked_backspaces,
                        burst_fg,
                        burst_active_hwnd,
                        burst_focus,
                        None,
                        hkl_en,
                        hkl_th,
                        host_hwnd,
                        &mut last_prog_switch,
                    );
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(ev) => ev,
                Err(_) => break,
            }
        };

        // Handle in-flight scanner burst continuation or termination first
        if burst_active {
            if let WorkerEvent::KeyDown {
                vk,
                scan,
                shift,
                ctrl: false,
                alt: false,
                win: false,
                caps_lock,
                swallowed,
                lag_swallowed: false,
                ..
            } = ev
            {
                if vk == VK_RETURN as u32 || vk == VK_TAB as u32 || vk == VK_SPACE as u32 {
                    flush_scanner_burst(
                        &mut engine,
                        &mut burst_active,
                        &mut burst_items,
                        burst_leaked_backspaces,
                        burst_fg,
                        burst_active_hwnd,
                        burst_focus,
                        Some((vk as u16, swallowed)),
                        hkl_en,
                        hkl_th,
                        host_hwnd,
                        &mut last_prog_switch,
                    );
                    continue;
                }
                if swallowed {
                    if let Some((en_no_caps, th_char)) =
                        translate_key_pair(vk, scan, shift, false, hkl_en, hkl_th, &engine.mapper)
                    {
                        let en_typed = translate_key_pair(
                            vk,
                            scan,
                            shift,
                            caps_lock,
                            hkl_en,
                            hkl_th,
                            &engine.mapper,
                        )
                        .map(|(e, _)| e)
                        .unwrap_or(en_no_caps);
                        let is_top_row_digit = (0x30..=0x39).contains(&vk) && !shift;
                        burst_items.push(ScanBurstItem {
                            en_char: en_no_caps,
                            en_typed,
                            th_char,
                            is_top_row_digit,
                            swallowed: true,
                        });
                    }
                    continue;
                }
            }

            // Any non-burst event flushes the pending burst before proceeding
            flush_scanner_burst(
                &mut engine,
                &mut burst_active,
                &mut burst_items,
                burst_leaked_backspaces,
                burst_fg,
                burst_active_hwnd,
                burst_focus,
                None,
                hkl_en,
                hkl_th,
                host_hwnd,
                &mut last_prog_switch,
            );
        }

        match ev {
            WorkerEvent::Shutdown => break,
            WorkerEvent::MouseClick => {
                let (_, _, _, lang) = inspect_foreground_target();
                engine.on_cursor_moved(lang);
                unswallowed_prefix.clear();
                en_machine_streak = 0;
                CAN_SHIFT_BACKSPACE.store(false, Ordering::Relaxed);
            }
            WorkerEvent::ToggleMode => {
                let next = match engine.config.mode {
                    OperatingMode::Auto => OperatingMode::Manual,
                    OperatingMode::Manual | OperatingMode::Disabled => OperatingMode::Auto,
                };
                engine.config.mode = next;
                let _ = engine.config.save(&base_dir);
                HOOK_MODE.store(mode_to_u8(next), Ordering::SeqCst);
                clear_pending_switch();
                let (_, _, _, lang) = inspect_foreground_target();
                engine.reset_buffer(lang);
                unswallowed_prefix.clear();
                en_machine_streak = 0;
                CAN_SHIFT_BACKSPACE.store(false, Ordering::Relaxed);
                PostMessageW(host_hwnd, WM_APP_SYNC_TRAY, 0, 0);

                if engine.config.osd.enabled && engine.config.osd.show_on_mode_toggle {
                    let (badge, style, text) = match next {
                        OperatingMode::Auto => (
                            "AUTO",
                            OsdBadgeStyle::Thai,
                            "โหมดแก้คำอัตโนมัติ (Auto)",
                        ),
                        OperatingMode::Manual => (
                            "MAN",
                            OsdBadgeStyle::Amber,
                            "โหมดกดสลับเอง (Shift+Backspace)",
                        ),
                        OperatingMode::Disabled => {
                            ("OFF", OsdBadgeStyle::Muted, "ปิดการทำงานชั่วคราว")
                        }
                    };
                    queue_osd_from_any_thread(
                        host_hwnd,
                        OsdPayload {
                            badge: badge.into(),
                            style,
                            main_text: text.into(),
                            hint_text: String::new(),
                            position: engine.config.osd.position,
                            duration_ms: engine.config.osd.duration_ms,
                            max_opacity: engine.config.osd.opacity,
                        },
                    );
                }
            }
            WorkerEvent::SetMode(m) => {
                engine.config.mode = m;
                let _ = engine.config.save(&base_dir);
                HOOK_MODE.store(mode_to_u8(m), Ordering::SeqCst);
                clear_pending_switch();
                let (_, _, _, lang) = inspect_foreground_target();
                engine.reset_buffer(lang);
                unswallowed_prefix.clear();
                en_machine_streak = 0;
                CAN_SHIFT_BACKSPACE.store(false, Ordering::Relaxed);
                PostMessageW(host_hwnd, WM_APP_SYNC_TRAY, 0, 0);
            }
            WorkerEvent::SetOsdEnabled(enabled) => {
                engine.config.osd.enabled = enabled;
                OSD_ENABLED_FLAG.store(enabled, Ordering::SeqCst);
                let _ = engine.config.save(&base_dir);
            }
            WorkerEvent::ReloadAll => {
                let base = base_dir.clone();
                let new_cfg = AppConfig::load_or_create(&base);
                HOOK_MODE.store(mode_to_u8(new_cfg.mode), Ordering::SeqCst);
                OSD_ENABLED_FLAG.store(new_cfg.osd.enabled, Ordering::SeqCst);
                clear_pending_switch();
                engine = TypingEngine::new(&base, new_cfg);
                last_fg_hwnd = null_mut();
                HOOK_FG_EXCLUDED.store(false, Ordering::Relaxed);
                unswallowed_prefix.clear();
                en_machine_streak = 0;
                CAN_SHIFT_BACKSPACE.store(false, Ordering::Relaxed);
                PostMessageW(host_hwnd, WM_APP_SYNC_TRAY, 0, 0);
                if engine.config.osd.enabled {
                    queue_osd_from_any_thread(
                        host_hwnd,
                        OsdPayload {
                            badge: "OK".into(),
                            style: OsdBadgeStyle::Thai,
                            main_text: "โหลดตั้งค่าและพจนานุกรมใหม่แล้ว".into(),
                            hint_text: String::new(),
                            position: crate::config::OsdPosition::BottomRight,
                            duration_ms: 1500,
                            max_opacity: engine.config.osd.opacity,
                        },
                    );
                }
            }
            WorkerEvent::ManualSwitchOrUndo => {
                if let Some(mut act) = engine.on_manual_switch_or_undo() {
                    let (fg, active_hwnd, focus, _) = inspect_foreground_target();
                    arm_pending_switch(act.target_lang);
                    fold_inflight_rollover_keys(
                        &mut act,
                        &mut engine,
                        rx,
                        &mut pending_events,
                        hkl_en,
                        hkl_th,
                    );
                    apply_correction_atomic(&act, fg, active_hwnd, focus, hkl_en, hkl_th);
                    last_prog_switch = Some((Instant::now(), act.target_lang));
                    unswallowed_prefix.clear();
                    CAN_SHIFT_BACKSPACE.store(engine.can_manual_or_undo(), Ordering::Relaxed);
                    maybe_notify_correction(&engine, host_hwnd, &act);
                }
            }
            WorkerEvent::ConvertSelection => {
                if let Some((orig, conv)) = convert_highlighted_selection(&engine.mapper) {
                    if engine.config.osd.enabled && engine.config.osd.show_on_manual {
                        let preview_orig = truncate_preview(&orig, 16);
                        let preview_conv = truncate_preview(&conv, 16);
                        queue_osd_from_any_thread(
                            host_hwnd,
                            OsdPayload {
                                badge: "SEL".into(),
                                style: OsdBadgeStyle::Amber,
                                main_text: format!("{preview_orig}  →  {preview_conv}"),
                                hint_text: String::new(),
                                position: engine.config.osd.position,
                                duration_ms: engine.config.osd.duration_ms,
                                max_opacity: engine.config.osd.opacity,
                            },
                        );
                    }
                }
            }
            WorkerEvent::KeyDown {
                vk,
                scan,
                shift,
                ctrl,
                alt,
                win,
                caps_lock,
                swallowed,
                lag_swallowed,
                dt_ms,
            } => {
                struct LagInflightGuard(bool);
                impl Drop for LagInflightGuard {
                    fn drop(&mut self) {
                        if self.0 {
                            INFLIGHT_LAG_KEYS.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                }
                let _lag_guard = LagInflightGuard(lag_swallowed);

                let (fg, active_hwnd, focus, mut active_lang) = inspect_foreground_target();
                if fg.is_null() {
                    if lag_swallowed {
                        send_single_vk(vk as u16);
                    }
                    continue;
                }

                if fg != last_fg_hwnd {
                    last_fg_hwnd = fg;
                    let proc_name = query_window_process_stem(fg);
                    active_excluded = engine.config.is_process_excluded(&proc_name)
                        || (engine.config.guards.skip_fullscreen_apps && is_window_fullscreen(fg));
                    HOOK_FG_EXCLUDED.store(active_excluded, Ordering::Relaxed);
                    clear_pending_switch();
                    engine.set_active_process(&proc_name, active_lang);
                    unswallowed_prefix.clear();
                    last_prog_switch = None;
                    last_repost_switch = None;
                    en_machine_streak = 0;
                    CAN_SHIFT_BACKSPACE.store(false, Ordering::Relaxed);
                }

                if active_excluded {
                    if lag_swallowed {
                        send_single_vk(vk as u16);
                    }
                    continue;
                }

                // Shortcuts with Ctrl / Alt / Win reset word buffer
                if ctrl || alt || win {
                    if lag_swallowed {
                        send_single_vk(vk as u16);
                    }
                    engine.on_cursor_moved(active_lang);
                    unswallowed_prefix.clear();
                    en_machine_streak = 0;
                    CAN_SHIFT_BACKSPACE.store(false, Ordering::Relaxed);
                    continue;
                }

                // Grave Accent (`~` / VK_OEM_3) commonly bound to switch language in Thailand:
                // reset word buffer so fast typing immediately after `~` starts a clean token!
                if vk == VK_OEM_3_GRAVE {
                    clear_pending_switch();
                    engine.on_cursor_moved(active_lang);
                    unswallowed_prefix.clear();
                    last_prog_switch = None;
                    en_machine_streak = 0;
                    CAN_SHIFT_BACKSPACE.store(false, Ordering::Relaxed);
                    continue;
                }

                // Fast-path handling for keys intercepted during post-switch OS layout transition (`lag_swallowed == true`)
                if lag_swallowed {
                    let pending_code = PENDING_SWITCH_LANG.load(Ordering::Acquire);
                    let eff_lang = match pending_code {
                        1 => Lang::English,
                        2 => Lang::Thai,
                        _ => last_prog_switch.map(|(_, l)| l).unwrap_or(active_lang),
                    };

                    if active_lang != eff_lang {
                        let should_repost = last_repost_switch
                            .map(|t| t.elapsed() >= Duration::from_millis(40))
                            .unwrap_or(true);
                        if should_repost {
                            request_layout_switch(eff_lang, fg, active_hwnd, focus, hkl_en, hkl_th);
                            last_repost_switch = Some(Instant::now());
                        }
                    } else if INFLIGHT_LAG_KEYS.load(Ordering::Acquire) <= 1 {
                        // Target app has now applied the new HKL and this is the last queued lag key!
                        clear_pending_switch();
                    }

                    if vk == VK_BACK as u32 {
                        send_single_vk(VK_BACK);
                        engine.on_backspace(eff_lang);
                        unswallowed_prefix.pop();
                        CAN_SHIFT_BACKSPACE.store(engine.can_manual_or_undo(), Ordering::Relaxed);
                        continue;
                    }

                    if vk == VK_SPACE as u32 || vk == VK_TAB as u32 || vk == VK_RETURN as u32 {
                        let ws = match vk as u16 {
                            VK_SPACE => ' ',
                            VK_TAB => '\t',
                            _ => '\n',
                        };
                        let prev_screen_bs = match eff_lang {
                            Lang::English => engine.key_count(),
                            Lang::Thai => engine.thai_screen_count().max(0) as usize,
                        };
                        if let Some(mut act) = engine.on_printable_key(eff_lang, ws, ws, false) {
                            act.backspaces = prev_screen_bs;
                            arm_pending_switch(act.target_lang);
                            apply_correction_atomic(
                                &act,
                                fg,
                                active_hwnd,
                                focus,
                                hkl_en,
                                hkl_th,
                            );
                            last_prog_switch = Some((Instant::now(), act.target_lang));
                            maybe_notify_correction(&engine, host_hwnd, &act);
                        } else if vk == VK_SPACE as u32 {
                            send_unicode_char(' ');
                        } else {
                            send_single_vk(vk as u16);
                        }
                        unswallowed_prefix.clear();
                        en_machine_streak = 0;
                        CAN_SHIFT_BACKSPACE.store(engine.can_manual_or_undo(), Ordering::Relaxed);
                        continue;
                    }

                    if let Some((en_char, th_char)) = translate_key_pair(
                        vk,
                        scan,
                        shift,
                        caps_lock,
                        hkl_en,
                        hkl_th,
                        &engine.mapper,
                    ) {
                        let en_no_caps = if caps_lock {
                            translate_key_pair(
                                vk,
                                scan,
                                shift,
                                false,
                                hkl_en,
                                hkl_th,
                                &engine.mapper,
                            )
                            .map(|(e, _)| e)
                            .unwrap_or(en_char)
                        } else {
                            en_char
                        };
                        let is_top_row_digit = (0x30..=0x39).contains(&vk) && !shift;
                        let prev_screen_bs = match eff_lang {
                            Lang::English => engine.key_count(),
                            Lang::Thai => engine.thai_screen_count().max(0) as usize,
                        };

                        if let Some(mut act) =
                            engine.on_printable_key(eff_lang, en_char, th_char, is_top_row_digit)
                        {
                            act.backspaces = prev_screen_bs;
                            arm_pending_switch(act.target_lang);
                            apply_correction_atomic(
                                &act,
                                fg,
                                active_hwnd,
                                focus,
                                hkl_en,
                                hkl_th,
                            );
                            last_prog_switch = Some((Instant::now(), act.target_lang));
                            unswallowed_prefix.clear();
                            maybe_notify_correction(&engine, host_hwnd, &act);
                        } else {
                            let out_ch = match eff_lang {
                                Lang::English => en_char,
                                Lang::Thai => th_char,
                            };
                            send_unicode_char(out_ch);
                            if eff_lang == Lang::Thai {
                                if engine.key_count() <= 1 {
                                    unswallowed_prefix.clear();
                                }
                                unswallowed_prefix.push(ScanBurstItem {
                                    en_char: en_no_caps,
                                    en_typed: en_char,
                                    th_char,
                                    is_top_row_digit,
                                    swallowed: false,
                                });
                            } else {
                                unswallowed_prefix.clear();
                            }
                        }
                        CAN_SHIFT_BACKSPACE.store(engine.can_manual_or_undo(), Ordering::Relaxed);
                    } else {
                        send_single_vk(vk as u16);
                    }
                    continue;
                }

                // Cursor navigation keys reset word buffer
                if matches!(
                    vk as u16,
                    VK_LEFT
                        | VK_RIGHT
                        | VK_UP
                        | VK_DOWN
                        | VK_HOME
                        | VK_END
                        | VK_PRIOR
                        | VK_NEXT
                        | VK_DELETE
                        | VK_ESCAPE
                ) {
                    engine.on_cursor_moved(active_lang);
                    unswallowed_prefix.clear();
                    en_machine_streak = 0;
                    CAN_SHIFT_BACKSPACE.store(false, Ordering::Relaxed);
                    continue;
                }

                // Regular Backspace
                if vk == VK_BACK as u32 {
                    if let Some((sw_instant, expected_lang)) = last_prog_switch {
                        if sw_instant.elapsed() < Duration::from_millis(350) {
                            active_lang = expected_lang;
                        }
                    }
                    engine.on_backspace(active_lang);
                    unswallowed_prefix.pop();
                    CAN_SHIFT_BACKSPACE.store(engine.can_manual_or_undo(), Ordering::Relaxed);
                    continue;
                }

                // Whitespace keys (`Space`, `Tab`, `Enter`)
                if vk == VK_SPACE as u32 || vk == VK_TAB as u32 || vk == VK_RETURN as u32 {
                    if let Some((sw_instant, expected_lang)) = last_prog_switch {
                        if sw_instant.elapsed() < Duration::from_millis(350) {
                            if active_lang != expected_lang {
                                request_layout_switch(
                                    expected_lang,
                                    fg,
                                    active_hwnd,
                                    focus,
                                    hkl_en,
                                    hkl_th,
                                );
                                active_lang = expected_lang;
                            } else {
                                last_prog_switch = None;
                            }
                        } else {
                            last_prog_switch = None;
                        }
                    }

                    let ws = match vk as u16 {
                        VK_SPACE => ' ',
                        VK_TAB => '\t',
                        _ => '\n',
                    };
                    if let Some(mut act) = engine.on_printable_key(active_lang, ws, ws, false) {
                        arm_pending_switch(act.target_lang);
                        fold_inflight_rollover_keys(
                            &mut act,
                            &mut engine,
                            rx,
                            &mut pending_events,
                            hkl_en,
                            hkl_th,
                        );
                        apply_correction_atomic(&act, fg, active_hwnd, focus, hkl_en, hkl_th);
                        last_prog_switch = Some((Instant::now(), act.target_lang));
                        maybe_notify_correction(&engine, host_hwnd, &act);
                    }
                    unswallowed_prefix.clear();
                    en_machine_streak = 0;
                    CAN_SHIFT_BACKSPACE.store(engine.can_manual_or_undo(), Ordering::Relaxed);
                    continue;
                }

                // Start of a swallowed HID barcode scanner burst on Thai layout
                if swallowed {
                    if let Some((en_no_caps, th_char)) =
                        translate_key_pair(vk, scan, shift, false, hkl_en, hkl_th, &engine.mapper)
                    {
                        let en_typed = translate_key_pair(
                            vk,
                            scan,
                            shift,
                            caps_lock,
                            hkl_en,
                            hkl_th,
                            &engine.mapper,
                        )
                        .map(|(e, _)| e)
                        .unwrap_or(en_no_caps);
                        let is_top_row_digit = (0x30..=0x39).contains(&vk) && !shift;
                        burst_active = true;
                        burst_fg = fg;
                        burst_active_hwnd = active_hwnd;
                        burst_focus = focus;
                        burst_leaked_backspaces = engine.thai_screen_count().max(0) as usize;
                        burst_items = std::mem::take(&mut unswallowed_prefix);
                        burst_items.push(ScanBurstItem {
                            en_char: en_no_caps,
                            en_typed,
                            th_char,
                            is_top_row_digit,
                            swallowed: true,
                        });
                    }
                    continue;
                }

                // Translate physical key into parallel `(en_char, th_char)` without mutating OS dead-key state
                if let Some((en_char, th_char)) =
                    translate_key_pair(vk, scan, shift, caps_lock, hkl_en, hkl_th, &engine.mapper)
                {
                    let en_no_caps = if caps_lock {
                        translate_key_pair(vk, scan, shift, false, hkl_en, hkl_th, &engine.mapper)
                            .map(|(e, _)| e)
                            .unwrap_or(en_char)
                    } else {
                        en_char
                    };
                    let is_top_row_digit = (0x30..=0x39).contains(&vk) && !shift;

                    // Fallback Guard 1: If an unswallowed key slipped in within the sub-millisecond window
                    // before `PENDING_SWITCH_LANG` was armed and the target app hadn't switched yet, fix it!
                    if let Some((sw_instant, expected_lang)) = last_prog_switch {
                        if sw_instant.elapsed() < Duration::from_millis(350) {
                            if active_lang != expected_lang {
                                let leaked_bs = match active_lang {
                                    Lang::English => 1,
                                    Lang::Thai => {
                                        let (last_th, mut cell) = engine.current_thai_cell_state();
                                        let d = merge_thai_cell(
                                            last_th,
                                            th_char,
                                            engine.active_sequence_rule(),
                                            &mut cell,
                                        );
                                        d.max(0) as usize
                                    }
                                };
                                let repl_char = match expected_lang {
                                    Lang::English => en_char,
                                    Lang::Thai => th_char,
                                };
                                let lag_act = CorrectionAction {
                                    target_lang: expected_lang,
                                    backspaces: leaked_bs,
                                    replacement_text: repl_char.to_string(),
                                    original_text: String::new(),
                                    is_manual: true,
                                    is_undo: false,
                                };
                                apply_correction_atomic(
                                    &lag_act,
                                    fg,
                                    active_hwnd,
                                    focus,
                                    hkl_en,
                                    hkl_th,
                                );
                                active_lang = expected_lang;
                            } else {
                                last_prog_switch = None;
                            }
                        } else {
                            last_prog_switch = None;
                        }
                    }

                    // Guard 2: Only suppress auto-switch on English layout for true machine-speed HID barcode bursts
                    // (>= 6 consecutive keys ALL <= 15ms apart = >800 WPM), never for fast human typing!
                    if active_lang == Lang::English {
                        if dt_ms <= 15 {
                            en_machine_streak = en_machine_streak.saturating_add(1);
                            if en_machine_streak >= 6 {
                                engine.mark_manual_only();
                            }
                        } else {
                            en_machine_streak = 1;
                        }
                    } else {
                        en_machine_streak = 0;
                    }

                    if let Some(mut act) =
                        engine.on_printable_key(active_lang, en_char, th_char, is_top_row_digit)
                    {
                        arm_pending_switch(act.target_lang);
                        fold_inflight_rollover_keys(
                            &mut act,
                            &mut engine,
                            rx,
                            &mut pending_events,
                            hkl_en,
                            hkl_th,
                        );
                        apply_correction_atomic(&act, fg, active_hwnd, focus, hkl_en, hkl_th);
                        last_prog_switch = Some((Instant::now(), act.target_lang));
                        unswallowed_prefix.clear();
                        maybe_notify_correction(&engine, host_hwnd, &act);
                    } else if active_lang == Lang::Thai {
                        if engine.key_count() <= 1 {
                            unswallowed_prefix.clear();
                        }
                        unswallowed_prefix.push(ScanBurstItem {
                            en_char: en_no_caps,
                            en_typed: en_char,
                            th_char,
                            is_top_row_digit,
                            swallowed: false,
                        });
                    } else {
                        unswallowed_prefix.clear();
                    }
                    CAN_SHIFT_BACKSPACE.store(engine.can_manual_or_undo(), Ordering::Relaxed);
                }
            }
        }
    }
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(max_chars).collect();
        format!("{prefix}…")
    }
}

fn maybe_notify_correction(engine: &TypingEngine, host_hwnd: HWND, act: &CorrectionAction) {
    if !engine.config.osd.enabled {
        return;
    }
    if act.is_manual && !engine.config.osd.show_on_manual {
        return;
    }
    if !act.is_manual && !engine.config.osd.show_on_auto {
        return;
    }

    let (badge, style, hint) = if act.is_undo {
        ("UNDO", OsdBadgeStyle::Amber, String::new())
    } else {
        let st = match act.target_lang {
            Lang::Thai => OsdBadgeStyle::Thai,
            Lang::English => OsdBadgeStyle::English,
        };
        let h = if act.is_manual {
            String::new()
        } else {
            "[Shift+Bksp ย้อนกลับ]".into()
        };
        (act.target_lang.badge(), st, h)
    };

    let from = act.original_text.trim();
    let to = act.replacement_text.trim();
    queue_osd_from_any_thread(
        host_hwnd,
        OsdPayload {
            badge: badge.into(),
            style,
            main_text: format!("{from}  →  {to}"),
            hint_text: hint,
            position: engine.config.osd.position,
            duration_ms: engine.config.osd.duration_ms,
            max_opacity: engine.config.osd.opacity,
        },
    );
}

unsafe fn resolve_en_th_hkls() -> (HKL, HKL) {
    let mut list: [HKL; 16] = [null_mut(); 16];
    let count = GetKeyboardLayoutList(16, list.as_mut_ptr()) as usize;
    let mut en: HKL = null_mut();
    let mut th: HKL = null_mut();
    for &hkl in &list[..count.min(16)] {
        let lang_id = (hkl as usize) & 0xFFFF;
        if (lang_id & 0x03FF) == 0x09 && en.is_null() {
            en = hkl; // English (`0x0409`, `0x0809`, etc.)
        } else if lang_id == 0x041E && th.is_null() {
            th = hkl; // Thai (`0x041E`)
        }
    }
    if en.is_null() {
        en = LoadKeyboardLayoutW(to_wide("00000409").as_ptr(), 0);
    }
    if th.is_null() {
        th = LoadKeyboardLayoutW(to_wide("0000041E").as_ptr(), 0);
    }
    (en, th)
}

unsafe fn inspect_foreground_target() -> (HWND, HWND, HWND, Lang) {
    let fg = GetForegroundWindow();
    if fg.is_null() {
        return (null_mut(), null_mut(), null_mut(), Lang::English);
    }
    let (active, focus, target_tid) = resolve_active_input_targets(fg);
    let hkl = GetKeyboardLayout(target_tid);
    let lang_id = (hkl as usize) & 0xFFFF;
    let lang = if lang_id == 0x041E {
        Lang::Thai
    } else {
        Lang::English
    };
    (fg, active, focus, lang)
}

unsafe fn query_window_process_stem(hwnd: HWND) -> String {
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 {
        return String::new();
    }
    let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if hproc.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 512];
    let mut size = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut size);
    CloseHandle(hproc);
    if ok == 0 || size == 0 {
        return String::new();
    }
    let full = String::from_utf16_lossy(&buf[..size as usize]);
    Path::new(&full)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

unsafe fn is_window_fullscreen(hwnd: HWND) -> bool {
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    // Standard maximized windows still have WS_CAPTION | WS_THICKFRAME
    if (style & (WS_CAPTION | WS_THICKFRAME)) != 0 {
        return false;
    }
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if GetWindowRect(hwnd, &mut rc) == 0 {
        return false;
    }
    let sw = GetSystemMetrics(SM_CXSCREEN);
    let sh = GetSystemMetrics(SM_CYSCREEN);
    rc.left <= 0 && rc.top <= 0 && rc.right >= sw && rc.bottom >= sh
}

unsafe fn translate_key_pair(
    vk: u32,
    scan: u32,
    shift: bool,
    caps_lock: bool,
    hkl_en: HKL,
    hkl_th: HKL,
    mapper: &crate::layout::LayoutMapper,
) -> Option<(char, char)> {
    // Ignore numpad keys so numbers typed on Numpad never trigger false language switches
    if (0x60..=0x6F).contains(&vk) {
        return None;
    }

    let mut state = [0u8; 256];
    if shift {
        state[VK_SHIFT as usize] = 0x80;
        state[VK_LSHIFT as usize] = 0x80;
    }
    if caps_lock {
        state[VK_CAPITAL as usize] = 0x01;
    }

    let mut out_en = [0u16; 8];
    // `wFlags = 0x0004`: Windows 10 1607+ / Windows 11 flag preventing `ToUnicodeEx` from mutating kernel dead-key state
    let n_en = ToUnicodeEx(
        vk,
        scan,
        state.as_ptr(),
        out_en.as_mut_ptr(),
        out_en.len() as i32,
        0x0004,
        hkl_en,
    );
    if n_en <= 0 {
        return None;
    }
    let en_char = char::decode_utf16(out_en[..n_en as usize].iter().copied())
        .next()?
        .ok()?;
    if en_char.is_control() {
        return None;
    }

    // For Thai layout, Caps Lock on Windows Kedmanee does NOT shift Thai keys unless Shift is held
    let mut state_th = [0u8; 256];
    if shift {
        state_th[VK_SHIFT as usize] = 0x80;
        state_th[VK_LSHIFT as usize] = 0x80;
    }
    let mut out_th = [0u16; 8];
    let scan_th = if scan != 0 {
        scan
    } else {
        MapVirtualKeyExW(vk, 0, hkl_th)
    };
    let n_th = ToUnicodeEx(
        vk,
        scan_th,
        state_th.as_ptr(),
        out_th.as_mut_ptr(),
        out_th.len() as i32,
        0x0004,
        hkl_th,
    );

    let th_char = if n_th > 0 {
        char::decode_utf16(out_th[..n_th as usize].iter().copied())
            .next()
            .and_then(|r| r.ok())
            .filter(|c| !c.is_control())
            .or_else(|| mapper.en_char_to_th(en_char))?
    } else {
        mapper.en_char_to_th(en_char)?
    };

    Some((en_char, th_char))
}

#[inline]
unsafe fn send_single_vk(vk: u16) {
    let seq = [vk_input(vk, false), vk_input(vk, true)];
    SendInput(seq.len() as u32, seq.as_ptr(), size_of::<INPUT>() as i32);
}

#[inline]
unsafe fn send_unicode_char(ch: char) {
    let mut buf = [0u16; 2];
    let units = ch.encode_utf16(&mut buf);
    let mut inputs: Vec<INPUT> = Vec::with_capacity(units.len() * 2);
    for &u in units.iter() {
        inputs.push(unicode_input(u, false));
        inputs.push(unicode_input(u, true));
    }
    if !inputs.is_empty() {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        );
    }
}

#[inline]
unsafe fn request_layout_switch(
    target_lang: Lang,
    fg_hwnd: HWND,
    active_hwnd: HWND,
    focus_hwnd: HWND,
    hkl_en: HKL,
    hkl_th: HKL,
) {
    let target_hkl = match target_lang {
        Lang::English => hkl_en,
        Lang::Thai => hkl_th,
    };
    if target_hkl.is_null() {
        return;
    }
    if !focus_hwnd.is_null() {
        PostMessageW(
            focus_hwnd,
            WM_INPUTLANGCHANGEREQUEST,
            0,
            target_hkl as isize,
        );
    }
    if !active_hwnd.is_null() && active_hwnd != focus_hwnd {
        PostMessageW(
            active_hwnd,
            WM_INPUTLANGCHANGEREQUEST,
            0,
            target_hkl as isize,
        );
    }
    if !fg_hwnd.is_null() && fg_hwnd != focus_hwnd && fg_hwnd != active_hwnd {
        PostMessageW(fg_hwnd, WM_INPUTLANGCHANGEREQUEST, 0, target_hkl as isize);
    }
}

/// Atomically deletes `act.backspaces` characters, injects `act.replacement_text` via `KEYEVENTF_UNICODE`,
/// and switches the active Windows 10/11 keyboard layout to `act.target_lang`.
unsafe fn apply_correction_atomic(
    act: &CorrectionAction,
    fg_hwnd: HWND,
    active_hwnd: HWND,
    focus_hwnd: HWND,
    hkl_en: HKL,
    hkl_th: HKL,
) {
    let lshift_held = LSHIFT_DOWN.load(Ordering::Relaxed);
    let rshift_held = RSHIFT_DOWN.load(Ordering::Relaxed);
    let gshift_held = GSHIFT_DOWN.load(Ordering::Relaxed);

    let mut inputs: Vec<INPUT> =
        Vec::with_capacity((act.backspaces + act.replacement_text.len() + 6) * 2);

    // 1. Temporarily lift physical Shift so `VK_BACK` doesn't delete selection or trigger app Shift+Backspace
    if lshift_held {
        inputs.push(vk_input(VK_LSHIFT, true));
    }
    if rshift_held {
        inputs.push(vk_input(VK_RSHIFT, true));
    }
    if gshift_held {
        inputs.push(vk_input(VK_SHIFT, true));
    }

    // 2. Backspaces for actual displayed character count
    for _ in 0..act.backspaces {
        inputs.push(vk_input(VK_BACK, false));
        inputs.push(vk_input(VK_BACK, true));
    }

    // 3. Inject replacement text directly as UTF-16 Unicode events (layout-independent, instant, flicker-free!)
    for unit in act.replacement_text.encode_utf16() {
        if unit == b'\n' as u16 {
            inputs.push(vk_input(VK_RETURN, false));
            inputs.push(vk_input(VK_RETURN, true));
        } else if unit == b'\t' as u16 {
            inputs.push(vk_input(VK_TAB, false));
            inputs.push(vk_input(VK_TAB, true));
        } else {
            inputs.push(unicode_input(unit, false));
            inputs.push(unicode_input(unit, true));
        }
    }

    // 4. Restore physical Shift state if user is still holding Shift
    if lshift_held && LSHIFT_DOWN.load(Ordering::Relaxed) {
        inputs.push(vk_input(VK_LSHIFT, false));
    }
    if rshift_held && RSHIFT_DOWN.load(Ordering::Relaxed) {
        inputs.push(vk_input(VK_RSHIFT, false));
    }
    if gshift_held && GSHIFT_DOWN.load(Ordering::Relaxed) {
        inputs.push(vk_input(VK_SHIFT, false));
    }

    if !inputs.is_empty() {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        );
    }

    // 5. Switch Windows 10/11 input language across focused control, active GUI host, and top-level window
    request_layout_switch(
        act.target_lang,
        fg_hwnd,
        active_hwnd,
        focus_hwnd,
        hkl_en,
        hkl_th,
    );
}

#[inline]
fn vk_input(vk: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

#[inline]
fn unicode_input(utf16_unit: u16, key_up: bool) -> INPUT {
    let flags = if key_up {
        KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
    } else {
        KEYEVENTF_UNICODE
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: utf16_unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Converts highlighted text when the user presses `Shift + Caps Lock`.
unsafe fn convert_highlighted_selection(
    mapper: &crate::layout::LayoutMapper,
) -> Option<(String, String)> {
    // Lift Shift first so Ctrl+C doesn't become Ctrl+Shift+C (which opens DevTools in browsers!)
    let mut lift = Vec::new();
    if LSHIFT_DOWN.load(Ordering::Relaxed) {
        lift.push(vk_input(VK_LSHIFT, true));
    }
    if RSHIFT_DOWN.load(Ordering::Relaxed) {
        lift.push(vk_input(VK_RSHIFT, true));
    }
    if !lift.is_empty() {
        SendInput(lift.len() as u32, lift.as_ptr(), size_of::<INPUT>() as i32);
        thread::sleep(Duration::from_millis(15));
    }

    let backup = read_clipboard_unicode();
    let seq_before = GetClipboardSequenceNumber();

    // Simulate `Ctrl + C`
    let copy_seq = [
        vk_input(VK_CONTROL, false),
        vk_input(VK_C_CODE, false),
        vk_input(VK_C_CODE, true),
        vk_input(VK_CONTROL, true),
    ];
    SendInput(
        copy_seq.len() as u32,
        copy_seq.as_ptr(),
        size_of::<INPUT>() as i32,
    );

    // Wait up to 300ms for target app to populate clipboard
    let deadline = Instant::now() + Duration::from_millis(300);
    while GetClipboardSequenceNumber() == seq_before && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(12));
    }
    if GetClipboardSequenceNumber() == seq_before {
        return None;
    }

    let selected = read_clipboard_unicode()?;
    if selected.trim().is_empty() {
        if let Some(old) = backup {
            let _ = write_clipboard_unicode(&old);
        }
        return None;
    }

    let converted = mapper.toggle_selection_text(&selected);
    if converted == selected {
        if let Some(old) = backup {
            let _ = write_clipboard_unicode(&old);
        }
        return None;
    }

    if write_clipboard_unicode(&converted) {
        thread::sleep(Duration::from_millis(15));
        let paste_seq = [
            vk_input(VK_CONTROL, false),
            vk_input(VK_V_CODE, false),
            vk_input(VK_V_CODE, true),
            vk_input(VK_CONTROL, true),
        ];
        SendInput(
            paste_seq.len() as u32,
            paste_seq.as_ptr(),
            size_of::<INPUT>() as i32,
        );
        thread::sleep(Duration::from_millis(60));
    }

    if let Some(old) = backup {
        let _ = write_clipboard_unicode(&old);
    }

    Some((selected, converted))
}

unsafe fn read_clipboard_unicode() -> Option<String> {
    for _ in 0..5 {
        if OpenClipboard(null_mut()) != 0 {
            let handle = GetClipboardData(CF_UNICODETEXT_FMT);
            let mut result = None;
            if !handle.is_null() {
                let ptr = GlobalLock(handle) as *const u16;
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while *ptr.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    result = Some(String::from_utf16_lossy(slice));
                    GlobalUnlock(handle);
                }
            }
            CloseClipboard();
            return result;
        }
        thread::sleep(Duration::from_millis(10));
    }
    None
}

unsafe fn write_clipboard_unicode(text: &str) -> bool {
    let wide = to_wide(text);
    let byte_len = wide.len() * 2;
    for _ in 0..5 {
        if OpenClipboard(null_mut()) != 0 {
            EmptyClipboard();
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if !hmem.is_null() {
                let dst = GlobalLock(hmem) as *mut u16;
                if !dst.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                    GlobalUnlock(hmem);
                    SetClipboardData(CF_UNICODETEXT_FMT, hmem);
                    CloseClipboard();
                    return true;
                }
            }
            CloseClipboard();
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

// ============================================================================
// System Tray Icon, Procedural Rounded Badge Icon, Registry Startup & Menu
// ============================================================================

unsafe fn create_badge_icon(r: u8, g: u8, b: u8) -> HICON {
    let size = 32i32;
    let screen_dc = GetDC(null_mut());
    let mem_dc = CreateCompatibleDC(screen_dc);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [zeroed()],
    };

    let mut bits: *mut c_void = null_mut();
    let color_bmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    let old_bmp = SelectObject(mem_dc, color_bmp);

    if !bits.is_null() {
        std::ptr::write_bytes(bits as *mut u8, 0, (size * size * 4) as usize);
    }

    // Try rendering the embedded custom Pimpid Logo (`RT_GROUP_ICON` ID 1) + anti-aliased status dot
    let hinstance = GetModuleHandleW(null());
    let embedded_icon = LoadImageW(hinstance, 1 as *const u16, IMAGE_ICON, size, size, 0) as HICON;
    if !embedded_icon.is_null() && !bits.is_null() {
        DrawIconEx(
            mem_dc,
            0,
            0,
            embedded_icon,
            size,
            size,
            0,
            null_mut(),
            DI_NORMAL,
        );
        DestroyIcon(embedded_icon);

        // Paint crisp anti-aliased live mode dot at bottom-right (cx=25.5, cy=25.5)
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
        let cx = 25.5f32;
        let cy = 25.5f32;
        for y in 0..size {
            for x in 0..size {
                let dx = (x as f32 + 0.5) - cx;
                let dy = (y as f32 + 0.5) - cy;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist <= 6.2 {
                    let idx = (y * size + x) as usize;
                    // Outer dark halo ring (4.3..6.2), inner glowing status color (0..4.3)
                    let (sr, sg, sb, sa) = if dist <= 3.8 {
                        (r as f32, g as f32, b as f32, 1.0f32)
                    } else if dist <= 4.7 {
                        let t = (dist - 3.8) / 0.9;
                        (
                            r as f32 * (1.0 - t) + 15.0 * t,
                            g as f32 * (1.0 - t) + 23.0 * t,
                            b as f32 * (1.0 - t) + 42.0 * t,
                            1.0,
                        )
                    } else {
                        let edge_alpha = ((6.2 - dist) / 1.5).clamp(0.0, 1.0);
                        (15.0, 23.0, 42.0, edge_alpha)
                    };

                    let dst = px[idx];
                    let da = ((dst >> 24) & 0xFF) as f32 / 255.0;
                    let dr = ((dst >> 16) & 0xFF) as f32;
                    let dg = ((dst >> 8) & 0xFF) as f32;
                    let db = (dst & 0xFF) as f32;

                    let out_a = sa + da * (1.0 - sa);
                    let (or, og, ob) = if out_a > 0.001 {
                        (
                            (sr * sa + dr * da * (1.0 - sa)) / out_a,
                            (sg * sa + dg * da * (1.0 - sa)) / out_a,
                            (sb * sa + db * da * (1.0 - sa)) / out_a,
                        )
                    } else {
                        (0.0, 0.0, 0.0)
                    };
                    px[idx] = (((out_a * 255.0).round() as u32) << 24)
                        | (((or.round() as u32) & 0xFF) << 16)
                        | (((og.round() as u32) & 0xFF) << 8)
                        | ((ob.round() as u32) & 0xFF);
                }
            }
        }
    } else {
        // Fallback procedural rounded badge + bold "P"
        let brush = CreateSolidBrush(rgb(r, g, b));
        let old_brush = SelectObject(mem_dc, brush);
        RoundRect(mem_dc, 1, 1, size - 1, size - 1, 10, 10);

        SetBkMode(mem_dc, TRANSPARENT as i32);
        SetTextColor(mem_dc, rgb(255, 255, 255));
        let font = CreateFontW(
            -20,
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
        let old_font = SelectObject(mem_dc, font);
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: size,
            bottom: size,
        };
        let mut label = to_wide("P");
        DrawTextW(
            mem_dc,
            label.as_mut_ptr(),
            1,
            &mut rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        if !bits.is_null() {
            let px = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
            for p in px.iter_mut() {
                if (*p & 0x00FF_FFFF) != 0 {
                    *p |= 0xFF00_0000;
                }
            }
        }

        SelectObject(mem_dc, old_font);
        SelectObject(mem_dc, old_brush);
        DeleteObject(font);
        DeleteObject(brush);
    }

    SelectObject(mem_dc, old_bmp);
    DeleteDC(mem_dc);
    ReleaseDC(null_mut(), screen_dc);

    let mask_bmp = CreateBitmap(size, size, 1, 1, null());
    let icon_info = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let hicon = CreateIconIndirect(&icon_info);
    DeleteObject(color_bmp);
    DeleteObject(mask_bmp);
    hicon
}

unsafe fn add_or_update_tray_icon(hwnd: HWND, is_add: bool) {
    let mode = u8_to_mode(HOOK_MODE.load(Ordering::SeqCst));
    let mut hicon = null_mut();
    if let Some(lock) = UI_STATE.get() {
        if let Ok(st) = lock.lock() {
            hicon = match mode {
                OperatingMode::Auto => st.icon_auto,
                OperatingMode::Manual => st.icon_manual,
                OperatingMode::Disabled => st.icon_disabled,
            };
        }
    }

    let pending_ver = AVAILABLE_UPDATE
        .get()
        .and_then(|l| l.lock().ok().and_then(|u| u.as_ref().map(|r| r.version.clone())));

    let tip_str = if let Some(v) = pending_ver {
        format!("Pimpid (พิมพ์ผิด) — มีอัปเดตใหม่ v{v}! (คลิกขวาเพื่ออัปเดต)")
    } else {
        match mode {
            OperatingMode::Auto => format!("Pimpid (พิมพ์ผิด) v{APP_VERSION} — โหมดแก้คำอัตโนมัติ"),
            OperatingMode::Manual => {
                format!("Pimpid (พิมพ์ผิด) v{APP_VERSION} — โหมดกดสลับเอง (Shift+Backspace)")
            }
            OperatingMode::Disabled => {
                format!("Pimpid (พิมพ์ผิด) v{APP_VERSION} — ปิดการทำงานชั่วคราว")
            }
        }
    };

    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = hicon;

    let tip_w = to_wide(&tip_str);
    let copy_len = tip_w.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tip_w[..copy_len]);
    if copy_len == nid.szTip.len() {
        nid.szTip[copy_len - 1] = 0;
    }

    Shell_NotifyIconW(if is_add { NIM_ADD } else { NIM_MODIFY }, &nid);
}

/// Displays a native Windows 10/11 System Tray Notification Toast with Pimpid's custom logo.
/// Clicking the toast fires `NIN_BALLOONUSERCLICK_MSG` in `tray_wnd_proc`.
unsafe fn show_tray_balloon_notification(hwnd: HWND, title: &str, body: &str) {
    let mut logo_icon = null_mut();
    if let Some(lock) = UI_STATE.get() {
        if let Ok(st) = lock.lock() {
            logo_icon = st.app_logo_icon;
        }
    }

    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_INFO;
    if !logo_icon.is_null() {
        nid.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
        nid.hBalloonIcon = logo_icon;
    } else {
        nid.dwInfoFlags = NIIF_INFO;
    }

    let title_w = to_wide(title);
    let t_len = title_w.len().min(nid.szInfoTitle.len());
    nid.szInfoTitle[..t_len].copy_from_slice(&title_w[..t_len]);
    if t_len == nid.szInfoTitle.len() {
        nid.szInfoTitle[t_len - 1] = 0;
    }

    let body_w = to_wide(body);
    let b_len = body_w.len().min(nid.szInfo.len());
    nid.szInfo[..b_len].copy_from_slice(&body_w[..b_len]);
    if b_len == nid.szInfo.len() {
        nid.szInfo[b_len - 1] = 0;
    }

    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

fn spawn_update_check(hwnd: HWND, manual: bool) {
    if CHECKING_UPDATE_NOW.swap(true, Ordering::SeqCst) {
        return;
    }

    let base_dir = UI_STATE
        .get()
        .and_then(|l| l.lock().ok().map(|s| s.base_dir.clone()))
        .unwrap_or_else(|| PathBuf::from("."));

    let cfg = AppConfig::load_or_create(&base_dir);
    let resolved_repo = updater::resolve_github_repo(&cfg.updater.github_repo);

    let Some(repo) = resolved_repo else {
        CHECKING_UPDATE_NOW.store(false, Ordering::SeqCst);
        if manual {
            if let Some(slot) = UPDATE_CHECK_RESULT.get() {
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some((
                        true,
                        Err(
                            "ยังไม่ได้ระบุชื่อ GitHub Repository สำหรับเช็กอัปเดต\n\n\
                             วิธีตั้งค่า:\n\
                             1. เปิดไฟล์ config.toml แล้วใส่ชื่อ repo ในช่อง:\n\
                                github_repo = \"ชื่อผู้ใช้/ชื่อโปรเจกต์\"\n\
                             หรือ\n\
                             2. อัปโหลดโค้ดขึ้น GitHub — ระบบ GitHub Actions จะฝังชื่อ repo ลงในตัวติดตั้งให้อัตโนมัติครับ"
                                .into(),
                        ),
                    ));
                }
            }
            unsafe {
                PostMessageW(hwnd, WM_APP_UPDATE_CHECK_DONE, 0, 0);
            }
        }
        return;
    };

    if manual && OSD_ENABLED_FLAG.load(Ordering::SeqCst) {
        queue_osd_from_any_thread(
            hwnd,
            OsdPayload {
                badge: "UPD".into(),
                style: OsdBadgeStyle::Thai,
                main_text: "กำลังตรวจสอบเวอร์ชันล่าสุด...".into(),
                hint_text: repo.clone(),
                position: crate::config::OsdPosition::BottomRight,
                duration_ms: 1400,
                max_opacity: 235,
            },
        );
    }

    let hwnd_usize = hwnd as usize;
    let _ = thread::Builder::new()
        .name("pimpid-update-check".into())
        .spawn(move || {
            let res = updater::check_for_github_update(&repo);
            CHECKING_UPDATE_NOW.store(false, Ordering::SeqCst);
            if let Some(slot) = UPDATE_CHECK_RESULT.get() {
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some((manual, res));
                }
            }
            unsafe {
                PostMessageW(hwnd_usize as HWND, WM_APP_UPDATE_CHECK_DONE, 0, 0);
            }
        });
}

fn trigger_self_update(hwnd: HWND) {
    let Some(info) = AVAILABLE_UPDATE
        .get()
        .and_then(|l| l.lock().ok().and_then(|g| g.clone()))
    else {
        return;
    };

    if APPLYING_UPDATE_NOW.swap(true, Ordering::SeqCst) {
        return;
    }

    queue_osd_from_any_thread(
        hwnd,
        OsdPayload {
            badge: "UPD".into(),
            style: OsdBadgeStyle::Thai,
            main_text: format!("กำลังดาวน์โหลดและอัปเดตเป็น v{}...", info.version),
            hint_text: "กรุณารอสักครู่ โปรแกรมจะเริ่มใหม่อัตโนมัติ".into(),
            position: crate::config::OsdPosition::BottomRight,
            duration_ms: 8000,
            max_opacity: 245,
        },
    );

    let hwnd_usize = hwnd as usize;
    let _ = thread::Builder::new()
        .name("pimpid-self-updater".into())
        .spawn(move || {
            let outcome = updater::download_and_stage_self_update(&info).map(|()| info.version);
            if let Some(slot) = UPDATE_APPLY_RESULT.get() {
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(outcome);
                }
            }
            unsafe {
                PostMessageW(hwnd_usize as HWND, WM_APP_UPDATE_APPLY_DONE, 0, 0);
            }
        });
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn is_startup_enabled() -> bool {
    let mut hkey: HKEY = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        to_wide(RUN_REG_PATH).as_ptr(),
        0,
        KEY_READ,
        &mut hkey,
    ) != 0
    {
        return false;
    }
    let exists = RegQueryValueExW(
        hkey,
        to_wide(RUN_REG_NAME).as_ptr(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    ) == 0;
    RegCloseKey(hkey);
    exists
}

unsafe fn set_startup_enabled(enable: bool) {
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
        if let Ok(exe) = std::env::current_exe() {
            let quoted = format!("\"{}\"", exe.display());
            let data = to_wide(&quoted);
            RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            );
        }
    } else {
        RegDeleteValueW(hkey, val_name.as_ptr());
    }
    RegCloseKey(hkey);
}

unsafe fn show_tray_context_menu(hwnd: HWND) {
    let hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }

    let mode = u8_to_mode(HOOK_MODE.load(Ordering::SeqCst));
    let osd_on = OSD_ENABLED_FLAG.load(Ordering::SeqCst);
    let startup_on = is_startup_enabled();
    let pending_update = AVAILABLE_UPDATE
        .get()
        .and_then(|l| l.lock().ok().and_then(|u| u.clone()));

    if let Some(rel) = &pending_update {
        AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_APPLY_UPDATE,
            to_wide(&format!(
                "✨ อัปเดตเป็นเวอร์ชันใหม่ (v{}) — คลิกเพื่ออัปเดตทันที",
                rel.version
            ))
            .as_ptr(),
        );
        AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
    }

    AppendMenuW(
        hmenu,
        MF_STRING | if mode == OperatingMode::Auto { MF_CHECKED } else { MF_UNCHECKED },
        CMD_MODE_AUTO,
        to_wide("โหมดแก้คำอัตโนมัติ (Auto)").as_ptr(),
    );
    AppendMenuW(
        hmenu,
        MF_STRING | if mode == OperatingMode::Manual { MF_CHECKED } else { MF_UNCHECKED },
        CMD_MODE_MANUAL,
        to_wide("โหมดกดสลับเอง (Manual — Shift+Backspace)").as_ptr(),
    );
    AppendMenuW(
        hmenu,
        MF_STRING | if mode == OperatingMode::Disabled { MF_CHECKED } else { MF_UNCHECKED },
        CMD_MODE_DISABLED,
        to_wide("ปิดการทำงานชั่วคราว (Disabled)").as_ptr(),
    );
    AppendMenuW(hmenu, MF_SEPARATOR, 0, null());

    AppendMenuW(
        hmenu,
        MF_STRING | if osd_on { MF_CHECKED } else { MF_UNCHECKED },
        CMD_TOGGLE_OSD,
        to_wide("แสดงแถบแจ้งเตือนจิ๋ว (Mini OSD)").as_ptr(),
    );
    AppendMenuW(
        hmenu,
        MF_STRING | if startup_on { MF_CHECKED } else { MF_UNCHECKED },
        CMD_TOGGLE_STARTUP,
        to_wide("เริ่มอัตโนมัติเมื่อเปิดเครื่อง (Startup)").as_ptr(),
    );
    AppendMenuW(hmenu, MF_SEPARATOR, 0, null());

    AppendMenuW(
        hmenu,
        MF_STRING,
        CMD_OPEN_FOLDER,
        to_wide("เปิดโฟลเดอร์ตั้งค่าและพจนานุกรม...").as_ptr(),
    );
    AppendMenuW(
        hmenu,
        MF_STRING,
        CMD_RELOAD_CONFIG,
        to_wide("โหลดตั้งค่าและพจนานุกรมใหม่").as_ptr(),
    );
    AppendMenuW(
        hmenu,
        MF_STRING,
        CMD_CHECK_UPDATE,
        to_wide("ตรวจสอบอัปเดตเวอร์ชัน...").as_ptr(),
    );
    AppendMenuW(hmenu, MF_SEPARATOR, 0, null());

    AppendMenuW(
        hmenu,
        MF_STRING,
        CMD_ABOUT,
        to_wide(&format!("เกี่ยวกับ Pimpid (พิมพ์ผิด) v{APP_VERSION}")).as_ptr(),
    );
    AppendMenuW(
        hmenu,
        MF_STRING,
        CMD_EXIT,
        to_wide("ออกจากโปรแกรม").as_ptr(),
    );

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(
        hmenu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    );
    DestroyMenu(hmenu);
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(|| unsafe { tray_wnd_proc_inner(hwnd, msg, wparam, lparam) }) {
        Ok(r) => r,
        Err(_) => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn tray_wnd_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let taskbar_created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if taskbar_created != 0 && msg == taskbar_created {
        // Explorer restarted: tray icon was wiped, re-add it
        add_or_update_tray_icon(hwnd, true);
        return 0;
    }
    match msg {
        WM_TRAYICON => {
            let ev = (lparam as u32) & 0xFFFF;
            if ev == WM_RBUTTONUP {
                show_tray_context_menu(hwnd);
            } else if ev == NIN_BALLOONUSERCLICK_MSG {
                // Friend clicked the Windows Notification Toast -> immediately download & update!
                let has_update = AVAILABLE_UPDATE
                    .get()
                    .and_then(|l| l.lock().ok().map(|u| u.is_some()))
                    .unwrap_or(false);
                if has_update {
                    trigger_self_update(hwnd);
                }
            } else if ev == WM_LBUTTONDBLCLK {
                let has_update = AVAILABLE_UPDATE
                    .get()
                    .and_then(|l| l.lock().ok().map(|u| u.is_some()))
                    .unwrap_or(false);
                if has_update {
                    trigger_self_update(hwnd);
                } else {
                    send_worker(WorkerEvent::ToggleMode);
                }
            }
            0
        }
        WM_APP_SHOW_OSD => {
            let payload = PENDING_OSD
                .get()
                .and_then(|l| l.lock().ok().and_then(|mut s| s.take()));
            if let Some(p) = payload {
                if let Some(st_lock) = UI_STATE.get() {
                    if let Ok(st) = st_lock.lock() {
                        show_osd(st.osd_hwnd, p);
                    }
                }
            }
            0
        }
        WM_APP_SYNC_TRAY => {
            add_or_update_tray_icon(hwnd, false);
            0
        }
        WM_APP_UPDATE_CHECK_DONE => {
            let outcome = UPDATE_CHECK_RESULT
                .get()
                .and_then(|l| l.lock().ok().and_then(|mut s| s.take()));
            if let Some((manual, result)) = outcome {
                match result {
                    Ok(Some(rel)) => {
                        let already_notified_same = AVAILABLE_UPDATE
                            .get()
                            .and_then(|l| {
                                l.lock().ok().map(|cur| {
                                    cur.as_ref().map(|c| c.version == rel.version).unwrap_or(false)
                                })
                            })
                            .unwrap_or(false);

                        if let Some(slot) = AVAILABLE_UPDATE.get() {
                            if let Ok(mut guard) = slot.lock() {
                                *guard = Some(rel.clone());
                            }
                        }
                        add_or_update_tray_icon(hwnd, false);

                        if manual {
                            let notes_preview = if rel.release_notes.is_empty() {
                                String::new()
                            } else {
                                let trimmed: String =
                                    rel.release_notes.chars().take(280).collect();
                                format!("\n\nสิ่งใหม่ในเวอร์ชันนี้:\n{trimmed}")
                            };
                            let prompt = format!(
                                "พบเวอร์ชันใหม่: Pimpid v{} (ปัจจุบัน v{APP_VERSION}){notes_preview}\n\nต้องการอัปเดตและเริ่มโปรแกรมใหม่ทันทีเลยหรือไม่?",
                                rel.version
                            );
                            let ans = MessageBoxW(
                                hwnd,
                                to_wide(&prompt).as_ptr(),
                                to_wide("พบอัปเดตเวอร์ชันใหม่").as_ptr(),
                                MB_YESNO | MB_ICONINFORMATION,
                            );
                            if ans == 6 {
                                trigger_self_update(hwnd);
                            }
                        } else if !already_notified_same {
                            let note_line = rel
                                .release_notes
                                .lines()
                                .find(|l| !l.trim().is_empty())
                                .map(|l| l.trim().trim_start_matches(['#', '-', '*', ' ']))
                                .unwrap_or("");
                            let body = if note_line.is_empty() {
                                "คลิกที่แจ้งเตือนนี้เพื่ออัปเดตไฟล์และเริ่มใหม่โดยอัตโนมัติ".to_string()
                            } else {
                                format!("{note_line}\nคลิกที่นี่เพื่ออัปเดตไฟล์อัตโนมัติ")
                            };
                            show_tray_balloon_notification(
                                hwnd,
                                &format!("Pimpid มีอัปเดตเวอร์ชันใหม่ (v{})!", rel.version),
                                &body,
                            );
                        }
                    }
                    Ok(None) => {
                        if manual {
                            if OSD_ENABLED_FLAG.load(Ordering::SeqCst) {
                                queue_osd_from_any_thread(
                                    hwnd,
                                    OsdPayload {
                                        badge: "OK".into(),
                                        style: OsdBadgeStyle::Thai,
                                        main_text: format!(
                                            "คุณใช้เวอร์ชันล่าสุดแล้ว (v{APP_VERSION})"
                                        ),
                                        hint_text: String::new(),
                                        position: crate::config::OsdPosition::BottomRight,
                                        duration_ms: 2000,
                                        max_opacity: 235,
                                    },
                                );
                            } else {
                                MessageBoxW(
                                    hwnd,
                                    to_wide(&format!(
                                        "คุณกำลังใช้งาน Pimpid เวอร์ชันล่าสุดแล้วครับ (v{APP_VERSION})"
                                    ))
                                    .as_ptr(),
                                    to_wide("ตรวจสอบอัปเดต").as_ptr(),
                                    MB_OK | MB_ICONINFORMATION,
                                );
                            }
                        }
                    }
                    Err(err_msg) => {
                        if manual {
                            MessageBoxW(
                                hwnd,
                                to_wide(&err_msg).as_ptr(),
                                to_wide("ตรวจสอบอัปเดต Pimpid").as_ptr(),
                                MB_OK | MB_ICONINFORMATION,
                            );
                        }
                    }
                }
            }
            0
        }
        WM_APP_UPDATE_APPLY_DONE => {
            let res = UPDATE_APPLY_RESULT
                .get()
                .and_then(|l| l.lock().ok().and_then(|mut s| s.take()));
            if let Some(outcome) = res {
                match outcome {
                    Ok(_new_ver) => {
                        // New `pimpid.exe --updated-to <ver>` has already been spawned; exit cleanly now!
                        PostQuitMessage(0);
                    }
                    Err(err_msg) => {
                        APPLYING_UPDATE_NOW.store(false, Ordering::SeqCst);
                        MessageBoxW(
                            hwnd,
                            to_wide(&format!("อัปเดตอัตโนมัติไม่สำเร็จ:\n{err_msg}")).as_ptr(),
                            to_wide("Pimpid Auto-Update").as_ptr(),
                            MB_OK | MB_ICONERROR,
                        );
                    }
                }
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_WATCHDOG {
                // Periodically refresh Low-Level Hooks so Windows sleep/resume never leaves hooks stale
                let hinstance = GetModuleHandleW(null());
                if let Some(st_lock) = UI_STATE.get() {
                    if let Ok(mut st) = st_lock.lock() {
                        if !st.kb_hook.is_null() {
                            UnhookWindowsHookEx(st.kb_hook);
                        }
                        if !st.ms_hook.is_null() {
                            UnhookWindowsHookEx(st.ms_hook);
                        }
                        st.kb_hook = SetWindowsHookExW(
                            WH_KEYBOARD_LL,
                            Some(low_level_keyboard_proc),
                            hinstance,
                            0,
                        );
                        st.ms_hook = SetWindowsHookExW(
                            WH_MOUSE_LL,
                            Some(low_level_mouse_proc),
                            hinstance,
                            0,
                        );
                    }
                }
            } else if wparam == TIMER_INITIAL_UPDATE_CHECK {
                KillTimer(hwnd, TIMER_INITIAL_UPDATE_CHECK);
                spawn_update_check(hwnd, false);
            } else if wparam == TIMER_PERIODIC_UPDATE_CHECK {
                spawn_update_check(hwnd, false);
            }
            0
        }
        WM_COMMAND => {
            let cmd = wparam & 0xFFFF;
            match cmd {
                CMD_APPLY_UPDATE => trigger_self_update(hwnd),
                CMD_CHECK_UPDATE => spawn_update_check(hwnd, true),
                CMD_MODE_AUTO => send_worker(WorkerEvent::SetMode(OperatingMode::Auto)),
                CMD_MODE_MANUAL => send_worker(WorkerEvent::SetMode(OperatingMode::Manual)),
                CMD_MODE_DISABLED => send_worker(WorkerEvent::SetMode(OperatingMode::Disabled)),
                CMD_TOGGLE_OSD => {
                    let next = !OSD_ENABLED_FLAG.load(Ordering::SeqCst);
                    OSD_ENABLED_FLAG.store(next, Ordering::SeqCst);
                    send_worker(WorkerEvent::SetOsdEnabled(next));
                }
                CMD_TOGGLE_STARTUP => {
                    let next = !is_startup_enabled();
                    set_startup_enabled(next);
                }
                CMD_OPEN_FOLDER => {
                    if let Some(st_lock) = UI_STATE.get() {
                        if let Ok(st) = st_lock.lock() {
                            let dir_w = to_wide(&st.base_dir.to_string_lossy());
                            ShellExecuteW(
                                null_mut(),
                                to_wide("open").as_ptr(),
                                dir_w.as_ptr(),
                                null(),
                                null(),
                                1,
                            );
                        }
                    }
                }
                CMD_RELOAD_CONFIG => send_worker(WorkerEvent::ReloadAll),
                CMD_ABOUT => {
                    let about_msg = format!(
                        "Pimpid (พิมพ์ผิด) v{APP_VERSION}\n\
                         โปรแกรมแก้พิมพ์ผิดภาษา ไทย ↔ อังกฤษ อัตโนมัติสำหรับ Windows 10/11\n\n\
                         ปุ่มลัดใช้งาน:\n\
                         • Shift + Backspace : ย้อนกลับคำที่เพิ่งแก้ / สลับภาษาคำที่กำลังพิมพ์\n\
                         • Shift + Caps Lock : สลับภาษาข้อความที่ลากคลุมดำไว้\n\
                         • Ctrl + Caps Lock  : สลับโหมด อัตโนมัติ ↔ กดสลับเอง"
                    );
                    MessageBoxW(
                        hwnd,
                        to_wide(&about_msg).as_ptr(),
                        to_wide("เกี่ยวกับ Pimpid (พิมพ์ผิด)").as_ptr(),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
                CMD_EXIT => {
                    PostQuitMessage(0);
                }
                _ => {}
            }
            0
        }
        WM_CLOSE | WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
