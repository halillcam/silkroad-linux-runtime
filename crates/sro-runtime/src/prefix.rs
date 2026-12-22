use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::dxvk::{
    discover_dxvk_bundle, expand_override_mode_for_registry, install_dxvk_into_prefix,
    DxvkBundle, DxvkConfig, DEFAULT_DLL_OVERRIDES,
};
use crate::session::parse_bool_env;
use crate::RuntimeError;

pub const RUNTIME_DATA_SUBDIR: &str = "silkroad-linux-runtime";
pub const BASE_PREFIX_NAME: &str = "base-prefix";
pub const SERVER_PREFIXES_DIR: &str = "prefixes";
pub const BASE_PREFIX_META_FILE: &str = ".sro-base-prefix.meta";
pub const WINEBOOT_DLL_OVERRIDES: &str = "mscoree,mshtml=";
pub const WINEBOOT_TIMEOUT: Duration = Duration::from_secs(45);
const META_SCHEMA_VERSION: &str = "1";
const WINETRICKS_PACKAGES: &[&str] = &["d3dx9_43", "vcrun2022"];

const IMMUTABLE_DRIVE_C_DIRS: &[&str] = &[
    "Program Files",
    "Program Files (x86)",
    "windows/Fonts",
    "windows/Microsoft.NET",
    "windows/winsxs",
];
const HARDLINKED_WINDOWS_DIRS: &[&str] = &["windows/system32", "windows/syswow64"];
const REGISTRY_FILES: &[&str] = &["system.reg", "user.reg", "userdef.reg", ".update-timestamp"];

/// Resolved shared-base and per-server prefix paths under XDG data home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixLayout {
    pub data_root: PathBuf,
    pub base_prefix: PathBuf,
    pub server_id: String,
    pub server_prefix: PathBuf,
    pub dxvk_conf_path: PathBuf,
    pub dxvk_cache_dir: PathBuf,
}

impl PrefixLayout {
    pub fn from_env_for_target(
        env: &BTreeMap<String, String>,
        target: &Path,
    ) -> Result<Self, RuntimeError> {
        let data_root = resolve_runtime_data_root(env)?;
        Ok(Self::from_data_root(data_root, target))
    }

    pub fn from_data_root(data_root: PathBuf, target: &Path) -> Self {
        let base_prefix = data_root.join(BASE_PREFIX_NAME);
        let server_dir = resolve_target_dir(target);
        let server_id = derive_server_id(&server_dir);
        let server_prefix = data_root.join(SERVER_PREFIXES_DIR).join(&server_id);
        let dxvk_conf_path = server_prefix.join("dxvk.conf");
        let dxvk_cache_dir = server_prefix.join("dxvk-cache");

        Self {
            data_root,
            base_prefix,
            server_id,
            server_prefix,
            dxvk_conf_path,
            dxvk_cache_dir,
        }
    }
}

/// Outcome of preparing the shared base prefix and isolated server prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixPrepReport {
    pub base_prefix_initialized: bool,
    pub dxvk_bundle: Option<PathBuf>,
    pub dxvk_dlls_installed: usize,
    pub winetricks_applied: Vec<String>,
    pub server_prefix_created: bool,
    pub dxvk_conf_updated: bool,
    pub registry_overrides_updated: bool,
}

/// Resolves `$XDG_DATA_HOME/silkroad-linux-runtime` or `~/.local/share/silkroad-linux-runtime`.
pub fn resolve_runtime_data_root(env: &BTreeMap<String, String>) -> Result<PathBuf, RuntimeError> {
    if let Some(xdg) = env.get("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(xdg);
        if path.is_absolute() {
            return Ok(path.join(RUNTIME_DATA_SUBDIR));
        }
    }

    let home = env
        .get("HOME")
        .filter(|v| !v.is_empty())
        .ok_or(RuntimeError::MissingEnv("HOME"))?;
    Ok(PathBuf::from(home)
        .join(".local/share")
        .join(RUNTIME_DATA_SUBDIR))
}

/// Resolves a binary dynamically via `PATH`.
pub fn resolve_binary(name: &str, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let path_var = env.get("PATH")?;
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() && is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|meta| meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Derives a collision-resistant lowercase slug (`<folder>-<8hex>`) from the server directory.
pub fn derive_server_id(server_dir: &Path) -> String {
    let folder_name = server_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "server".to_string());

    let mut slug = String::new();
    let mut last_dash = false;
    for ch in folder_name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "server" } else { slug };

    let normalized = fs::canonicalize(server_dir).unwrap_or_else(|_| server_dir.to_path_buf());
    let hash = fnv1a_64(normalized.to_string_lossy().as_bytes());
    format!("{slug}-{:08x}", (hash & 0xffff_ffff) as u32)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn resolve_target_dir(target: &Path) -> PathBuf {
    let parent = target.parent();
    match parent {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    }
}

/// Ensures the shared `base-prefix`, lightweight isolated server prefix, `dxvk.conf`, and DLL overrides exist.
pub fn prepare_prefixes(
    layout: &PrefixLayout,
    dxvk_config: &DxvkConfig,
    env: &BTreeMap<String, String>,
    wine_bin: Option<&Path>,
    allow_wine_tools: bool,
) -> Result<PrefixPrepReport, RuntimeError> {
    let home_dir = env.get("HOME").map(PathBuf::from);
    let dxvk_bundle = discover_dxvk_bundle(env, home_dir.as_deref());
    let mut meta = read_base_meta(&layout.base_prefix);
    let mut base_initialized = false;
    let mut dxvk_dlls_installed = 0usize;
    let mut winetricks_applied = Vec::new();

    if !is_base_prefix_booted(&layout.base_prefix) {
        fs::create_dir_all(layout.base_prefix.join("drive_c/windows/system32"))?;
        fs::create_dir_all(layout.base_prefix.join("drive_c/windows/syswow64"))?;
        fs::create_dir_all(layout.base_prefix.join("drive_c/windows/temp"))?;
        fs::create_dir_all(layout.base_prefix.join("drive_c/users"))?;
        fs::create_dir_all(layout.base_prefix.join("dosdevices"))?;

        if allow_wine_tools {
            if let Some(wine) = wine_bin {
                run_wineboot_init(wine, &layout.base_prefix)?;
                base_initialized = true;
            }
        }
        meta.insert("schema_version".to_string(), META_SCHEMA_VERSION.to_string());
    }

    let is_win64 = detect_prefix_is_win64(&layout.base_prefix);
    meta.insert(
        "arch".to_string(),
        if is_win64 { "win64" } else { "win32" }.to_string(),
    );

    if let Some(bundle) = &dxvk_bundle {
        let already_installed_from = meta.get("dxvk_source").map(String::as_str);
        if already_installed_from != Some(bundle.root.to_string_lossy().as_ref()) {
            let installed = install_dxvk_into_prefix(bundle, &layout.base_prefix, is_win64)?;
            dxvk_dlls_installed = installed.len();
            if dxvk_dlls_installed > 0 {
                meta.insert(
                    "dxvk_source".to_string(),
                    bundle.root.to_string_lossy().into_owned(),
                );
            }
        }
    } else if allow_wine_tools {
        warn!("DXVK DLL bundle not found on host; continuing with WINEDLLOVERRIDES and dxvk.conf");
    }

    if allow_wine_tools
        && is_base_prefix_booted(&layout.base_prefix)
        && parse_bool_env(env, "SRO_ENABLE_WINETRICKS")
    {
        if let Some(winetricks) = resolve_binary("winetricks", env) {
            winetricks_applied =
                install_missing_winetricks(&winetricks, &layout.base_prefix, &mut meta);
        } else {
            warn!("SRO_ENABLE_WINETRICKS=1 set but winetricks not found in PATH; continuing");
        }
    }

    if base_initialized || dxvk_dlls_installed > 0 || !winetricks_applied.is_empty() {
        write_base_meta(&layout.base_prefix, &meta)?;
    }

    let server_prefix_created =
        ensure_server_prefix_from_base(&layout.base_prefix, &layout.server_prefix)?;
    fs::create_dir_all(&layout.dxvk_cache_dir)?;

    let dxvk_conf_updated = dxvk_config.write_to(&layout.dxvk_conf_path)?;
    let registry_overrides_updated =
        apply_dll_overrides_to_user_reg(&layout.server_prefix.join("user.reg"), DEFAULT_DLL_OVERRIDES)?;

    Ok(PrefixPrepReport {
        base_prefix_initialized: base_initialized,
        dxvk_bundle: dxvk_bundle.map(|b: DxvkBundle| b.root),
        dxvk_dlls_installed,
        winetricks_applied,
        server_prefix_created,
        dxvk_conf_updated,
        registry_overrides_updated,
    })
}

fn is_base_prefix_booted(base_prefix: &Path) -> bool {
    base_prefix.join("system.reg").is_file() && base_prefix.join("user.reg").is_file()
}

fn detect_prefix_is_win64(base_prefix: &Path) -> bool {
    if let Ok(system_reg) = fs::read_to_string(base_prefix.join("system.reg")) {
        for line in system_reg.lines().take(16) {
            if line.trim() == "#arch=win32" {
                return false;
            }
            if line.trim() == "#arch=win64" {
                return true;
            }
        }
    }
    base_prefix.join("drive_c/windows/syswow64").is_dir() || cfg!(target_pointer_width = "64")
}

fn run_wineboot_init(wine_bin: &Path, base_prefix: &Path) -> Result<(), RuntimeError> {
    info!(
        prefix = %base_prefix.display(),
        timeout_secs = WINEBOOT_TIMEOUT.as_secs(),
        "initializing shared base prefix via wineboot --init"
    );
    let mut cmd = Command::new(wine_bin);
    cmd.args(["wineboot", "--init"])
        .env("WINEPREFIX", base_prefix)
        .env("WINEDEBUG", "-all")
        .env("WINEDLLOVERRIDES", WINEBOOT_DLL_OVERRIDES)
        .env("DISPLAY", std::env::var_os("DISPLAY").unwrap_or_default());

    let child = cmd.spawn().map_err(|source| RuntimeError::WineToolFailed {
        tool: wine_bin.display().to_string(),
        source,
    })?;

    match wait_child_with_timeout(child, WINEBOOT_TIMEOUT)? {
        Some(status) if status.success() => Ok(()),
        Some(status) => Err(RuntimeError::PrefixInit(format!(
            "wineboot --init failed with status {status}; consider installing the managed runner via --install-runner"
        ))),
        None => {
            if is_base_prefix_booted(base_prefix) {
                warn!(
                    prefix = %base_prefix.display(),
                    timeout_secs = WINEBOOT_TIMEOUT.as_secs(),
                    "wineboot --init timed out after creating registry files; continuing"
                );
                Ok(())
            } else {
                Err(RuntimeError::PrefixInit(format!(
                    "wineboot --init timed out after {}s; system Wine may be broken — run `sro-runtime --install-runner`",
                    WINEBOOT_TIMEOUT.as_secs()
                )))
            }
        }
    }
}

/// Waits for `child` up to `timeout`; kills and reaps the child if it exceeds the deadline.
pub fn wait_child_with_timeout(
    mut child: Child,
    timeout: Duration,
) -> Result<Option<ExitStatus>, RuntimeError> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn install_missing_winetricks(
    winetricks_bin: &Path,
    base_prefix: &Path,
    meta: &mut BTreeMap<String, String>,
) -> Vec<String> {
    let mut installed: Vec<String> = meta
        .get("winetricks_packages")
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut newly_applied = Vec::new();
    for pkg in WINETRICKS_PACKAGES {
        if installed.iter().any(|p| p == pkg) {
            continue;
        }
        info!(package = pkg, prefix = %base_prefix.display(), "installing runtime DLL via winetricks");
        let status = Command::new(winetricks_bin)
            .args(["-q", pkg])
            .env("WINEPREFIX", base_prefix)
            .env("WINEDEBUG", "-all")
            .status();

        match status {
            Ok(s) if s.success() => {
                installed.push((*pkg).to_string());
                newly_applied.push((*pkg).to_string());
            }
            Ok(s) => {
                warn!(package = pkg, status = %s, "winetricks failed; leaving package pending for retry");
            }
            Err(err) => {
                warn!(package = pkg, error = %err, "failed to invoke winetricks; continuing");
            }
        }
    }

    if !installed.is_empty() {
        meta.insert("winetricks_packages".to_string(), installed.join(","));
    }
    newly_applied
}

/// Builds an isolated per-server Wine prefix sharing immutable files from `base_prefix`.
pub fn ensure_server_prefix_from_base(
    base_prefix: &Path,
    server_prefix: &Path,
) -> Result<bool, RuntimeError> {
    let created = !server_prefix.exists();
    fs::create_dir_all(server_prefix.join("drive_c/windows/temp"))?;
    fs::create_dir_all(server_prefix.join("drive_c/windows/logs"))?;
    fs::create_dir_all(server_prefix.join("drive_c/users"))?;
    fs::create_dir_all(server_prefix.join("dosdevices"))?;

    ensure_dosdevices_links(server_prefix)?;

    for reg_name in REGISTRY_FILES {
        let src = base_prefix.join(reg_name);
        let dst = server_prefix.join(reg_name);
        if src.is_file() && !dst.exists() {
            fs::copy(&src, &dst)?;
        }
    }

    for rel in IMMUTABLE_DRIVE_C_DIRS {
        let src = base_prefix.join("drive_c").join(rel);
        let dst = server_prefix.join("drive_c").join(rel);
        if src.exists() && !dst.exists() {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            create_dir_link(&src, &dst)?;
        }
    }

    for rel in HARDLINKED_WINDOWS_DIRS {
        let src = base_prefix.join("drive_c").join(rel);
        let dst = server_prefix.join("drive_c").join(rel);
        if src.is_dir() {
            link_tree_hardlink_or_symlink(&src, &dst)?;
        }
    }

    Ok(created)
}

fn ensure_dosdevices_links(server_prefix: &Path) -> Result<(), RuntimeError> {
    let c_link = server_prefix.join("dosdevices/c:");
    if !c_link.exists() && !is_symlink(&c_link) {
        create_dir_link(Path::new("../drive_c"), &c_link)?;
    }
    let z_link = server_prefix.join("dosdevices/z:");
    if !z_link.exists() && !is_symlink(&z_link) {
        create_dir_link(Path::new("/"), &z_link)?;
    }
    Ok(())
}

fn link_tree_hardlink_or_symlink(src_dir: &Path, dst_dir: &Path) -> Result<(), RuntimeError> {
    fs::create_dir_all(dst_dir)?;
    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let src_path = entry.path();
        let dst_path = dst_dir.join(&name);
        let file_type = entry.file_type()?;

        if file_type.is_dir() {
            link_tree_hardlink_or_symlink(&src_path, &dst_path)?;
        } else if !dst_path.exists() && !is_symlink(&dst_path) {
            if file_type.is_symlink() {
                let target = fs::read_link(&src_path)?;
                create_file_symlink(&target, &dst_path)?;
            } else if fs::hard_link(&src_path, &dst_path).is_err() {
                create_file_symlink(&src_path, &dst_path)?;
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn create_dir_link(target: &Path, link_path: &Path) -> Result<(), RuntimeError> {
    std::os::unix::fs::symlink(target, link_path)?;
    Ok(())
}

#[cfg(not(unix))]
fn create_dir_link(target: &Path, link_path: &Path) -> Result<(), RuntimeError> {
    fs::create_dir_all(link_path)?;
    link_tree_hardlink_or_symlink(target, link_path)
}

#[cfg(unix)]
fn create_file_symlink(target: &Path, link_path: &Path) -> Result<(), RuntimeError> {
    std::os::unix::fs::symlink(target, link_path)?;
    Ok(())
}

#[cfg(not(unix))]
fn create_file_symlink(target: &Path, link_path: &Path) -> Result<(), RuntimeError> {
    fs::copy(target, link_path)?;
    Ok(())
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

/// Idempotently writes `[Software\\Wine\\DllOverrides]` rules into a server prefix `user.reg`.
pub fn apply_dll_overrides_to_user_reg(
    user_reg_path: &Path,
    overrides: &[(&str, &str)],
) -> Result<bool, RuntimeError> {
    if let Some(parent) = user_reg_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let original = fs::read_to_string(user_reg_path)
        .unwrap_or_else(|_| "WINE REGISTRY Version 2\n;; Managed by sro-runtime\n\n".to_string());
    let updated = upsert_dll_overrides_section(&original, overrides);

    if updated == original && user_reg_path.exists() {
        return Ok(false);
    }

    fs::write(user_reg_path, updated)?;
    Ok(true)
}

/// Inserts or updates `[Software\\Wine\\DllOverrides]` in Wine `.reg` text without losing other keys.
pub fn upsert_dll_overrides_section(content: &str, overrides: &[(&str, &str)]) -> String {
    let section_header = "[Software\\\\Wine\\\\DllOverrides]";
    let lines: Vec<&str> = content.lines().collect();
    let section_start = lines
        .iter()
        .position(|line| line.trim().starts_with(section_header));

    let Some(start_idx) = section_start else {
        let mut out = content.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
        out.push_str(section_header);
        out.push_str(" 0\n");
        let sorted: BTreeMap<String, String> = overrides
            .iter()
            .map(|(dll, mode)| {
                (
                    dll.to_ascii_lowercase(),
                    expand_override_mode_for_registry(mode),
                )
            })
            .collect();
        for (dll, expanded) in sorted {
            out.push_str(&format!("\"{dll}\"=\"{expanded}\"\n"));
        }
        return out;
    };

    let end_idx = lines[start_idx + 1..]
        .iter()
        .position(|line| line.trim().starts_with('['))
        .map(|rel| start_idx + 1 + rel)
        .unwrap_or(lines.len());

    let mut out_lines: Vec<String> = lines[..=start_idx].iter().map(|s| (*s).to_string()).collect();
    let mut existing_keys = BTreeMap::new();
    let mut extra_lines = Vec::new();

    for line in &lines[start_idx + 1..end_idx] {
        let trimmed = line.trim();
        if let Some((raw_key, raw_val)) = trimmed.split_once('=') {
            if let Some(key) = raw_key.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                existing_keys.insert(key.to_ascii_lowercase(), raw_val.to_string());
                continue;
            }
        }
        if !trimmed.is_empty() {
            extra_lines.push((*line).to_string());
        }
    }

    for (dll, mode) in overrides {
        let key = dll.to_ascii_lowercase();
        let expanded = expand_override_mode_for_registry(mode);
        existing_keys
            .entry(key)
            .or_insert_with(|| format!("\"{expanded}\""));
    }

    for line in extra_lines {
        out_lines.push(line);
    }
    for (key, val) in existing_keys {
        out_lines.push(format!("\"{key}\"={val}"));
    }
    if end_idx < lines.len() {
        out_lines.push(String::new());
        out_lines.extend(lines[end_idx..].iter().map(|s| (*s).to_string()));
    }

    let mut out = out_lines.join("\n");
    out.push('\n');
    out
}

fn read_base_meta(base_prefix: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(content) = fs::read_to_string(base_prefix.join(BASE_PREFIX_META_FILE)) else {
        return map;
    };
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

fn write_base_meta(base_prefix: &Path, meta: &BTreeMap<String, String>) -> Result<(), RuntimeError> {
    fs::create_dir_all(base_prefix)?;
    let content = meta
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(base_prefix.join(BASE_PREFIX_META_FILE), content)?;
    Ok(())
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
        let dir = std::env::temp_dir().join(format!("sro_prefix_test_{nanos}_{label}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_xdg_data_root_and_falls_back_to_home() {
        let mut env = BTreeMap::new();
        env.insert("HOME".to_string(), "/home/tester".to_string());
        assert_eq!(
            resolve_runtime_data_root(&env).unwrap(),
            PathBuf::from("/home/tester/.local/share/silkroad-linux-runtime")
        );

        env.insert("XDG_DATA_HOME".to_string(), "/tmp/custom-xdg".to_string());
        assert_eq!(
            resolve_runtime_data_root(&env).unwrap(),
            PathBuf::from("/tmp/custom-xdg/silkroad-linux-runtime")
        );
    }

    #[test]
    fn derives_deterministic_slug_for_spaced_paths() {
        let p = Path::new("/home/halil/Games/GoldenOnline/Golden Online");
        let id1 = derive_server_id(p);
        let id2 = derive_server_id(p);
        assert_eq!(id1, id2);
        assert!(id1.starts_with("golden-online-"));
        assert!(!id1.contains(' '));
    }

    #[test]
    fn isolates_server_registry_and_users_while_sharing_base_files() {
        let root = create_temp_dir("isolation");
        let layout = PrefixLayout::from_data_root(
            root.join("data"),
            Path::new("/games/Golden Online/Silkroad.exe"),
        );

        let sys32 = layout.base_prefix.join("drive_c/windows/system32");
        let fonts = layout.base_prefix.join("drive_c/windows/Fonts");
        fs::create_dir_all(&sys32).unwrap();
        fs::create_dir_all(&fonts).unwrap();
        fs::write(sys32.join("d3d9.dll"), b"dxvk").unwrap();
        fs::write(fonts.join("tahoma.ttf"), b"font").unwrap();
        fs::write(
            layout.base_prefix.join("user.reg"),
            "WINE REGISTRY Version 2\n",
        )
        .unwrap();
        fs::write(
            layout.base_prefix.join("system.reg"),
            "WINE REGISTRY Version 2\n#arch=win64\n",
        )
        .unwrap();

        let dxvk_cfg = DxvkConfig::for_cpu_cores(8);
        let env = BTreeMap::new();
        let report = prepare_prefixes(&layout, &dxvk_cfg, &env, None, false).unwrap();

        assert!(report.server_prefix_created);
        assert!(report.dxvk_conf_updated);
        assert!(report.registry_overrides_updated);
        assert!(layout.dxvk_conf_path.is_file());
        assert!(layout.dxvk_cache_dir.is_dir());
        assert!(layout
            .server_prefix
            .join("drive_c/windows/system32/d3d9.dll")
            .is_file());
        assert!(layout.server_prefix.join("drive_c/users").is_dir());
        assert!(!is_symlink(&layout.server_prefix.join("user.reg")));
        assert!(!is_symlink(&layout.server_prefix.join("drive_c/users")));

        let user_reg = fs::read_to_string(layout.server_prefix.join("user.reg")).unwrap();
        assert!(user_reg.contains("[Software\\\\Wine\\\\DllOverrides]"));
        assert!(user_reg.contains("\"d3d9\"=\"native,builtin\""));
        assert!(user_reg.contains("\"d3dx9_43\"=\"native,builtin\""));
        assert!(user_reg.contains("\"vcruntime140\"=\"native,builtin\""));
        assert!(user_reg.contains("\"webview2loader\"=\"native,builtin\""));

        // Second run is idempotent and does not rewrite unchanged files.
        let second = prepare_prefixes(&layout, &dxvk_cfg, &env, None, false).unwrap();
        assert!(!second.server_prefix_created);
        assert!(!second.dxvk_conf_updated);
        assert!(!second.registry_overrides_updated);

        // Mutating server user.reg never mutates base-prefix user.reg.
        let base_reg = fs::read_to_string(layout.base_prefix.join("user.reg")).unwrap();
        assert!(!base_reg.contains("webview2loader"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn upsert_preserves_existing_registry_sections_and_overrides() {
        let initial = "WINE REGISTRY Version 2\n\n\
[Software\\\\Wine\\\\DllOverrides] 1700000000\n\
\"d3d9\"=\"builtin\"\n\
\"custom\"=\"native\"\n\n\
[Software\\\\Wine\\\\Drivers] 1700000000\n\
\"Audio\"=\"pulse\"\n";

        let updated =
            upsert_dll_overrides_section(initial, &[("d3d9", "n,b"), ("d3dx9_43", "n,b")]);
        assert!(updated.contains("\"d3d9\"=\"builtin\""));
        assert!(updated.contains("\"custom\"=\"native\""));
        assert!(updated.contains("\"d3dx9_43\"=\"native,builtin\""));
        assert!(updated.contains("[Software\\\\Wine\\\\Drivers]"));
        assert!(updated.contains("\"Audio\"=\"pulse\""));
    }

    #[test]
    fn wait_child_with_timeout_completes_fast_and_kills_hung_process() {
        let fast = Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap();
        let fast_status = wait_child_with_timeout(fast, Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert!(fast_status.success());

        let slow = Command::new("sh").args(["-c", "sleep 10"]).spawn().unwrap();
        let timed_out = wait_child_with_timeout(slow, Duration::from_millis(120)).unwrap();
        assert!(timed_out.is_none());
    }
}
