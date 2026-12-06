use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OperatingMode {
    Auto,
    Manual,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SequenceRule {
    None,
    Block,
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OsdPosition {
    #[serde(alias = "caret", alias = "bottom-left")]
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThresholdConfig {
    pub min_chars: usize,
    pub max_chars: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistanceConfig {
    pub adjacent_column: f64,
    pub shift_mismatch: f64,
    pub substitution: f64,
    pub quota_per_char: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsdConfig {
    pub enabled: bool,
    pub show_on_auto: bool,
    pub show_on_manual: bool,
    pub show_on_mode_toggle: bool,
    pub position: OsdPosition,
    pub duration_ms: u32,
    pub opacity: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuardConfig {
    pub skip_fullscreen_apps: bool,
    pub skip_code_identifiers: bool,
    pub auto_learn_english: bool,
    pub excluded_processes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppRulesConfig {
    pub default_sequence_rule: SequenceRule,
    pub replace_apps: Vec<String>,
    pub block_apps: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdaterConfig {
    pub auto_check: bool,
    pub check_interval_hours: u32,
    pub github_repo: String,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            auto_check: true,
            check_interval_hours: 6,
            github_repo: crate::updater::COMPILE_TIME_GITHUB_REPO
                .unwrap_or(crate::updater::DEFAULT_GITHUB_REPO)
                .to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub mode: OperatingMode,
    pub threshold: ThresholdConfig,
    pub distance: DistanceConfig,
    pub osd: OsdConfig,
    pub guards: GuardConfig,
    pub app_rules: AppRulesConfig,
    #[serde(default)]
    pub updater: UpdaterConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            mode: OperatingMode::Auto,
            threshold: ThresholdConfig {
                min_chars: 3,
                max_chars: 8,
            },
            distance: DistanceConfig {
                adjacent_column: 0.15,
                shift_mismatch: 0.40,
                substitution: 1.00,
                quota_per_char: 0.12,
            },
            osd: OsdConfig {
                enabled: true,
                show_on_auto: true,
                show_on_manual: true,
                show_on_mode_toggle: true,
                position: OsdPosition::BottomLeft,
                duration_ms: 1600,
                opacity: 235,
            },
            guards: GuardConfig {
                skip_fullscreen_apps: true,
                skip_code_identifiers: true,
                auto_learn_english: true,
                excluded_processes: vec![
                    "cmd".into(),
                    "powershell".into(),
                    "pwsh".into(),
                    "windowsterminal".into(),
                    "wezterm-gui".into(),
                    "alacritty".into(),
                    "keepass".into(),
                    "keepassxc".into(),
                    "1password".into(),
                    "bitwarden".into(),
                ],
            },
            app_rules: AppRulesConfig {
                default_sequence_rule: SequenceRule::None,
                replace_apps: vec![
                    "winword".into(),
                    "excel".into(),
                    "powerpnt".into(),
                    "mspub".into(),
                ],
                block_apps: vec![
                    "notepad".into(),
                    "wordpad".into(),
                ],
            },
            updater: UpdaterConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn load_or_create(base_dir: &Path) -> Self {
        let cfg_path = base_dir.join("config.toml");
        if cfg_path.exists() {
            if let Ok(raw) = fs::read_to_string(&cfg_path) {
                if let Ok(parsed) = toml::from_str::<AppConfig>(&raw) {
                    return parsed;
                }
            }
        }
        let default_cfg = Self::default();
        let _ = default_cfg.save(base_dir);
        default_cfg
    }

    pub fn save(&self, base_dir: &Path) -> std::io::Result<()> {
        let cfg_path: PathBuf = base_dir.join("config.toml");
        let header = "# =========================================================\n\
                      # Pimpid (พิมพ์ผิด) Configuration File (Windows 10/11)\n\
                      # แก้ไขค่าต่างๆ แล้วคลิกขวาที่ไอคอน Pimpid > โหลดตั้งค่าใหม่\n\
                      # =========================================================\n\n";
        let body = toml::to_string_pretty(self).unwrap_or_default();
        fs::write(cfg_path, format!("{header}{body}"))
    }

    pub fn sequence_rule_for_process(&self, proc_name: &str) -> SequenceRule {
        let lower = proc_name.trim().to_ascii_lowercase();
        let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
        if self.app_rules.replace_apps.iter().any(|p| p.eq_ignore_ascii_case(stem)) {
            SequenceRule::Replace
        } else if self.app_rules.block_apps.iter().any(|p| p.eq_ignore_ascii_case(stem)) {
            SequenceRule::Block
        } else {
            self.app_rules.default_sequence_rule
        }
    }

    pub fn is_process_excluded(&self, proc_name: &str) -> bool {
        let lower = proc_name.trim().to_ascii_lowercase();
        let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
        self.guards
            .excluded_processes
            .iter()
            .any(|p| p.eq_ignore_ascii_case(stem))
    }

    pub fn build_process_map(&self) -> HashMap<String, SequenceRule> {
        let mut map = HashMap::new();
        for p in &self.app_rules.replace_apps {
            map.insert(p.to_ascii_lowercase(), SequenceRule::Replace);
        }
        for p in &self.app_rules.block_apps {
            map.insert(p.to_ascii_lowercase(), SequenceRule::Block);
        }
        map
    }
}
