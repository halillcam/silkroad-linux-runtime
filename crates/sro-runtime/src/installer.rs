use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use sro_core::LauncherConfig;
use tracing::info;

const MAX_SCAN_DEPTH: usize = 3;

/// Snapshots Silkroad game folders (`.pk2`-bearing dirs) inside `roots` before running an installer.
pub fn snapshot_game_dirs(roots: &[PathBuf]) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    for root in roots {
        scan_for_pk2_dirs(root, MAX_SCAN_DEPTH, &mut found);
    }
    found
}

/// Discovers newly created Silkroad game folders after a standalone setup `.exe` completes
/// and returns the preferred launch executable inside it (`Silkroad.exe` or `*Client.exe`).
pub fn find_new_installed_game_exe(
    before: &BTreeSet<PathBuf>,
    roots: &[PathBuf],
) -> Option<PathBuf> {
    let after = snapshot_game_dirs(roots);
    for dir in after.difference(before) {
        if let Some(exe) = pick_primary_exe_in_dir(dir) {
            return Some(exe);
        }
    }
    None
}

/// Standard candidate directories where Silkroad installers unpack files inside a prefix or home.
pub fn installer_watch_roots(server_prefix: &Path, home_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = vec![
        server_prefix.join("drive_c"),
        server_prefix.join("drive_c/Program Files"),
        server_prefix.join("drive_c/Program Files (x86)"),
    ];
    if let Some(home) = home_dir {
        roots.push(home.join("Games"));
    }
    roots
}

/// Saves a discovered game executable into `$XDG_CONFIG_HOME/silkroad-linux-runtime/launcher.conf`.
pub fn record_installed_profile(
    config_path: &Path,
    installed_exe: &Path,
) -> std::io::Result<()> {
    let mut cfg = LauncherConfig::load(config_path);
    cfg.add_saved_profile(installed_exe.to_path_buf());
    cfg.last_exe = Some(installed_exe.to_path_buf());
    cfg.save(config_path)?;
    info!(
        profile = %installed_exe.display(),
        config = %config_path.display(),
        "saved installed Silkroad game profile"
    );
    Ok(())
}

fn scan_for_pk2_dirs(dir: &Path, depth_remaining: usize, found: &mut BTreeSet<PathBuf>) {
    if depth_remaining == 0 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    let mut has_media_pk2 = false;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name != "windows" && name != "users" && name != "dosdevices" {
                subdirs.push(path);
            }
        } else if ft.is_file() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name == "media.pk2" {
                has_media_pk2 = true;
            }
        }
    }

    if has_media_pk2 {
        found.insert(dir.to_path_buf());
        return;
    }
    for sub in subdirs {
        scan_for_pk2_dirs(&sub, depth_remaining - 1, found);
    }
}

fn pick_primary_exe_in_dir(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut silkroad: Option<PathBuf> = None;
    let mut client: Option<PathBuf> = None;
    let mut fallback: Option<PathBuf> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !lower.ends_with(".exe") || lower.starts_with("unins") || lower.starts_with("replacer") {
            continue;
        }
        if lower == "silkroad.exe" {
            silkroad = Some(path);
        } else if lower == "sro_client.exe" || lower.ends_with("client.exe") {
            client = Some(path);
        } else if fallback.is_none() {
            fallback = Some(path);
        }
    }

    client.or(silkroad).or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn detects_newly_installed_silkroad_folder_and_saves_profile() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("sro_installer_test_{nanos}"));
        let prefix = root.join("prefix");
        fs::create_dir_all(prefix.join("drive_c")).unwrap();

        let roots = installer_watch_roots(&prefix, None);
        let before = snapshot_game_dirs(&roots);
        assert!(before.is_empty());

        let game_dir = prefix.join("drive_c/ExSRO");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("Media.pk2"), b"pk2").unwrap();
        fs::write(game_dir.join("Silkroad.exe"), b"exe").unwrap();
        fs::write(game_dir.join("sro_client.exe"), b"exe").unwrap();

        let found = find_new_installed_game_exe(&before, &roots).unwrap();
        assert_eq!(found, game_dir.join("sro_client.exe"));

        let cfg_path = root.join("launcher.conf");
        record_installed_profile(&cfg_path, &found).unwrap();
        let loaded = LauncherConfig::load(&cfg_path);
        assert_eq!(loaded.last_exe, Some(found.clone()));
        assert_eq!(loaded.saved_profiles, vec![found]);

        let _ = fs::remove_dir_all(&root);
    }
}
