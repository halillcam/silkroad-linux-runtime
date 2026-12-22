use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use tracing::debug;

use crate::pe::read_pe_version_info;

const PK2_PRIMARY_NAMES: &[&str] = &["media.pk2", "data.pk2"];
const PK2_COMPANION_NAMES: &[&str] = &["map.pk2", "music.pk2", "particles.pk2"];
const SRO_CLIENT_EXE: &str = "sro_client.exe";
const SILKROAD_LAUNCHER_EXE: &str = "silkroad.exe";

const BOT_STRONG_TOKENS: &[&str] = &[
    "phbot",
    "edxsilkroadloader",
    "edxloader",
    "silkroadbot",
    "sro_bot",
    "vsro_bot",
    "rsbot",
    "kdbot",
    "agbot",
    "projecthax",
    "bot-cave",
];

const BOT_BOUNDARY_PREFIXES: &[&str] = &["mbot", "sbot"];
const BOT_ALLOWED_SUFFIXES: &[&str] = &[
    "loader", "crack", "manager", "testing", "client", "helper", "bot", "ac", "p", "r", "x", "v",
];

/// Classification of a Windows executable passed to `sro-router`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    SilkroadClient,
    SilkroadBot,
    OtherWindowsApp,
}

impl TargetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SilkroadClient => "silkroad-client",
            Self::SilkroadBot => "silkroad-bot",
            Self::OtherWindowsApp => "other-windows-app",
        }
    }
}

/// Reason explaining why a target received its classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectionReason {
    BotFileName(String),
    BotPeMetadata {
        field: &'static str,
        value: String,
    },
    Pk2Directory {
        directory: PathBuf,
        matched: Vec<String>,
    },
    SroClientSibling {
        directory: PathBuf,
        matched: String,
    },
    NotWindowsExecutable,
    NoMatchingSignature,
}

/// Output of the Silkroad / bot signature scanner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionResult {
    pub kind: TargetKind,
    pub target: PathBuf,
    pub reason: DetectionReason,
}

/// Inspects an executable path using bot filename/PE signatures and sibling `.pk2` files.
///
/// Bot signatures are evaluated before directory `.pk2` signatures so a bot placed inside
/// a Silkroad client directory is still classified as `TargetKind::SilkroadBot`.
/// Unreadable paths or missing files safely fall back to `TargetKind::OtherWindowsApp`.
pub fn detect_target(path: &Path) -> DetectionResult {
    let is_exe = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));

    if !is_exe {
        return DetectionResult {
            kind: TargetKind::OtherWindowsApp,
            target: path.to_path_buf(),
            reason: DetectionReason::NotWindowsExecutable,
        };
    }

    if let Some(stem) = path.file_stem() {
        let stem_lower = stem.to_string_lossy().to_ascii_lowercase();
        if matches_bot_signature(&stem_lower) {
            return DetectionResult {
                kind: TargetKind::SilkroadBot,
                target: path.to_path_buf(),
                reason: DetectionReason::BotFileName(
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or(stem_lower),
                ),
            };
        }
    }

    if let Some(version_info) = read_pe_version_info(path) {
        for (field, value) in version_info.populated_fields() {
            let lower = value.to_ascii_lowercase();
            if matches_bot_signature(&lower) {
                return DetectionResult {
                    kind: TargetKind::SilkroadBot,
                    target: path.to_path_buf(),
                    reason: DetectionReason::BotPeMetadata {
                        field,
                        value: value.to_string(),
                    },
                };
            }
        }
    }

    if let Some(dir_result) = detect_silkroad_directory(path) {
        return dir_result;
    }

    DetectionResult {
        kind: TargetKind::OtherWindowsApp,
        target: path.to_path_buf(),
        reason: DetectionReason::NoMatchingSignature,
    }
}

fn detect_silkroad_directory(exe_path: &Path) -> Option<DetectionResult> {
    let raw_parent = exe_path.parent()?;
    let parent_dir = if raw_parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        raw_parent
    };

    let entries = match fs::read_dir(parent_dir) {
        Ok(entries) => entries,
        Err(err) => {
            debug!(dir = %parent_dir.display(), error = %err, "cannot read executable directory");
            return None;
        }
    };

    let mut matched_pk2 = BTreeSet::new();
    let mut has_media_pk2 = false;
    let mut has_data_pk2 = false;
    let mut has_companion_pk2 = false;
    let mut sro_client_name: Option<String> = None;
    let mut has_silkroad_launcher = false;

    for entry in entries.flatten() {
        let is_file = match entry.file_type() {
            Ok(ft) if ft.is_file() => true,
            Ok(ft) if ft.is_symlink() => entry.path().is_file(),
            _ => false,
        };
        if !is_file {
            continue;
        }

        let original_name = entry.file_name().to_string_lossy().into_owned();
        let lower = original_name.to_ascii_lowercase();

        if lower == SRO_CLIENT_EXE {
            sro_client_name = Some(original_name);
        } else if lower == SILKROAD_LAUNCHER_EXE {
            has_silkroad_launcher = true;
        } else if lower == PK2_PRIMARY_NAMES[0] {
            has_media_pk2 = true;
            matched_pk2.insert(original_name);
        } else if lower == PK2_PRIMARY_NAMES[1] {
            has_data_pk2 = true;
            matched_pk2.insert(original_name);
        } else if PK2_COMPANION_NAMES.contains(&lower.as_str()) {
            has_companion_pk2 = true;
            matched_pk2.insert(original_name);
        }
    }

    let is_pk2_match = (has_media_pk2 && has_data_pk2)
        || (has_media_pk2 && (has_companion_pk2 || has_silkroad_launcher || sro_client_name.is_some()))
        || (has_data_pk2 && (has_companion_pk2 || has_silkroad_launcher || sro_client_name.is_some()));

    if is_pk2_match {
        return Some(DetectionResult {
            kind: TargetKind::SilkroadClient,
            target: exe_path.to_path_buf(),
            reason: DetectionReason::Pk2Directory {
                directory: parent_dir.to_path_buf(),
                matched: matched_pk2.into_iter().collect(),
            },
        });
    }

    if let Some(matched) = sro_client_name {
        return Some(DetectionResult {
            kind: TargetKind::SilkroadClient,
            target: exe_path.to_path_buf(),
            reason: DetectionReason::SroClientSibling {
                directory: parent_dir.to_path_buf(),
                matched,
            },
        });
    }

    // Single Media.pk2 alone is still Silkroad-specific enough to identify the folder.
    if has_media_pk2 {
        return Some(DetectionResult {
            kind: TargetKind::SilkroadClient,
            target: exe_path.to_path_buf(),
            reason: DetectionReason::Pk2Directory {
                directory: parent_dir.to_path_buf(),
                matched: matched_pk2.into_iter().collect(),
            },
        });
    }

    None
}

fn matches_bot_signature(text_lower: &str) -> bool {
    if BOT_STRONG_TOKENS
        .iter()
        .any(|token| text_lower.contains(token))
    {
        return true;
    }

    BOT_BOUNDARY_PREFIXES
        .iter()
        .any(|prefix| contains_bot_token(text_lower, prefix))
}

fn contains_bot_token(haystack: &str, token: &str) -> bool {
    let mut offset = 0;
    while let Some(rel) = haystack[offset..].find(token) {
        let start = offset + rel;
        let end = start + token.len();

        let prev_is_alpha = haystack[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphabetic());

        if !prev_is_alpha {
            let after = &haystack[end..];
            if after.is_empty()
                || after
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_ascii_alphabetic())
                || BOT_ALLOWED_SUFFIXES
                    .iter()
                    .any(|suffix| after.starts_with(suffix))
            {
                return true;
            }
        }

        offset = start + token.len();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn create_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sro_detector_test_{nanos}_{label}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_silkroad_client_with_spaces_and_mixed_case_pk2() {
        let root = create_temp_dir("Golden Online");
        let exe = root.join("Silkroad.exe");
        fs::write(&exe, b"stub").unwrap();
        fs::write(root.join("media.PK2"), b"").unwrap();
        fs::write(root.join("DATA.pk2"), b"").unwrap();

        let result = detect_target(&exe);
        assert_eq!(result.kind, TargetKind::SilkroadClient);
        match result.reason {
            DetectionReason::Pk2Directory { matched, .. } => {
                assert!(matched.iter().any(|n| n.eq_ignore_ascii_case("media.pk2")));
                assert!(matched.iter().any(|n| n.eq_ignore_ascii_case("data.pk2")));
            }
            other => panic!("unexpected reason: {other:?}"),
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_silkroad_client_by_sro_client_sibling() {
        let root = create_temp_dir("sro_sibling");
        let launcher = root.join("CustomLauncher.exe");
        fs::write(&launcher, b"").unwrap();
        fs::write(root.join("SRO_Client.exe"), b"").unwrap();

        let result = detect_target(&launcher);
        assert_eq!(result.kind, TargetKind::SilkroadClient);
        assert!(matches!(
            result.reason,
            DetectionReason::SroClientSibling { .. }
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ignores_pk2_directories_and_non_exe_files() {
        let root = create_temp_dir("non_file_pk2");
        fs::create_dir_all(root.join("Media.pk2")).unwrap();
        fs::create_dir_all(root.join("Data.pk2")).unwrap();
        let exe = root.join("app.exe");
        fs::write(&exe, b"").unwrap();
        let txt = root.join("notes.txt");
        fs::write(&txt, b"").unwrap();

        assert_eq!(detect_target(&exe).kind, TargetKind::OtherWindowsApp);
        assert_eq!(detect_target(&txt).kind, TargetKind::OtherWindowsApp);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_known_bots_by_filename_even_inside_silkroad_dir() {
        let root = create_temp_dir("bot_in_sro");
        fs::write(root.join("Media.pk2"), b"").unwrap();
        fs::write(root.join("Data.pk2"), b"").unwrap();

        for name in [
            "mBotLoader.exe",
            "phBot Testing.exe",
            "sBotP_1.0.35.exe",
            "edxSilkroadLoader6.exe",
        ] {
            let bot = root.join(name);
            fs::write(&bot, b"").unwrap();
            let result = detect_target(&bot);
            assert_eq!(
                result.kind,
                TargetKind::SilkroadBot,
                "failed to detect bot {name}"
            );
            assert!(matches!(result.reason, DetectionReason::BotFileName(_)));
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_renamed_bot_via_pe_metadata() {
        let root = create_temp_dir("renamed_bot");
        let disguised = root.join("helper_tool.exe");
        let pe = crate::pe::tests::build_minimal_pe_with_version(
            &[("ProductName", "phBot"), ("CompanyName", "ProjectHax")],
            false,
        );
        fs::write(&disguised, pe).unwrap();

        let result = detect_target(&disguised);
        assert_eq!(result.kind, TargetKind::SilkroadBot);
        assert!(matches!(
            result.reason,
            DetectionReason::BotPeMetadata {
                field: "ProductName",
                ..
            }
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ordinary_windows_app_returns_other_windows_app() {
        let root = create_temp_dir("ordinary");
        for name in ["notepad.exe", "randombot.exe", "my_chatbot.exe", "setup.exe"] {
            let app = root.join(name);
            fs::write(&app, b"ordinary").unwrap();
            let result = detect_target(&app);
            assert_eq!(
                result.kind,
                TargetKind::OtherWindowsApp,
                "false positive on {name}: {result:?}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn handles_missing_path_and_single_data_pk2_conservatively() {
        let missing = Path::new("/nonexistent/path with spaces/notepad.exe");
        assert_eq!(detect_target(missing).kind, TargetKind::OtherWindowsApp);

        let root = create_temp_dir("only_data_pk2");
        fs::write(root.join("Data.pk2"), b"").unwrap();
        let app = root.join("SomeApp.exe");
        fs::write(&app, b"").unwrap();
        assert_eq!(detect_target(&app).kind, TargetKind::OtherWindowsApp);

        let _ = fs::remove_dir_all(&root);
    }
}
