use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, KEY_WRITE, REG_DWORD, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, MessageBoxW, PostMessageW, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO,
    WM_CLOSE,
};

use crate::osd::to_wide;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const UNINSTALL_REG_KEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Pimpid";
pub const RUN_REG_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const RUN_REG_NAME: &str = "Pimpid";

/// Compile-time default GitHub repository (`owner/repo`). Defaults to `chillx2/pimpid` and can be
/// overridden by `PIMPID_GITHUB_REPO` (e.g. GitHub Actions) or `config.toml`.
pub const DEFAULT_GITHUB_REPO: &str = "chillx2/pimpid";
pub const COMPILE_TIME_GITHUB_REPO: Option<&str> = option_env!("PIMPID_GITHUB_REPO");

#[derive(Debug, Clone)]
pub struct UpdateReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub release_title: String,
    pub release_notes: String,
    pub html_url: String,
    pub download_url: String,
    pub asset_name: String,
    pub is_setup_installer: bool,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseJson {
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAssetJson>,
}

#[derive(Debug, Deserialize)]
struct GithubAssetJson {
    name: String,
    browser_download_url: String,
}

/// Resolves the effective `owner/repo` string from `config.toml` or compile-time `PIMPID_GITHUB_REPO`.
pub fn resolve_github_repo(configured_repo: &str) -> Option<String> {
    let trimmed = configured_repo.trim().trim_matches('/');
    if is_valid_repo_slug(trimmed) {
        return Some(trimmed.to_string());
    }
    if let Some(env_repo) = COMPILE_TIME_GITHUB_REPO {
        let env_trimmed = env_repo.trim().trim_matches('/');
        if is_valid_repo_slug(env_trimmed) {
            return Some(env_trimmed.to_string());
        }
    }
    Some(DEFAULT_GITHUB_REPO.to_string())
}

pub fn is_valid_repo_slug(slug: &str) -> bool {
    if slug.is_empty()
        || slug.contains("YOUR_GITHUB_USERNAME")
        || slug.contains('<')
        || slug.contains('>')
        || slug.contains(' ')
    {
        return false;
    }
    let mut parts = slug.split('/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    !owner.is_empty() && !repo.is_empty() && parts.next().is_none()
}

pub fn parse_semver(ver: &str) -> (u32, u32, u32) {
    let cleaned = ver.trim().trim_start_matches(['v', 'V']);
    let core = cleaned.split(['-', '+']).next().unwrap_or(cleaned);
    let mut nums = core
        .split('.')
        .map(|s| s.parse::<u32>().unwrap_or(0));
    (
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
    )
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    parse_semver(candidate) > parse_semver(current)
}

struct ParsedUrl {
    secure: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_http_url(url: &str) -> Result<ParsedUrl, String> {
    let (secure, rest, default_port) = if let Some(r) = url.strip_prefix("https://") {
        (true, r, 443u16)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r, 80u16)
    } else {
        return Err(format!("Unsupported URL scheme: {url}"));
    };

    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };

    let (host, port) = match host_port.rfind(':') {
        Some(colon) => {
            let h = &host_port[..colon];
            let p = host_port[colon + 1..]
                .parse::<u16>()
                .map_err(|_| format!("Invalid port in URL: {url}"))?;
            (h.to_string(), p)
        }
        None => (host_port.to_string(), default_port),
    };

    if host.is_empty() {
        return Err("Empty host in URL".into());
    }

    Ok(ParsedUrl {
        secure,
        host,
        port,
        path_and_query: path.to_string(),
    })
}

/// Performs a lightweight native Windows HTTP/HTTPS GET using `WinHTTP` (follows GitHub redirects automatically).
pub fn winhttp_get_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let parsed = parse_http_url(url)?;

    unsafe {
        let ua = to_wide(&format!("Pimpid-Updater/{APP_VERSION} (Windows NT 10.0)"));
        let h_session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            null(),
            null(),
            0,
        );
        if h_session.is_null() {
            return Err("ไม่สามารถเริ่มต้นระบบเครือข่าย WinHTTP ได้".into());
        }

        WinHttpSetTimeouts(h_session, 8_000, 10_000, 15_000, 30_000);

        let host_w = to_wide(&parsed.host);
        let h_connect = WinHttpConnect(h_session, host_w.as_ptr(), parsed.port, 0);
        if h_connect.is_null() {
            WinHttpCloseHandle(h_session);
            return Err(format!("ไม่สามารถเชื่อมต่อกับเซิร์ฟเวอร์ {} ได้", parsed.host));
        }

        let verb_w = to_wide("GET");
        let path_w = to_wide(&parsed.path_and_query);
        let flags = if parsed.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let h_request = WinHttpOpenRequest(
            h_connect,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            null(),
            null(),
            null(),
            flags,
        );
        if h_request.is_null() {
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err("ไม่สามารถสร้างคำขอ HTTP ได้".into());
        }

        let headers_w = to_wide("Accept: application/vnd.github+json, application/octet-stream, */*\r\n");
        let sent = WinHttpSendRequest(
            h_request,
            headers_w.as_ptr(),
            u32::MAX,
            null(),
            0,
            0,
            0,
        );
        if sent == FALSE {
            WinHttpCloseHandle(h_request);
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err("ส่งคำขอตรวจสอบอัปเดตไม่สำเร็จ (โปรดตรวจสอบอินเทอร์เน็ต)".into());
        }

        if WinHttpReceiveResponse(h_request, null_mut()) == FALSE {
            WinHttpCloseHandle(h_request);
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err("ไม่ได้รับการตอบกลับจากเซิร์ฟเวอร์อัปเดต".into());
        }

        let mut status_code: u32 = 0;
        let mut status_size = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            h_request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status_code as *mut u32 as *mut _,
            &mut status_size,
            null_mut(),
        );

        if status_code != 200 {
            WinHttpCloseHandle(h_request);
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            if status_code == 404 {
                return Err("ยังไม่พบ Release บน GitHub Repository นี้ (HTTP 404)".into());
            }
            return Err(format!("เซิร์ฟเวอร์ตอบกลับด้วยรหัส HTTP {status_code}"));
        }

        let mut body = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(h_request, &mut avail) == FALSE {
                WinHttpCloseHandle(h_request);
                WinHttpCloseHandle(h_connect);
                WinHttpCloseHandle(h_session);
                return Err("เกิดข้อผิดพลาดระหว่างอ่านข้อมูลอัปเดต".into());
            }
            if avail == 0 {
                break;
            }
            if body.len() + (avail as usize) > max_bytes {
                WinHttpCloseHandle(h_request);
                WinHttpCloseHandle(h_connect);
                WinHttpCloseHandle(h_session);
                return Err("ไฟล์อัปเดตมีขนาดใหญ่เกินกำหนด".into());
            }
            let chunk_len = avail as usize;
            let start = body.len();
            body.resize(start + chunk_len, 0u8);
            let mut read_bytes: u32 = 0;
            if WinHttpReadData(
                h_request,
                body[start..].as_mut_ptr() as *mut _,
                avail,
                &mut read_bytes,
            ) == FALSE
            {
                WinHttpCloseHandle(h_request);
                WinHttpCloseHandle(h_connect);
                WinHttpCloseHandle(h_session);
                return Err("ดาวน์โหลดไฟล์อัปเดตไม่สมบูรณ์".into());
            }
            body.truncate(start + (read_bytes as usize));
        }

        WinHttpCloseHandle(h_request);
        WinHttpCloseHandle(h_connect);
        WinHttpCloseHandle(h_session);
        Ok(body)
    }
}

/// Queries GitHub Releases API (or a custom release JSON endpoint URL for testing) and returns `Some(UpdateReleaseInfo)` if newer.
pub fn check_for_github_update(repo_or_endpoint: &str) -> Result<Option<UpdateReleaseInfo>, String> {
    let api_url = if repo_or_endpoint.starts_with("http://") || repo_or_endpoint.starts_with("https://") {
        repo_or_endpoint.to_string()
    } else {
        format!("https://api.github.com/repos/{repo_or_endpoint}/releases/latest")
    };

    let raw_json = winhttp_get_bytes(&api_url, 2 * 1024 * 1024)?;
    parse_release_response(&raw_json, APP_VERSION)
}

pub fn parse_release_response(
    raw_json: &[u8],
    current_version: &str,
) -> Result<Option<UpdateReleaseInfo>, String> {
    let rel: GithubReleaseJson = serde_json::from_slice(raw_json)
        .map_err(|e| format!("รูปแบบข้อมูล Release ไม่ถูกต้อง: {e}"))?;

    if rel.draft || rel.prerelease {
        return Ok(None);
    }

    let clean_ver = rel.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    if !is_newer_version(current_version, &clean_ver) {
        return Ok(None);
    }

    // Prefer direct `pimpid.exe` asset for sub-second atomic swap; fall back to `Pimpid-Setup.exe`
    let selected_asset = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("pimpid.exe"))
        .map(|a| (a.name.clone(), a.browser_download_url.clone(), false))
        .or_else(|| {
            rel.assets
                .iter()
                .find(|a| {
                    let lower = a.name.to_ascii_lowercase();
                    lower.ends_with(".exe") && (lower.contains("setup") || lower.contains("pimpid"))
                })
                .map(|a| (a.name.clone(), a.browser_download_url.clone(), true))
        });

    let (asset_name, download_url, is_setup_installer) = match selected_asset {
        Some(found) => found,
        None => {
            return Err(format!(
                "พบเวอร์ชันใหม่ ({}) แต่ยังไม่มีไฟล์ .exe แนบในหน้า GitHub Release",
                rel.tag_name
            ));
        }
    };

    let title = if rel.name.trim().is_empty() {
        format!("Pimpid {}", rel.tag_name)
    } else {
        rel.name.trim().to_string()
    };

    Ok(Some(UpdateReleaseInfo {
        version: clean_ver,
        tag_name: rel.tag_name,
        release_title: title,
        release_notes: rel.body.trim().to_string(),
        html_url: rel.html_url,
        download_url,
        asset_name,
        is_setup_installer,
    }))
}

/// Validates that downloaded bytes look like a genuine Windows PE `.exe`.
pub fn validate_pe_executable(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 65_536 {
        return Err("ไฟล์อัปเดตที่ดาวน์โหลดมามีขนาดผิดปกติ".into());
    }
    if &bytes[0..2] != b"MZ" {
        return Err("ไฟล์อัปเดตไม่ใช่โปรแกรม Windows (.exe) ที่ถูกต้อง".into());
    }
    let pe_off = u32::from_le_bytes([bytes[0x3C], bytes[0x3D], bytes[0x3E], bytes[0x3F]]) as usize;
    if pe_off + 4 > bytes.len() || &bytes[pe_off..pe_off + 4] != b"PE\0\0" {
        return Err("โครงสร้าง PE Header ของไฟล์อัปเดตไม่สมบูรณ์".into());
    }
    Ok(())
}

/// Downloads the release `.exe`, atomically swaps it with the running executable (or runs silent setup),
/// spawns the updated `pimpid.exe`, and signals caller to exit immediately.
pub fn download_and_stage_self_update(info: &UpdateReleaseInfo) -> Result<(), String> {
    let exe_bytes = winhttp_get_bytes(&info.download_url, 64 * 1024 * 1024)?;
    validate_pe_executable(&exe_bytes)?;

    let current_exe =
        std::env::current_exe().map_err(|e| format!("ไม่พบตำแหน่งไฟล์โปรแกรมปัจจุบัน: {e}"))?;
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| "ไม่พบโฟลเดอร์ของโปรแกรม".to_string())?;

    if info.is_setup_installer {
        // Stage and run silent setup upgrader (`Pimpid-Setup.exe --silent --updated-to <ver>`)
        let setup_tmp = exe_dir.join("Pimpid-Setup.update.exe");
        fs::write(&setup_tmp, &exe_bytes)
            .map_err(|e| format!("บันทึกไฟล์ตัวติดตั้งอัปเดตไม่สำเร็จ: {e}"))?;
        let cmd = format!(
            "\"{}\" --silent --updated-to {}",
            setup_tmp.display(),
            info.version
        );
        spawn_detached_command(&cmd, exe_dir, false)?;
        return Ok(());
    }

    // Standard super-fast in-place `.exe` swap:
    // 1. Write new binary to `pimpid.new.exe`
    // 2. Rename running `pimpid.exe` -> `pimpid.old.exe`
    // 3. Rename `pimpid.new.exe` -> `pimpid.exe`
    // 4. Launch `pimpid.exe --updated-to <ver>`
    let new_path = exe_dir.join("pimpid.new.exe");
    let old_path = exe_dir.join("pimpid.old.exe");

    let _ = fs::remove_file(&new_path);
    let _ = fs::remove_file(&old_path);

    fs::write(&new_path, &exe_bytes)
        .map_err(|e| format!("ไม่สามารถเขียนไฟล์อัปเดตลงโฟลเดอร์โปรแกรมได้: {e}"))?;

    if let Err(e) = fs::rename(&current_exe, &old_path) {
        let _ = fs::remove_file(&new_path);
        return Err(format!("ไม่สามารถสลับไฟล์โปรแกรมเดิมได้: {e}"));
    }

    if let Err(e) = fs::rename(&new_path, &current_exe) {
        // Rollback immediately so user is never left without `pimpid.exe`!
        let _ = fs::rename(&old_path, &current_exe);
        return Err(format!("ไม่สามารถวางไฟล์เวอร์ชันใหม่ได้: {e}"));
    }

    let launch_cmd = format!(
        "\"{}\" --updated-to {}",
        current_exe.display(),
        info.version
    );
    if let Err(e) = spawn_detached_command(&launch_cmd, exe_dir, false) {
        return Err(format!("อัปเดตไฟล์สำเร็จ แต่เปิดโปรแกรมใหม่ไม่สำเร็จ: {e}"));
    }

    Ok(())
}

pub fn spawn_detached_command(
    cmd_line: &str,
    work_dir: &Path,
    no_window: bool,
) -> Result<(), String> {
    unsafe {
        let mut cmd_w = to_wide(cmd_line);
        let dir_w = to_wide(&work_dir.to_string_lossy());
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let flags = if no_window { CREATE_NO_WINDOW } else { 0 };

        let ok = CreateProcessW(
            null(),
            cmd_w.as_mut_ptr(),
            null(),
            null(),
            FALSE,
            flags,
            null(),
            dir_w.as_ptr(),
            &si,
            &mut pi,
        );
        if ok == FALSE {
            return Err("CreateProcessW failed".into());
        }
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        Ok(())
    }
}

/// Cleans up leftover `pimpid.old.exe` / `Pimpid-Setup.update.exe` on startup after an update,
/// and refreshes `DisplayVersion` in Windows Installed Apps registry if registered.
pub fn cleanup_post_update_files(base_dir: &Path) {
    for leftover in ["pimpid.old.exe", "pimpid.new.exe", "Pimpid-Setup.update.exe"] {
        let p = base_dir.join(leftover);
        if p.exists() {
            for _ in 0..8 {
                if fs::remove_file(&p).is_ok() {
                    break;
                }
                thread::sleep(Duration::from_millis(150));
            }
        }
    }
    unsafe {
        refresh_installed_version_if_present();
    }
}

unsafe fn refresh_installed_version_if_present() {
    let mut hkey: HKEY = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        to_wide(UNINSTALL_REG_KEY).as_ptr(),
        0,
        KEY_SET_VALUE,
        &mut hkey,
    ) == 0
    {
        let ver_w = to_wide(APP_VERSION);
        let name_w = to_wide("DisplayVersion");
        RegSetValueExW(
            hkey,
            name_w.as_ptr(),
            0,
            REG_SZ,
            ver_w.as_ptr() as *const u8,
            (ver_w.len() * 2) as u32,
        );
        RegCloseKey(hkey);
    }
}

/// Registers `Pimpid (พิมพ์ผิด)` under Windows "Settings > Apps > Installed apps" (`HKCU\...\Uninstall\Pimpid`).
pub unsafe fn register_uninstaller_entry(install_dir: &Path, exe_path: &Path) {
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
        RegSetValueExW(
            hkey,
            n.as_ptr(),
            0,
            REG_DWORD,
            &val as *const u32 as *const u8,
            4,
        );
    };

    let exe_str = exe_path.to_string_lossy();
    let uninstall_cmd = format!("\"{exe_str}\" --uninstall");

    set_str("DisplayName", "Pimpid (พิมพ์ผิด)");
    set_str("DisplayVersion", APP_VERSION);
    set_str("Publisher", "Pimpid Contributors");
    set_str("DisplayIcon", &format!("{exe_str},0"));
    set_str("InstallLocation", &install_dir.to_string_lossy());
    set_str("UninstallString", &uninstall_cmd);
    set_str("QuietUninstallString", &format!("\"{exe_str}\" --uninstall-silent"));
    set_dword("NoModify", 1);
    set_dword("NoRepair", 1);
    set_dword("EstimatedSize", 2600); // ~2.6 MB in KB

    RegCloseKey(hkey);
}

/// Gracefully asks any running `pimpid.exe` instance to close (`WM_CLOSE` on `PimpidTrayHostClass`).
pub unsafe fn stop_running_pimpid_instance() {
    let class_w = to_wide("PimpidTrayHostClass");
    for _ in 0..15 {
        let hwnd = FindWindowW(class_w.as_ptr(), null());
        if hwnd.is_null() {
            break;
        }
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
        thread::sleep(Duration::from_millis(120));
    }
}

pub fn start_menu_shortcut_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| {
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Pimpid (พิมพ์ผิด).lnk")
    })
}

/// Interactive or silent uninstaller (`pimpid.exe --uninstall` / `--uninstall-silent`).
pub unsafe fn run_uninstaller(base_dir: &Path, silent: bool) {
    if !silent {
        let ans = MessageBoxW(
            null_mut(),
            to_wide("ต้องการถอนการติดตั้งโปรแกรม Pimpid (พิมพ์ผิด) ออกจากเครื่องหรือไม่?").as_ptr(),
            to_wide("ถอนการติดตั้ง Pimpid").as_ptr(),
            MB_YESNO | MB_ICONQUESTION,
        );
        if ans != 6 {
            // IDYES = 6
            return;
        }
    }

    let remove_user_data = if silent {
        false
    } else {
        let ans = MessageBoxW(
            null_mut(),
            to_wide(
                "ต้องการลบไฟล์ตั้งค่าส่วนตัวและคำศัพท์ที่สอนเพิ่มไว้ (config.toml / dict) ไปด้วยเลยหรือไม่?\n\n• กด Yes = ลบเกลี้ยงทั้งหมด\n• กด No = เก็บคำศัพท์ส่วนตัวไว้เผื่อกลับมาลงใหม่",
            )
            .as_ptr(),
            to_wide("ถอนการติดตั้ง Pimpid").as_ptr(),
            MB_YESNO | MB_ICONQUESTION,
        );
        ans == 6
    };

    // 1. Stop running tray instance
    stop_running_pimpid_instance();

    // 2. Remove Startup registry value
    let mut hrun: HKEY = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        to_wide(RUN_REG_PATH).as_ptr(),
        0,
        KEY_WRITE,
        &mut hrun,
    ) == 0
    {
        RegDeleteValueW(hrun, to_wide(RUN_REG_NAME).as_ptr());
        RegCloseKey(hrun);
    }

    // 3. Remove Uninstall registry key
    RegDeleteKeyW(HKEY_CURRENT_USER, to_wide(UNINSTALL_REG_KEY).as_ptr());

    // 4. Remove Start Menu shortcut
    if let Some(lnk) = start_menu_shortcut_path() {
        let _ = fs::remove_file(lnk);
    }

    // 5. Remove files if requested
    if remove_user_data {
        let _ = fs::remove_file(base_dir.join("config.toml"));
        let _ = fs::remove_dir_all(base_dir.join("dict"));
    }

    // 6. Schedule background self-deletion of `pimpid.exe` (and empty install folder) after this process exits
    if let Ok(curr_exe) = std::env::current_exe() {
        let temp_dir = std::env::temp_dir();
        let cleanup_cmd = if remove_user_data {
            format!(
                "cmd.exe /C ping 127.0.0.1 -n 3 > nul & del /f /q \"{}\" & rmdir /s /q \"{}\"",
                curr_exe.display(),
                base_dir.display()
            )
        } else {
            format!(
                "cmd.exe /C ping 127.0.0.1 -n 3 > nul & del /f /q \"{}\"",
                curr_exe.display()
            )
        };
        let _ = spawn_detached_command(&cleanup_cmd, &temp_dir, true);
    }

    if !silent {
        MessageBoxW(
            null_mut(),
            to_wide("ถอนการติดตั้ง Pimpid (พิมพ์ผิด) เรียบร้อยแล้วครับ").as_ptr(),
            to_wide("ถอนการติดตั้งสำเร็จ").as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
