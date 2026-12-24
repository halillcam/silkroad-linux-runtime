use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const CONFIG_SUBDIR: &str = "silkroad-linux-runtime";
pub const LAUNCHER_CONFIG_FILE: &str = "launcher.conf";

/// UI language for `sro-launcher`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiLanguage {
    Tr,
    En,
}

impl UiLanguage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tr => "tr",
            Self::En => "en",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Tr => "Türkçe",
            Self::En => "English",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tr" | "turkish" | "türkçe" => Self::Tr,
            _ => Self::En,
        }
    }
}

/// Launch mode selectable from `sro-launcher` and `sro-runtime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    DirectClient,
    Launcher,
}

impl LaunchMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DirectClient => "direct",
            Self::Launcher => "launcher",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "launcher" => Self::Launcher,
            _ => Self::DirectClient,
        }
    }
}

/// Strategy for making physical `ı` / `I` open Inventory on Turkish Q keyboards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurkishKeyboardMode {
    /// Automatically uses `en_US.UTF-8` (`ToAscii('I') == 'i'`) when host layout is Turkish Q.
    Auto,
    /// Forces `en_US.UTF-8` locale (`ACP=1252`, `ToAscii('I') == 'i'`).
    EnUsAscii,
    /// Temporarily switches XKB group to `us` during game lifetime (restored on exit).
    UsKeymapSession,
    /// Forces `tr_TR.UTF-8` (`ACP=1254`) for full CP1254 ANSI strings.
    TrLocale,
    /// Leaves host locale and XKB group untouched.
    Off,
}

impl TurkishKeyboardMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::EnUsAscii => "en-us",
            Self::UsKeymapSession => "us-keymap",
            Self::TrLocale => "tr-locale",
            Self::Off => "off",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (TR-Q Fix)",
            Self::EnUsAscii => "EN-US ToAscii",
            Self::UsKeymapSession => "US XKB Session",
            Self::TrLocale => "TR CP1254",
            Self::Off => "Off",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "en-us" | "en_us" | "enus" | "ascii" => Some(Self::EnUsAscii),
            "us-keymap" | "us" | "xkb-us" => Some(Self::UsKeymapSession),
            "tr-locale" | "tr" | "cp1254" => Some(Self::TrLocale),
            "off" | "none" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::EnUsAscii,
            Self::EnUsAscii => Self::UsKeymapSession,
            Self::UsKeymapSession => Self::TrLocale,
            Self::TrLocale => Self::Off,
            Self::Off => Self::Auto,
        }
    }
}

/// Persisted launcher settings and installer-discovered server profiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherConfig {
    pub language: UiLanguage,
    pub last_exe: Option<PathBuf>,
    pub resolution: String,
    pub dxvk_enabled: bool,
    pub runner: String,
    pub launch_mode: LaunchMode,
    pub tr_keyboard_mode: TurkishKeyboardMode,
    pub saved_profiles: Vec<PathBuf>,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            language: UiLanguage::En,
            last_exe: None,
            resolution: "Auto".to_string(),
            dxvk_enabled: true,
            runner: "Auto".to_string(),
            launch_mode: LaunchMode::Launcher,
            tr_keyboard_mode: TurkishKeyboardMode::Auto,
            saved_profiles: Vec::new(),
        }
    }
}

impl LauncherConfig {
    /// Resolves `$XDG_CONFIG_HOME/silkroad-linux-runtime/launcher.conf`.
    pub fn default_path(env: &BTreeMap<String, String>) -> Option<PathBuf> {
        if let Some(xdg) = env.get("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            let p = PathBuf::from(xdg);
            if p.is_absolute() {
                return Some(p.join(CONFIG_SUBDIR).join(LAUNCHER_CONFIG_FILE));
            }
        }
        let home = env.get("HOME").filter(|v| !v.is_empty())?;
        Some(
            PathBuf::from(home)
                .join(".config")
                .join(CONFIG_SUBDIR)
                .join(LAUNCHER_CONFIG_FILE),
        )
    }

    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.render())
    }

    pub fn add_saved_profile(&mut self, exe_or_dir: PathBuf) {
        if !self.saved_profiles.iter().any(|p| p == &exe_or_dir) {
            self.saved_profiles.push(exe_or_dir);
        }
    }

    pub fn render(&self) -> String {
        let mut lines = vec![
            "# sro-linux-runtime launcher configuration".to_string(),
            format!("language={}", self.language.as_str()),
            format!("resolution={}", self.resolution),
            format!("dxvk_enabled={}", if self.dxvk_enabled { "1" } else { "0" }),
            format!("runner={}", self.runner),
            format!("launch_mode={}", self.launch_mode.as_str()),
            format!("tr_keyboard_mode={}", self.tr_keyboard_mode.as_str()),
        ];
        if let Some(last) = &self.last_exe {
            lines.push(format!("last_exe={}", last.to_string_lossy()));
        }
        for profile in &self.saved_profiles {
            lines.push(format!("profile={}", profile.to_string_lossy()));
        }
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }

    pub fn parse(text: &str) -> Self {
        let mut cfg = Self::default();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((k, v)) = trimmed.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "language" => cfg.language = UiLanguage::parse(val),
                "last_exe" if !val.is_empty() => cfg.last_exe = Some(PathBuf::from(val)),
                "resolution" if !val.is_empty() => cfg.resolution = val.to_string(),
                "dxvk_enabled" => {
                    cfg.dxvk_enabled = !matches!(val.to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off");
                }
                "runner" if !val.is_empty() => cfg.runner = val.to_string(),
                "launch_mode" => cfg.launch_mode = LaunchMode::parse(val),
                "tr_keyboard_mode" => {
                    if let Some(mode) = TurkishKeyboardMode::parse(val) {
                        cfg.tr_keyboard_mode = mode;
                    }
                }
                "profile" if !val.is_empty() => cfg.add_saved_profile(PathBuf::from(val)),
                _ => {}
            }
        }
        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_launcher_config_and_profiles() {
        let mut cfg = LauncherConfig {
            language: UiLanguage::En,
            last_exe: Some(PathBuf::from("/games/Golden Online/GoldenClient.exe")),
            resolution: "1920x1080".to_string(),
            dxvk_enabled: true,
            runner: "wine-sro-custom".to_string(),
            launch_mode: LaunchMode::DirectClient,
            tr_keyboard_mode: TurkishKeyboardMode::UsKeymapSession,
            saved_profiles: Vec::new(),
        };
        cfg.add_saved_profile(PathBuf::from("/games/ExSRO/Silkroad.exe"));
        cfg.add_saved_profile(PathBuf::from("/games/ExSRO/Silkroad.exe"));

        let parsed = LauncherConfig::parse(&cfg.render());
        assert_eq!(parsed, cfg);
        assert_eq!(parsed.saved_profiles.len(), 1);
    }

    #[test]
    fn parses_keyboard_mode_aliases_and_cycles() {
        assert_eq!(TurkishKeyboardMode::parse("auto"), Some(TurkishKeyboardMode::Auto));
        assert_eq!(TurkishKeyboardMode::parse("en-us"), Some(TurkishKeyboardMode::EnUsAscii));
        assert_eq!(TurkishKeyboardMode::parse("us-keymap"), Some(TurkishKeyboardMode::UsKeymapSession));
        assert_eq!(TurkishKeyboardMode::parse("tr-locale"), Some(TurkishKeyboardMode::TrLocale));
        assert_eq!(TurkishKeyboardMode::parse("off"), Some(TurkishKeyboardMode::Off));
        assert_eq!(TurkishKeyboardMode::parse("invalid"), None);
        assert_eq!(TurkishKeyboardMode::Auto.next(), TurkishKeyboardMode::EnUsAscii);
    }
}
