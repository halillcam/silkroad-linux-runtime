use std::collections::BTreeMap;
use std::process::Command;

use sro_core::TurkishKeyboardMode;
use tracing::{debug, info};

/// Snapshot of the host XKB layout and variant captured from `setxkbmap -query`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XkbLayoutSnapshot {
    pub layout: String,
    pub variant: Option<String>,
}

/// Queries `setxkbmap -query` and returns configured XKB layout codes (e.g. `["tr", "us"]`).
pub fn query_host_xkb_layouts() -> Vec<String> {
    let Ok(output) = Command::new("setxkbmap").arg("-query").output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_setxkbmap_layouts(&String::from_utf8_lossy(&output.stdout))
}

/// Queries `setxkbmap -query` and captures exact `layout` and `variant` for clean restoration.
pub fn query_host_xkb_snapshot() -> Option<XkbLayoutSnapshot> {
    let output = Command::new("setxkbmap").arg("-query").output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_setxkbmap_snapshot(&String::from_utf8_lossy(&output.stdout))
}

/// Pure parser extracting the comma-separated `layout:` list from `setxkbmap -query`.
pub fn parse_setxkbmap_layouts(output: &str) -> Vec<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("layout:") {
            return rest
                .split(',')
                .map(|part| part.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }
    Vec::new()
}

/// Pure parser extracting exact `layout:` and `variant:` values from `setxkbmap -query`.
pub fn parse_setxkbmap_snapshot(output: &str) -> Option<XkbLayoutSnapshot> {
    let mut layout = None;
    let mut variant = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("layout:") {
            let val = rest.trim();
            if !val.is_empty() {
                layout = Some(val.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("variant:") {
            let val = rest.trim();
            if !val.is_empty() {
                variant = Some(val.to_string());
            }
        }
    }
    layout.map(|layout| XkbLayoutSnapshot { layout, variant })
}

/// Builds `setxkbmap` arguments to restore a captured `XkbLayoutSnapshot`.
pub fn build_restore_xkb_args(snapshot: &XkbLayoutSnapshot) -> Vec<String> {
    let mut args = vec!["-layout".to_string(), snapshot.layout.clone()];
    if let Some(variant) = &snapshot.variant {
        args.push("-variant".to_string());
        args.push(variant.clone());
    }
    args
}

/// Returns `true` if the host's primary XKB layout is Turkish (`tr`).
pub fn is_turkish_primary_layout(layouts: &[String]) -> bool {
    layouts.first().is_some_and(|l| l == "tr" || l.starts_with("tr("))
}

/// Checks whether the host OS has `en_US.UTF-8` locale installed (via `locale -a`).
pub fn host_has_en_us_utf8_locale() -> bool {
    Command::new("locale")
        .arg("-a")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| has_locale_entry(&String::from_utf8_lossy(&o.stdout), "en_us.utf8"))
}

pub fn has_locale_entry(locale_a_output: &str, target_norm: &str) -> bool {
    locale_a_output.lines().any(|line| {
        let norm = line.trim().to_ascii_lowercase().replace('-', "");
        norm == target_norm
    })
}

/// Applies locale env vars for Turkish Q `ı`/`I` -> Inventory compatibility.
///
/// Empirically verified under Wine:
/// - `LC_ALL=tr_TR.UTF-8` sets `ACP=1254` and makes `ToAscii('I', 0x17)` return `0xfd` (`ı`),
///   preventing Inventory from opening when pressing `ı`.
/// - `LC_ALL=en_US.UTF-8` sets `ACP=1252` and makes `ToAscii('I', 0x17)` return `0x69` (`i`),
///   while switching XKB Group 0 to `us` makes `ToUnicode('I', 0x17)` also return `'i'`.
pub fn apply_locale_and_keyboard_env(
    env: &mut BTreeMap<String, String>,
    host_env: &BTreeMap<String, String>,
    mode: TurkishKeyboardMode,
    tr_locale_available: bool,
    en_us_locale_available: bool,
    turkish_xkb_primary: bool,
) {
    if let Some(explicit) = host_env.get("SRO_LOCALE").filter(|v| !v.trim().is_empty()) {
        env.insert("LC_ALL".to_string(), explicit.clone());
        env.insert("LANG".to_string(), explicit.clone());
        return;
    }

    match mode {
        TurkishKeyboardMode::Auto => {
            if turkish_xkb_primary && en_us_locale_available {
                env.insert("LC_ALL".to_string(), "en_US.UTF-8".to_string());
                env.insert("LANG".to_string(), "en_US.UTF-8".to_string());
            } else if !turkish_xkb_primary && tr_locale_available {
                env.insert("LC_ALL".to_string(), "tr_TR.UTF-8".to_string());
                env.insert("LANG".to_string(), "tr_TR.UTF-8".to_string());
            }
        }
        TurkishKeyboardMode::EnUsAscii => {
            if en_us_locale_available {
                env.insert("LC_ALL".to_string(), "en_US.UTF-8".to_string());
                env.insert("LANG".to_string(), "en_US.UTF-8".to_string());
            }
        }
        TurkishKeyboardMode::UsKeymapSession | TurkishKeyboardMode::TrLocale => {
            if tr_locale_available {
                env.insert("LC_ALL".to_string(), "tr_TR.UTF-8".to_string());
                env.insert("LANG".to_string(), "tr_TR.UTF-8".to_string());
            }
        }
        TurkishKeyboardMode::Off => {}
    }
}

/// RAII guard that switches XKB Group 0 to `us` via `setxkbmap us` during game execution
/// (so Wine's `winex11.drv` maps lowercase `ı` key -> ASCII `'i'` natively without CapsLock)
/// and restores the user's exact previous layout + variant on drop.
/// Consumes 0% CPU while the runtime blocks inside `waitpid(2)`.
pub struct XkbGroupGuard {
    previous: XkbLayoutSnapshot,
}

impl XkbGroupGuard {
    /// Switches XKB Group 0 to `us` ONLY when the user explicitly opts into `UsKeymapSession`
    /// and primary layout is `tr`. Never modifies the host keyboard layout in `Auto` mode.
    pub fn maybe_switch_to_us(mode: TurkishKeyboardMode, layouts: &[String]) -> Option<Self> {
        if mode != TurkishKeyboardMode::UsKeymapSession {
            return None;
        }
        if !is_turkish_primary_layout(layouts) {
            return None;
        }

        let previous = query_host_xkb_snapshot()?;
        let status = Command::new("setxkbmap").arg("us").status().ok()?;
        if !status.success() {
            debug!("setxkbmap us failed; skipping session keyboard layout switch");
            return None;
        }
        info!(
            previous_layout = %previous.layout,
            previous_variant = ?previous.variant,
            "switched XKB Group 0 to US for game session (auto-restores on exit)"
        );
        Some(Self { previous })
    }
}

impl Drop for XkbGroupGuard {
    fn drop(&mut self) {
        let args = build_restore_xkb_args(&self.previous);
        let _ = Command::new("setxkbmap").args(&args).status();
        info!(
            restored_layout = %self.previous.layout,
            restored_variant = ?self.previous.variant,
            "restored host XKB layout"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_setxkbmap_layouts_and_detects_turkish_primary() {
        let out = "rules:      evdev\nmodel:      pc105\nlayout:     tr,us\nvariant:    ,\n";
        let layouts = parse_setxkbmap_layouts(out);
        assert_eq!(layouts, vec!["tr", "us"]);
        assert!(is_turkish_primary_layout(&layouts));
        assert!(!is_turkish_primary_layout(&["us".to_string(), "tr".to_string()]));

        let snap = parse_setxkbmap_snapshot(out).unwrap();
        assert_eq!(snap.layout, "tr,us");
        assert_eq!(snap.variant.as_deref(), Some(","));
        assert_eq!(
            build_restore_xkb_args(&snap),
            vec!["-layout", "tr,us", "-variant", ","]
        );
    }

    #[test]
    fn applies_locale_per_turkish_keyboard_mode() {
        let host = BTreeMap::new();

        let mut auto_tr = BTreeMap::new();
        apply_locale_and_keyboard_env(&mut auto_tr, &host, TurkishKeyboardMode::Auto, true, true, true);
        assert_eq!(auto_tr.get("LC_ALL").map(String::as_str), Some("en_US.UTF-8"));

        let mut us_sess = BTreeMap::new();
        apply_locale_and_keyboard_env(&mut us_sess, &host, TurkishKeyboardMode::UsKeymapSession, true, true, true);
        assert_eq!(us_sess.get("LC_ALL").map(String::as_str), Some("tr_TR.UTF-8"));

        let mut tr_loc = BTreeMap::new();
        apply_locale_and_keyboard_env(&mut tr_loc, &host, TurkishKeyboardMode::TrLocale, true, true, true);
        assert_eq!(tr_loc.get("LC_ALL").map(String::as_str), Some("tr_TR.UTF-8"));

        let mut off = BTreeMap::new();
        apply_locale_and_keyboard_env(&mut off, &host, TurkishKeyboardMode::Off, true, true, true);
        assert!(!off.contains_key("LC_ALL"));

        let mut explicit = BTreeMap::new();
        explicit.insert("SRO_LOCALE".to_string(), "C.UTF-8".to_string());
        let mut out = BTreeMap::new();
        apply_locale_and_keyboard_env(&mut out, &explicit, TurkishKeyboardMode::Auto, true, true, true);
        assert_eq!(out.get("LC_ALL").map(String::as_str), Some("C.UTF-8"));
    }
}
