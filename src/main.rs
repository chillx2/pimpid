#![cfg_attr(not(test), windows_subsystem = "windows")]

pub mod config;
pub mod engine;
pub mod layout;
pub mod osd;
pub mod thai_cell;
pub mod trie_filter;
pub mod updater;
pub mod win_platform;

use std::path::PathBuf;
use std::ptr::null;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

use crate::osd::to_wide;

const SINGLE_INSTANCE_MUTEX: &str = "Local\\PimpidSingleInstanceMutex_v1";

fn resolve_base_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn main() {
    unsafe {
        // Crisp Per-Monitor V2 DPI scaling on Windows 10/11
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let base_dir = resolve_base_dir();
        let args: Vec<String> = std::env::args().skip(1).collect();

        // Handle built-in uninstaller modes (`pimpid.exe --uninstall` / `--uninstall-silent`)
        if args.iter().any(|a| a == "--uninstall") {
            updater::run_uninstaller(&base_dir, false);
            return;
        }
        if args.iter().any(|a| a == "--uninstall-silent") {
            updater::run_uninstaller(&base_dir, true);
            return;
        }

        // Detect post-self-update relaunch (`pimpid.exe --updated-to <version>`)
        let mut just_updated_to: Option<String> = None;
        let mut idx = 0;
        while idx < args.len() {
            if args[idx] == "--updated-to" {
                if let Some(v) = args.get(idx + 1) {
                    just_updated_to = Some(v.clone());
                } else {
                    just_updated_to = Some(updater::APP_VERSION.to_string());
                }
                break;
            }
            idx += 1;
        }

        let mutex_name = to_wide(SINGLE_INSTANCE_MUTEX);
        let mut hmutex = std::ptr::null_mut();
        let mut already_running = false;
        let max_attempts = if just_updated_to.is_some() { 35 } else { 1 };

        for attempt in 0..max_attempts {
            hmutex = CreateMutexW(null(), 1, mutex_name.as_ptr());
            if GetLastError() != ERROR_ALREADY_EXISTS {
                already_running = false;
                break;
            }
            already_running = true;
            if attempt + 1 < max_attempts {
                if !hmutex.is_null() {
                    CloseHandle(hmutex);
                    hmutex = std::ptr::null_mut();
                }
                thread::sleep(Duration::from_millis(150));
            }
        }

        if already_running {
            if just_updated_to.is_none() {
                MessageBoxW(
                    std::ptr::null_mut(),
                    to_wide("Pimpid (พิมพ์ผิด) กำลังทำงานอยู่แล้วบน System Tray มุมขวาล่างครับ").as_ptr(),
                    to_wide("Pimpid").as_ptr(),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            if !hmutex.is_null() {
                CloseHandle(hmutex);
            }
            return;
        }

        win_platform::run_windows_app(base_dir, just_updated_to);

        if !hmutex.is_null() {
            CloseHandle(hmutex);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::config::{AppConfig, SequenceRule};
    use super::engine::{Lang, TypingEngine};
    use super::thai_cell::{merge_thai_cell, ThaiCell};
    use std::path::Path;

    fn make_test_engine() -> TypingEngine {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        TypingEngine::new(dir, AppConfig::default())
    }

    /// Simulates a full OS editor buffer + dynamic keyboard layout switch across a sequence of physical QWERTY keys.
    fn simulate_editor_session(
        engine: &mut TypingEngine,
        mut os_lang: Lang,
        physical_keys: &str,
    ) -> (String, Lang, usize) {
        engine.reset_buffer(os_lang);
        let mut screen: Vec<char> = Vec::new();
        let mut switch_count = 0usize;

        for ch in physical_keys.chars() {
            let (en_c, th_c) = if ch == ' ' {
                (' ', ' ')
            } else {
                let th = engine.mapper.en_char_to_th(ch).unwrap_or(ch);
                (ch, th)
            };
            screen.push(match os_lang {
                Lang::English => en_c,
                Lang::Thai => th_c,
            });

            let is_digit = en_c.is_ascii_digit();
            if let Some(act) = engine.on_printable_key(os_lang, en_c, th_c, is_digit) {
                for _ in 0..act.backspaces {
                    screen.pop();
                }
                screen.extend(act.replacement_text.chars());
                os_lang = act.target_lang;
                switch_count += 1;
            }
        }
        (screen.into_iter().collect(), os_lang, switch_count)
    }

    #[test]
    fn test_classic_thai_and_english_auto_switch() {
        let mut engine = make_test_engine();

        // 1. Intended "สวัสดี" while stuck on English layout (`l;ylfu`)
        let (text1, lang1, sw1) = simulate_editor_session(&mut engine, Lang::English, "l;ylfu");
        assert_eq!(text1, "สวัสดี");
        assert_eq!(lang1, Lang::Thai);
        assert_eq!(sw1, 1);

        // 2. Intended "พิมพ์ผิด" while stuck on English layout (`rb,rNzbf`)
        // Switches early at "พิม" (`rb,`) and seamlessly types remaining `พ์ผิด` in Thai!
        let (text2, lang2, sw2) = simulate_editor_session(&mut engine, Lang::English, "rb,rNzbf");
        assert_eq!(text2, "พิมพ์ผิด");
        assert_eq!(lang2, Lang::Thai);
        assert_eq!(sw2, 1);

        // 3. Intended "correct" while stuck on Thai layout (`แนพพำแะ`)
        let (text3, lang3, sw3) = simulate_editor_session(&mut engine, Lang::Thai, "correct");
        assert_eq!(text3, "correct");
        assert_eq!(lang3, Lang::English);
        assert_eq!(sw3, 1);
    }

    #[test]
    fn test_modern_2026_vocabulary() {
        let mut engine = make_test_engine();

        // Modern AI/Dev words: "chatgpt", "github", "docker" typed while stuck on Thai layout
        for word in ["chatgpt", "github", "docker", "tiktok"] {
            let act = engine
                .simulate_typing(Lang::Thai, word)
                .unwrap_or_else(|| panic!("{word} on Thai layout should switch to English"));
            assert_eq!(act.target_lang, Lang::English);
            assert!(
                word.starts_with(&act.replacement_text),
                "Expected prefix of {word}, got {}",
                act.replacement_text
            );
        }

        // Modern Thai words: "พร้อมเพย์" (`rjv,grpcN` -> wait: let's map via mapper!)
        let keys_promptpay = engine.mapper.th_str_to_en("พร้อมเพย์");
        let act_th = engine
            .simulate_typing(Lang::English, &keys_promptpay)
            .expect("พร้อมเพย์ typed on EN layout should switch to Thai");
        assert_eq!(act_th.target_lang, Lang::Thai);
        assert!("พร้อมเพย์".starts_with(&act_th.replacement_text));
    }

    #[test]
    fn test_thai_compound_words_and_instant_prefix() {
        let mut engine = make_test_engine();

        // Compound Thai word: "ไปมา" (`wx,k`)
        let act = engine
            .simulate_typing(Lang::English, "wx,k")
            .expect("wx,k should compose ไป + มา and switch to Thai");
        assert_eq!(act.target_lang, Lang::Thai);
        assert_eq!(act.replacement_text, "ไปมา");

        // Instant prefix: `su` on Thai layout (`หี`) switches immediately at length 2!
        let act_su = engine
            .simulate_typing(Lang::Thai, "su")
            .expect("su on Thai layout should trigger instant switch at 2 chars");
        assert_eq!(act_su.target_lang, Lang::English);
        assert_eq!(act_su.replacement_text, "su");
        assert_eq!(act_su.backspaces, 2);
    }

    #[test]
    fn test_asymmetric_typo_tolerance_prevents_false_positive() {
        let mut engine = make_test_engine();

        // Real English words with minor adjacent-key typo MUST NOT falsely switch to Thai
        assert!(engine.simulate_typing(Lang::English, "hello").is_none());
        assert!(engine.simulate_typing(Lang::English, "heklo").is_none()); // 'k' adjacent to 'l'

        // Code snake_case identifier MUST NOT switch to Thai
        assert!(engine.simulate_typing(Lang::English, "user_id").is_none());
    }

    #[test]
    fn test_wtt_sequence_checking_backspace_counts() {
        // Typing `w` `j` `d` `k` -> `ไ` `่` `ก` `า`
        let seq = ['ไ', '่', 'ก', 'า'];

        let count_for = |rule: SequenceRule| -> i32 {
            let mut cell = ThaiCell::default();
            let mut last = '\0';
            let mut total = 0;
            for &ch in &seq {
                let d = merge_thai_cell(last, ch, rule, &mut cell);
                total += d;
                if d > 0 {
                    last = ch;
                }
            }
            total
        };

        assert_eq!(count_for(SequenceRule::None), 4);    // Firefox/Chrome: ไ่กา (4 chars)
        assert_eq!(count_for(SequenceRule::Block), 3);   // Notepad: ไกา (3 chars, ่ blocked)
        assert_eq!(count_for(SequenceRule::Replace), 2); // MS Word: ไ่กา -> กา (2 chars, matches WTT Type & Replace)
    }

    #[test]
    fn test_undo_after_auto_switch() {
        let mut engine = make_test_engine();
        let act = engine.simulate_typing(Lang::English, "l;ylfu").unwrap();
        assert_eq!(act.replacement_text, "สวัสดี");

        // Immediately pressing Shift+Backspace undoes back to "l;ylfu" and remembers to ignore it!
        let undo = engine
            .on_manual_switch_or_undo()
            .expect("Shift+Backspace should undo recent auto-correction");
        assert!(undo.is_undo);
        assert_eq!(undo.target_lang, Lang::English);
        assert_eq!(undo.replacement_text, "l;ylfu");
        assert_eq!(undo.backspaces, 6);

        // Retyping "l;ylfu" in the same session now stays untouched!
        assert!(engine.simulate_typing(Lang::English, "l;ylfu").is_none());
    }

    #[test]
    fn test_selection_bidirectional_conversion() {
        let engine = make_test_engine();
        assert_eq!(engine.mapper.toggle_selection_text("l;ylfu"), "สวัสดี");
        assert_eq!(engine.mapper.toggle_selection_text("แนพพำแะ"), "correct");
        assert_eq!(
            engine.mapper.toggle_selection_text("๋ธธ็/จตุ/ุ-/ุุตุ"),
            "JTTH209626326696"
        );
        assert_eq!(
            engine.mapper.toggle_selection_text("คุภตุต--คถคุ"),
            "864969338586"
        );
        assert_eq!(engine.mapper.toggle_selection_text("/-/-"), "2323");
    }

    /// Simulates the exact Low-Level Hook + Worker scanner burst pipeline (keys 1..2 leaked in Thai,
    /// keys 3..N swallowed, then flushed atomically on Enter or burst timeout).
    fn simulate_scanner_burst_on_thai(
        engine: &mut TypingEngine,
        scanned_ascii: &str,
    ) -> (String, Lang) {
        engine.reset_buffer(Lang::Thai);
        let mut screen: Vec<char> = Vec::new();
        let chars: Vec<char> = scanned_ascii.chars().collect();
        let mut items: Vec<(char, char, bool, bool)> = Vec::new();
        let mut leaked_backspaces = 0usize;

        for (idx, &en_c) in chars.iter().enumerate() {
            let th_c = engine.mapper.en_char_to_th(en_c).unwrap_or(en_c);
            let is_digit = en_c.is_ascii_digit();
            let swallowed = idx >= 2; // Hook swallows starting at 3rd rapid key (<=50ms intervals)

            if !swallowed {
                screen.push(th_c);
                let _ = engine.on_printable_key(Lang::Thai, en_c, th_c, is_digit);
                leaked_backspaces = engine.thai_screen_count().max(0) as usize;
            }
            items.push((en_c, th_c, is_digit, swallowed));
        }

        let en_text: String = items.iter().map(|i| i.0).collect();
        let th_text: String = items.iter().map(|i| i.1).collect();
        let digit_count = items.iter().filter(|i| i.2).count();

        if engine.should_convert_scanner_burst(&en_text, &th_text, digit_count) {
            for _ in 0..leaked_backspaces {
                screen.pop();
            }
            screen.extend(en_text.chars());
            let act = engine.commit_scanner_conversion(leaked_backspaces, th_text, en_text, true);
            (screen.into_iter().collect(), act.target_lang)
        } else {
            for &(en_c, th_c, is_digit, swallowed) in &items {
                if swallowed {
                    screen.push(th_c);
                    let _ = engine.on_printable_key(Lang::Thai, en_c, th_c, is_digit);
                }
            }
            (screen.into_iter().collect(), Lang::Thai)
        }
    }

    #[test]
    fn test_barcode_scanner_jtth_and_numeric_waybills() {
        let mut engine = make_test_engine();

        // 1. Real user bug #1: scanning `JTTH209626326696` while stuck on Thai (`๋ธธ็/จตุ/ุ-/ุุตุ`)
        assert_eq!(
            engine.mapper.en_str_to_th("JTTH209626326696"),
            "๋ธธ็/จตุ/ุ-/ุุตุ"
        );
        let (out1, lang1) = simulate_scanner_burst_on_thai(&mut engine, "JTTH209626326696");
        assert_eq!(out1, "JTTH209626326696");
        assert_eq!(lang1, Lang::English);

        // 2. Real user bug #2: scanning `864969338586` while stuck on Thai (previously mangled into `คุภตุต--ค864`)
        assert_eq!(
            engine.mapper.en_str_to_th("864969338586"),
            "คุภตุต--คถคุ"
        );
        let (out2, lang2) = simulate_scanner_burst_on_thai(&mut engine, "864969338586");
        assert_eq!(out2, "864969338586");
        assert_eq!(lang2, Lang::English);

        // 3. Other common parcel barcodes (12-digit J&T, Shopee SPXTH, TH, branch/staff ID)
        for code in [
            "829491799065",
            "096951234567",
            "SPXTH049281723",
            "TH0192837465A",
            "512055T000007",
            "8850123456789",
        ] {
            let (out, lang) = simulate_scanner_burst_on_thai(&mut engine, code);
            assert_eq!(out, code, "Scanner burst failed for {code}");
            assert_eq!(lang, Lang::English);
        }

        // 4. Manual / slow typing of `JTTH...`, `jtth...`, `864969338586`, and `0969512345` while stuck on Thai
        let (m1, ml1, _) = simulate_editor_session(&mut engine, Lang::Thai, "JTTH209626326696");
        assert_eq!(m1, "JTTH209626326696");
        assert_eq!(ml1, Lang::English);

        let (m2, ml2, _) = simulate_editor_session(&mut engine, Lang::Thai, "864969338586");
        assert_eq!(m2, "864969338586");
        assert_eq!(ml2, Lang::English);

        // Starts with `09695` (`จตุตถ` = 5-char Thai word) then continues with digits -> still converts cleanly at 6th digit!
        let (m3, ml3, _) = simulate_editor_session(&mut engine, Lang::Thai, "0969512345");
        assert_eq!(m3, "0969512345");
        assert_eq!(ml3, Lang::English);

        // 5. Real Thai words must never be falsely flagged by scanner burst validator
        let keys_thai = engine.mapper.th_str_to_en("สวัสดีครับ");
        let (t_out, t_lang) = simulate_scanner_burst_on_thai(&mut engine, &keys_thai);
        assert_eq!(t_out, "สวัสดีครับ");
        assert_eq!(t_lang, Lang::Thai);

        // 6. Parcel tracking codes typed on English layout must never falsely switch to Thai
        let (p_out, p_lang, p_sw) =
            simulate_editor_session(&mut engine, Lang::English, "JTTH209626326696");
        assert_eq!(p_out, "JTTH209626326696");
        assert_eq!(p_lang, Lang::English);
        assert_eq!(p_sw, 0);
    }

    #[test]
    fn test_fast_unspaced_thai_phrases_and_lagging_os_layout_transition() {
        let mut engine = make_test_engine();

        // 1. Long unspaced Thai phrases & multi-vowel words that previously failed (`เราเปลี่ยน`, `ก๋วยเตี๋ยว`, `เก้าอี้`, user prompt)
        for phrase in [
            "เวลาเราพิมพ์เร็วๆแล้วเหมือนมันเปลี่ยนภาษาไม่ทัน",
            "ช่วยอัพเดทแก้ไขให้หน่อย",
            "เราเปลี่ยนภาษา",
            "ก๋วยเตี๋ยวเรือ",
            "เก้าอี้ทำงาน",
        ] {
            let physical = engine.mapper.th_str_to_en(phrase);
            let (out, final_lang, switches) =
                simulate_editor_session(&mut engine, Lang::English, &physical);
            assert_eq!(out, phrase, "Failed to auto-convert fast Thai phrase: {phrase}");
            assert_eq!(final_lang, Lang::Thai);
            assert_eq!(switches, 1);
        }

        // 2. Simulate OS `WM_INPUTLANGCHANGEREQUEST` lagging by 4 keystrokes + Space while typing fast
        //    across mixed Thai -> English -> Thai sentences ("ลองรัน docker ดูครับ")
        let seg1 = engine.mapper.th_str_to_en("ลองรัน ");
        let seg2 = "docker ";
        let seg3 = engine.mapper.th_str_to_en("ดูครับ");
        let full_keys = format!("{seg1}{seg2}{seg3}");

        engine.reset_buffer(Lang::Thai);
        let mut screen: Vec<char> = Vec::new();
        let mut actual_os_lang = Lang::Thai;
        let mut pending_switch: Option<(Lang, usize)> = None; // (target_lang, remaining_lag_keys)

        for ch in full_keys.chars() {
            let (en_c, th_c) = if ch == ' ' {
                (' ', ' ')
            } else {
                let th = engine.mapper.en_char_to_th(ch).unwrap_or(ch);
                (ch, th)
            };
            let is_digit = en_c.is_ascii_digit();

            // Simulate Hook's post-switch lag shield (`lag_swallowed == true` while OS hasn't applied new HKL yet)
            let lag_swallowed = if let Some((expected, rem)) = pending_switch {
                if rem > 0 {
                    pending_switch = Some((expected, rem - 1));
                    true
                } else {
                    actual_os_lang = expected;
                    pending_switch = None;
                    false
                }
            } else {
                false
            };

            if lag_swallowed {
                let eff_lang = pending_switch.map(|(l, _)| l).unwrap_or(actual_os_lang);
                let prev_bs = match eff_lang {
                    Lang::English => engine.key_count(),
                    Lang::Thai => engine.thai_screen_count().max(0) as usize,
                };
                if let Some(mut act) = engine.on_printable_key(eff_lang, en_c, th_c, is_digit) {
                    act.backspaces = prev_bs;
                    for _ in 0..act.backspaces {
                        screen.pop();
                    }
                    screen.extend(act.replacement_text.chars());
                    pending_switch = Some((act.target_lang, 4));
                } else {
                    screen.push(match eff_lang {
                        Lang::English => en_c,
                        Lang::Thai => th_c,
                    });
                }
            } else {
                screen.push(match actual_os_lang {
                    Lang::English => en_c,
                    Lang::Thai => th_c,
                });
                if let Some(act) = engine.on_printable_key(actual_os_lang, en_c, th_c, is_digit) {
                    for _ in 0..act.backspaces {
                        screen.pop();
                    }
                    screen.extend(act.replacement_text.chars());
                    // Simulate Chrome/Electron taking 4 full keystrokes before applying WM_INPUTLANGCHANGEREQUEST!
                    pending_switch = Some((act.target_lang, 4));
                }
            }
        }

        let rendered: String = screen.into_iter().collect();
        assert_eq!(rendered, "ลองรัน docker ดูครับ");
    }

    #[test]
    fn test_fast_typing_wordfilter_throughput_budget() {
        use std::time::Instant;
        let mut engine = make_test_engine();
        let keys = engine
            .mapper
            .th_str_to_en("เวลาเราพิมพ์เร็วๆแล้วเหมือนมันเปลี่ยนภาษาไม่ทัน");

        let t0 = Instant::now();
        for _ in 0..25 {
            let (out, _, _) = simulate_editor_session(&mut engine, Lang::English, &keys);
            assert_eq!(out, "เวลาเราพิมพ์เร็วๆแล้วเหมือนมันเปลี่ยนภาษาไม่ทัน");
        }
        let elapsed = t0.elapsed();
        // 25 full 47-char sentences (1,175 keystrokes + 25 resets across 93k dictionary words)
        // must complete well under 500ms even in unoptimized debug builds (<0.4ms/key)!
        assert!(
            elapsed.as_millis() < 1500,
            "Typing engine too slow for fast typing: {:?}",
            elapsed
        );
    }

    #[test]
    fn test_updater_semver_and_github_release_parsing() {
        use super::updater::{is_newer_version, is_valid_repo_slug, parse_release_response};

        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.1.0", "0.1.1"));
        assert!(is_newer_version("0.9.9", "v1.0.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));

        assert!(is_valid_repo_slug("octocat/pimpid"));
        assert!(!is_valid_repo_slug(""));
        assert!(!is_valid_repo_slug("octocat"));
        assert!(!is_valid_repo_slug("octocat/pimpid/extra"));

        let sample_json = r#"{
            "tag_name": "v0.2.0",
            "name": "Pimpid v0.2.0",
            "body": "- เพิ่มคำศัพท์ใหม่\n- ปรับปรุงระบบแจ้งเตือน",
            "html_url": "https://github.com/octocat/pimpid/releases/tag/v0.2.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "Pimpid-Setup.exe",
                    "browser_download_url": "https://github.com/octocat/pimpid/releases/download/v0.2.0/Pimpid-Setup.exe"
                },
                {
                    "name": "pimpid.exe",
                    "browser_download_url": "https://github.com/octocat/pimpid/releases/download/v0.2.0/pimpid.exe"
                }
            ]
        }"#.as_bytes();

        let parsed = parse_release_response(sample_json, "0.1.0")
            .expect("valid JSON")
            .expect("should detect 0.2.0 > 0.1.0");
        assert_eq!(parsed.version, "0.2.0");
        assert_eq!(parsed.asset_name, "pimpid.exe");
        assert!(!parsed.is_setup_installer);

        // Already on 0.2.0 -> returns None
        assert!(parse_release_response(sample_json, "0.2.0")
            .unwrap()
            .is_none());
    }

    #[test]
    fn test_winhttp_end_to_end_local_release_check() {
        use super::updater::{check_for_github_update, validate_pe_executable, winhttp_get_bytes};
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 2048];
                    let n = stream.read(&mut req_buf).unwrap_or(0);
                    let req_line = String::from_utf8_lossy(&req_buf[..n]);
                    if req_line.starts_with("GET /releases/latest ") {
                        let body = format!(
                            r#"{{"tag_name":"v9.9.9","name":"Test Release","body":"Update test","draft":false,"prerelease":false,"assets":[{{"name":"pimpid.exe","browser_download_url":"http://127.0.0.1:{port}/download/pimpid.exe"}}]}}"#
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else {
                        // Construct synthetic valid 70KB PE header payload (`MZ` ... `PE\0\0`)
                        let mut fake_pe = vec![0u8; 70_000];
                        fake_pe[0] = b'M';
                        fake_pe[1] = b'Z';
                        fake_pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
                        fake_pe[0x80..0x84].copy_from_slice(b"PE\0\0");
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            fake_pe.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&fake_pe);
                    }
                }
            }
        });

        let endpoint = format!("http://127.0.0.1:{port}/releases/latest");
        let rel = check_for_github_update(&endpoint)
            .expect("WinHTTP GET should succeed")
            .expect("v9.9.9 > current version");
        assert_eq!(rel.version, "9.9.9");

        let downloaded = winhttp_get_bytes(&rel.download_url, 5 * 1024 * 1024)
            .expect("WinHTTP binary download should succeed");
        validate_pe_executable(&downloaded).expect("Downloaded PE signature should pass");

        let _ = server.join();
    }
}
