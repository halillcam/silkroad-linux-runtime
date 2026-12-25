use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const APP_ID: &str = "silkroad-linux-runtime";
pub const DESKTOP_FILE_NAME: &str = "silkroad-linux-runtime.desktop";
pub const ICON_FILE_NAME: &str = "silkroad-linux-runtime.png";

/// Paths written by `install_desktop_integration`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopInstallReport {
    pub icon_path: PathBuf,
    pub app_desktop_path: PathBuf,
    pub user_desktop_path: Option<PathBuf>,
}

/// Renders a FreeDesktop `.desktop` entry for `Silkroad Linux Runtime`.
pub fn render_launcher_desktop_entry(launcher_bin: &Path, icon_name_or_path: &str) -> String {
    let exec_escaped = escape_desktop_exec_arg(&launcher_bin.to_string_lossy());
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=Silkroad Linux Runtime\n\
         GenericName=Silkroad Online Launcher\n\
         Comment=Native Rust Silkroad Online compatibility launcher for Linux (MaxiGuard & KGuardEDGE)\n\
         Exec={exec_escaped}\n\
         Icon={icon_name_or_path}\n\
         Terminal=false\n\
         Categories=Game;\n\
         Keywords=Silkroad;SRO;Silkroad Online;Wine;DXVK;MaxiGuard;KGuard;\n\
         StartupNotify=true\n\
         StartupWMClass=Silkroad Linux Runtime Launcher\n"
    )
}

fn escape_desktop_exec_arg(raw: &str) -> String {
    let needs_quotes = raw
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '$' | '`'));
    if !needs_quotes {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        if matches!(ch, '"' | '\\' | '$' | '`') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

/// Resolves the user's Desktop folder via `$XDG_DESKTOP_DIR`, `user-dirs.dirs`, or `~/Desktop`.
pub fn resolve_user_desktop_dir(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(explicit) = env.get("XDG_DESKTOP_DIR").filter(|v| !v.trim().is_empty()) {
        let p = PathBuf::from(explicit);
        if p.is_absolute() {
            return Some(p);
        }
    }

    let home = env.get("HOME").filter(|v| !v.is_empty()).map(PathBuf::from)?;
    let cfg_home = env
        .get("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let user_dirs = cfg_home.join("user-dirs.dirs");
    if let Ok(content) = fs::read_to_string(&user_dirs) {
        if let Some(parsed) = parse_xdg_desktop_dir(&content, &home) {
            return Some(parsed);
        }
    }

    let fallback = home.join("Desktop");
    fallback.is_dir().then_some(fallback)
}

pub fn parse_xdg_desktop_dir(content: &str, home: &Path) -> Option<PathBuf> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("XDG_DESKTOP_DIR=") {
            let unquoted = rest.trim().trim_matches('"');
            if let Some(rel) = unquoted.strip_prefix("$HOME/") {
                return Some(home.join(rel));
            }
            let path = PathBuf::from(unquoted);
            if path.is_absolute() {
                return Some(path);
            }
        }
    }
    None
}

/// Resolves the executable path written to `.desktop` entries, preferring `$APPIMAGE` when
/// running inside a mounted AppImage so shortcuts survive unmount.
pub fn resolve_desktop_exec_path(env: &BTreeMap<String, String>) -> std::io::Result<PathBuf> {
    if let Some(appimage) = env.get("APPIMAGE").filter(|v| !v.trim().is_empty()) {
        let p = PathBuf::from(appimage);
        if p.is_absolute() && p.is_file() {
            return Ok(p);
        }
    }
    std::env::current_exe()
}

/// Returns true if `path` looks like an ephemeral AppImage FUSE mountpoint without `$APPIMAGE`.
pub fn is_ephemeral_appimage_mount(path: &Path, env: &BTreeMap<String, String>) -> bool {
    let has_appimage = env
        .get("APPIMAGE")
        .is_some_and(|v| !v.trim().is_empty() && Path::new(v).is_absolute());
    !has_appimage && path.to_string_lossy().starts_with("/tmp/.mount_")
}

/// Returns true if `path` belongs to a distro package (pacman, apt, dnf). Those packages ship
/// their own menu entry, so a per-user copy would shadow it and outlive an uninstall.
pub fn is_packaged_install(path: &Path) -> bool {
    path.starts_with("/usr/bin")
}

/// Installs the PNG icon into hicolor theme, registers the application menu `.desktop` file,
/// and creates a clickable desktop shortcut in `$XDG_DESKTOP_DIR` if present.
pub fn install_desktop_integration(
    launcher_bin: &Path,
    icon_png_bytes: &[u8],
    env: &BTreeMap<String, String>,
) -> std::io::Result<DesktopInstallReport> {
    let data_home = env
        .get("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env.get("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "HOME not set"))?;

    let icon_dir = data_home.join("icons/hicolor/256x256/apps");
    let apps_dir = data_home.join("applications");
    fs::create_dir_all(&icon_dir)?;
    fs::create_dir_all(&apps_dir)?;

    let icon_path = icon_dir.join(ICON_FILE_NAME);
    fs::write(&icon_path, icon_png_bytes)?;

    let app_desktop_path = apps_dir.join(DESKTOP_FILE_NAME);
    let entry = render_launcher_desktop_entry(launcher_bin, APP_ID);
    fs::write(&app_desktop_path, &entry)?;
    set_executable_bit(&app_desktop_path);

    let mut user_desktop_path = None;
    if let Some(desktop_dir) = resolve_user_desktop_dir(env) {
        if desktop_dir.is_dir() {
            let shortcut = desktop_dir.join(DESKTOP_FILE_NAME);
            // Use absolute icon path on Desktop shortcut so all file managers render it immediately.
            let desktop_entry =
                render_launcher_desktop_entry(launcher_bin, &icon_path.to_string_lossy());
            fs::write(&shortcut, desktop_entry)?;
            set_executable_bit(&shortcut);
            user_desktop_path = Some(shortcut);
        }
    }

    // Best-effort cache refresh; silently ignored if utilities are absent.
    let _ = Command::new("update-desktop-database").arg(&apps_dir).status();
    let _ = Command::new("gtk-update-icon-cache")
        .args(["-f", "-t"])
        .arg(data_home.join("icons/hicolor"))
        .status();

    Ok(DesktopInstallReport {
        icon_path,
        app_desktop_path,
        user_desktop_path,
    })
}

/// Removes installed `.desktop` entries and hicolor icon.
pub fn uninstall_desktop_integration(env: &BTreeMap<String, String>) -> std::io::Result<()> {
    let data_home = env
        .get("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env.get("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "HOME not set"))?;

    let _ = fs::remove_file(data_home.join("icons/hicolor/256x256/apps").join(ICON_FILE_NAME));
    let _ = fs::remove_file(data_home.join("applications").join(DESKTOP_FILE_NAME));
    if let Some(desktop_dir) = resolve_user_desktop_dir(env) {
        let _ = fs::remove_file(desktop_dir.join(DESKTOP_FILE_NAME));
    }
    Ok(())
}

#[cfg(unix)]
fn set_executable_bit(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o111);
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn set_executable_bit(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn renders_desktop_entry_and_installs_icon_and_shortcut() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("sro_desktop_test_{nanos}"));
        let xdg_data = root.join("data");
        let desktop = root.join("Masaustu");
        fs::create_dir_all(&desktop).unwrap();

        let mut env = BTreeMap::new();
        env.insert("HOME".into(), root.to_string_lossy().into_owned());
        env.insert("XDG_DATA_HOME".into(), xdg_data.to_string_lossy().into_owned());
        env.insert("XDG_DESKTOP_DIR".into(), desktop.to_string_lossy().into_owned());

        let bin = Path::new("/opt/sro runtime/sro-launcher");
        let report = install_desktop_integration(bin, b"PNGDATA", &env).unwrap();
        assert!(report.icon_path.is_file());
        assert!(report.app_desktop_path.is_file());
        let shortcut = report.user_desktop_path.unwrap();
        assert!(shortcut.is_file());

        let text = fs::read_to_string(&report.app_desktop_path).unwrap();
        assert!(text.contains("Name=Silkroad Linux Runtime"));
        assert!(text.contains("Exec=\"/opt/sro runtime/sro-launcher\""));
        assert!(text.contains("Icon=silkroad-linux-runtime"));

        uninstall_desktop_integration(&env).unwrap();
        assert!(!report.icon_path.exists());
        assert!(!report.app_desktop_path.exists());
        assert!(!shortcut.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_xdg_user_dirs_desktop_entry() {
        let parsed = parse_xdg_desktop_dir(
            "# comment\nXDG_DESKTOP_DIR=\"$HOME/Masaüstü\"\n",
            Path::new("/home/tester"),
        );
        assert_eq!(parsed, Some(PathBuf::from("/home/tester/Masaüstü")));
    }

    #[test]
    fn prefers_appimage_env_for_desktop_exec_path() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let fake_appimage = std::env::temp_dir().join(format!("sro_test_{nanos}.AppImage"));
        fs::write(&fake_appimage, b"stub").unwrap();

        let mut env = BTreeMap::new();
        env.insert(
            "APPIMAGE".into(),
            fake_appimage.to_string_lossy().into_owned(),
        );
        assert_eq!(resolve_desktop_exec_path(&env).unwrap(), fake_appimage);

        let mount = Path::new("/tmp/.mount_Silkro123/usr/bin/sro-launcher");
        assert!(!is_ephemeral_appimage_mount(mount, &env));
        assert!(is_ephemeral_appimage_mount(mount, &BTreeMap::new()));

        let _ = fs::remove_file(&fake_appimage);
    }

    #[test]
    fn only_distro_package_paths_count_as_packaged() {
        assert!(is_packaged_install(Path::new("/usr/bin/sro-launcher")));
        assert!(!is_packaged_install(Path::new("/usr/local/bin/sro-launcher")));
        assert!(!is_packaged_install(Path::new("/home/u/.local/bin/sro-launcher")));
    }
}
