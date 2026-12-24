use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tracing::{info, warn};

use crate::RouterError;

pub const DESKTOP_FILE_NAME: &str = "sro-router.desktop";
pub const WINDOWS_EXE_MIME_TYPES: &[&str] = &[
    "application/x-ms-dos-executable",
    "application/vnd.microsoft.portable-executable",
    "application/x-dosexec",
    "application/x-msdownload",
];

/// Resolved XDG desktop integration paths for the current user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdgPaths {
    pub data_home: PathBuf,
    pub config_home: PathBuf,
}

impl XdgPaths {
    pub fn from_env() -> Result<Self, RouterError> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| RouterError::Desktop("HOME environment variable is not set".into()))?;

        let data_home = xdg_dir_from_env("XDG_DATA_HOME", home.join(".local/share"));
        let config_home = xdg_dir_from_env("XDG_CONFIG_HOME", home.join(".config"));

        Ok(Self {
            data_home,
            config_home,
        })
    }

    pub fn applications_dir(&self) -> PathBuf {
        self.data_home.join("applications")
    }

    pub fn desktop_file_path(&self) -> PathBuf {
        self.applications_dir().join(DESKTOP_FILE_NAME)
    }

    pub fn config_mimeapps_path(&self) -> PathBuf {
        self.config_home.join("mimeapps.list")
    }

    pub fn local_mimeapps_path(&self) -> PathBuf {
        self.applications_dir().join("mimeapps.list")
    }
}

fn xdg_dir_from_env(var: &str, fallback: PathBuf) -> PathBuf {
    match std::env::var_os(var) {
        Some(raw) if !raw.is_empty() => {
            let path = PathBuf::from(raw);
            if path.is_absolute() {
                path
            } else {
                fallback
            }
        }
        _ => fallback,
    }
}

/// Escapes an executable path for a FreeDesktop `Exec=` quoted token.
pub fn escape_desktop_exec_arg(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut escaped = String::with_capacity(raw.len() + 2);
    escaped.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' | '"' | '$' | '`' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            '%' => escaped.push_str("%%"),
            _ => escaped.push(ch),
        }
    }
    escaped.push('"');
    escaped
}

/// Renders the XDG `.desktop` entry content pointing to `router_bin`.
pub fn render_desktop_entry(router_bin: &Path) -> String {
    let exec_bin = escape_desktop_exec_arg(router_bin);
    let mime_list = WINDOWS_EXE_MIME_TYPES.join(";");
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Silkroad Linux Runtime Router\n\
         Comment=Routes Silkroad Online clients and bots to sro-runtime; forwards other .exe files to Wine\n\
         Exec={exec_bin} %f\n\
         Terminal=false\n\
         NoDisplay=true\n\
         StartupNotify=false\n\
         Categories=Game;Utility;\n\
         MimeType={mime_list};\n"
    )
}

/// Resolves the executable path registered in `sro-router.desktop`, preferring `$APPIMAGE`
/// when invoked from a mounted AppImage so MIME associations persist after unmount.
pub fn resolve_router_exec_path() -> std::io::Result<PathBuf> {
    if let Some(path) = appimage_exec_override(std::env::var_os("APPIMAGE").as_deref()) {
        return Ok(path);
    }
    std::env::current_exe()
}

pub fn appimage_exec_override(raw: Option<&OsStr>) -> Option<PathBuf> {
    let raw = raw?;
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    (path.is_absolute() && path.is_file()).then_some(path)
}

/// Installs `sro-router.desktop` into the XDG user applications directory and registers MIME defaults.
pub fn install_desktop(router_bin: &Path, xdg: &XdgPaths) -> Result<String, RouterError> {
    let desktop_path = write_desktop_file(router_bin, xdg)?;
    let mut warnings = Vec::new();

    if let Err(err) = run_update_desktop_database(&xdg.applications_dir()) {
        warnings.push(err);
    }

    let mut registered = Vec::new();
    for mime in WINDOWS_EXE_MIME_TYPES {
        match run_xdg_mime_default(DESKTOP_FILE_NAME, mime) {
            Ok(()) => registered.push(*mime),
            Err(err) => warnings.push(err),
        }
    }

    info!(
        desktop_file = %desktop_path.display(),
        registered_mimes = ?registered,
        "installed XDG desktop entry"
    );

    if warnings.is_empty() {
        Ok(format!(
            "installed {} and registered MIME defaults: {}",
            desktop_path.display(),
            registered.join(", ")
        ))
    } else {
        Ok(format!(
            "installed {} (registered: {}; warnings: {})",
            desktop_path.display(),
            registered.join(", "),
            warnings.join("; ")
        ))
    }
}

/// Writes the `.desktop` file without invoking external desktop tools.
pub fn write_desktop_file(router_bin: &Path, xdg: &XdgPaths) -> Result<PathBuf, RouterError> {
    let apps_dir = xdg.applications_dir();
    fs::create_dir_all(&apps_dir)?;
    let desktop_path = xdg.desktop_file_path();
    let content = render_desktop_entry(router_bin);
    fs::write(&desktop_path, content)?;
    Ok(desktop_path)
}

/// Removes `sro-router.desktop` and cleans its associations from user `mimeapps.list` files.
pub fn uninstall_desktop(xdg: &XdgPaths) -> Result<String, RouterError> {
    let (removed_file, cleaned_mimeapps) = remove_desktop_files(xdg)?;

    let mut warnings = Vec::new();
    if let Err(err) = run_update_desktop_database(&xdg.applications_dir()) {
        warnings.push(err);
    }

    info!(
        removed_file,
        cleaned_mimeapps,
        "uninstalled XDG desktop entry"
    );

    let mut status = if removed_file {
        format!("removed {}", xdg.desktop_file_path().display())
    } else {
        format!(
            "desktop file not present: {}",
            xdg.desktop_file_path().display()
        )
    };
    if cleaned_mimeapps > 0 {
        status.push_str(&format!(
            "; cleaned {cleaned_mimeapps} mimeapps.list file(s)"
        ));
    }
    if !warnings.is_empty() {
        status.push_str(&format!(" (warnings: {})", warnings.join("; ")));
    }
    Ok(status)
}

/// Removes the `.desktop` file and strips `sro-router.desktop` from `mimeapps.list` files.
pub fn remove_desktop_files(xdg: &XdgPaths) -> Result<(bool, usize), RouterError> {
    let desktop_path = xdg.desktop_file_path();
    let removed_file = if desktop_path.exists() {
        fs::remove_file(&desktop_path)?;
        true
    } else {
        false
    };

    let mut cleaned = 0usize;
    for mimeapps_path in [xdg.config_mimeapps_path(), xdg.local_mimeapps_path()] {
        if !mimeapps_path.is_file() {
            continue;
        }
        let original = fs::read_to_string(&mimeapps_path)?;
        let updated = strip_desktop_from_mimeapps(&original, DESKTOP_FILE_NAME);
        if updated != original {
            fs::write(&mimeapps_path, updated)?;
            cleaned += 1;
        }
    }

    Ok((removed_file, cleaned))
}

/// Removes references to `desktop_id` from `Default Applications` and `Added Associations`.
pub fn strip_desktop_from_mimeapps(content: &str, desktop_id: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut active_section = String::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            active_section = trimmed.to_string();
            out.push_str(line);
            out.push('\n');
            continue;
        }

        let in_target_section = active_section == "[Default Applications]"
            || active_section == "[Added Associations]";

        if in_target_section {
            if let Some((key, raw_values)) = line.split_once('=') {
                let remaining: Vec<&str> = raw_values
                    .split(';')
                    .map(str::trim)
                    .filter(|entry| !entry.is_empty() && *entry != desktop_id)
                    .collect();

                if remaining.len()
                    != raw_values
                        .split(';')
                        .map(str::trim)
                        .filter(|entry| !entry.is_empty())
                        .count()
                {
                    if !remaining.is_empty() {
                        out.push_str(key);
                        out.push('=');
                        out.push_str(&remaining.join(";"));
                        out.push(';');
                        out.push('\n');
                    }
                    continue;
                }
            }
        }

        out.push_str(line);
        out.push('\n');
    }

    if !content.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }

    out
}

fn run_xdg_mime_default(desktop_id: &str, mime_type: &str) -> Result<(), String> {
    let status = Command::new("xdg-mime")
        .args(["default", desktop_id, mime_type])
        .status()
        .map_err(|err| format!("failed to run xdg-mime for {mime_type}: {err}"))?;

    if status.success() {
        Ok(())
    } else {
        warn!(mime = mime_type, status = ?status.code(), "xdg-mime returned non-zero exit status");
        Err(format!("xdg-mime failed for {mime_type} ({status})"))
    }
}

fn run_update_desktop_database(apps_dir: &Path) -> Result<(), String> {
    let status = Command::new("update-desktop-database")
        .arg(apps_dir)
        .status()
        .map_err(|err| format!("failed to run update-desktop-database: {err}"))?;

    if status.success() {
        Ok(())
    } else {
        warn!(dir = %apps_dir.display(), status = ?status.code(), "update-desktop-database returned non-zero exit status");
        Err(format!("update-desktop-database failed ({status})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn create_temp_xdg(label: &str) -> (PathBuf, XdgPaths) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("sro_desktop_test_{nanos}_{label}"));
        let xdg = XdgPaths {
            data_home: root.join("share"),
            config_home: root.join("config"),
        };
        (root, xdg)
    }

    #[test]
    fn escapes_spaces_and_special_chars_in_desktop_exec() {
        let path = Path::new("/home/user/My Games/100% $SRO/sro-router");
        assert_eq!(
            escape_desktop_exec_arg(path),
            "\"/home/user/My Games/100%% \\$SRO/sro-router\""
        );
    }

    #[test]
    fn renders_universal_xdg_desktop_entry() {
        let entry = render_desktop_entry(Path::new("/opt/sro runtime/sro-router"));
        assert!(entry.contains("[Desktop Entry]"));
        assert!(entry.contains("Exec=\"/opt/sro runtime/sro-router\" %f"));
        assert!(entry.contains("application/x-ms-dos-executable"));
        assert!(entry.contains("application/vnd.microsoft.portable-executable"));
        assert!(entry.contains("NoDisplay=true"));
    }

    #[test]
    fn writes_and_uninstalls_desktop_and_cleans_mimeapps() {
        let (root, xdg) = create_temp_xdg("install_uninstall");
        let desktop_path = write_desktop_file(Path::new("/usr/local/bin/sro-router"), &xdg).unwrap();
        assert!(desktop_path.is_file());

        fs::create_dir_all(&xdg.config_home).unwrap();
        let mimeapps = "[Default Applications]\n\
application/x-ms-dos-executable=sro-router.desktop;\n\
text/plain=org.gnome.TextEditor.desktop;\n\
\n\
[Added Associations]\n\
application/x-ms-dos-executable=sro-router.desktop;wine.desktop;\n\
application/x-dosexec=sro-router.desktop;\n";
        fs::write(xdg.config_mimeapps_path(), mimeapps).unwrap();

        let (removed, cleaned) = remove_desktop_files(&xdg).unwrap();
        assert!(removed);
        assert_eq!(cleaned, 1);
        assert!(!desktop_path.exists());

        let updated = fs::read_to_string(xdg.config_mimeapps_path()).unwrap();
        assert!(!updated.contains("sro-router.desktop"));
        assert!(updated.contains("text/plain=org.gnome.TextEditor.desktop;"));
        assert!(updated.contains("application/x-ms-dos-executable=wine.desktop;"));
        assert!(!updated.contains("application/x-dosexec="));

        // Second uninstall is idempotent.
        let (removed_again, cleaned_again) = remove_desktop_files(&xdg).unwrap();
        assert!(!removed_again);
        assert_eq!(cleaned_again, 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prefers_appimage_override_when_file_exists() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let fake_appimage = std::env::temp_dir().join(format!("sro_router_{nanos}.AppImage"));
        fs::write(&fake_appimage, b"stub").unwrap();

        assert_eq!(
            appimage_exec_override(Some(fake_appimage.as_os_str())),
            Some(fake_appimage.clone())
        );
        assert_eq!(appimage_exec_override(Some(OsStr::new(""))), None);
        assert_eq!(
            appimage_exec_override(Some(OsStr::new("relative.AppImage"))),
            None
        );

        let _ = fs::remove_file(&fake_appimage);
    }
}
