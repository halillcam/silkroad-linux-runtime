use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

use sro_core::AnalysisReport;
use tracing::{info, warn};

use crate::dxvk::{
    discover_dxvk_bundle, expand_override_mode_for_registry, install_dxvk_into_prefix,
    DxvkBundle, DxvkConfig, DEFAULT_DLL_OVERRIDES,
};
use crate::maxiguard::{
    apply_cleartype_to_user_reg, apply_core_fonts_to_system_reg, apply_storage_pnp_to_system_reg,
    bridge_acpi_tables, count_present_core_fonts, detect_primary_host_disk,
    provision_core_fonts_from_roots, AcpiBridgeStatus, SYSFS_ACPI_TABLES_DIR,
};
use crate::provisioner::{
    NoopProgressReporter, ProgressReporter, ProvisionComponent, ProvisionProgress, ProvisionStage,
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
const REMOVED_DLL_OVERRIDES: &[&str] = &["srchromium"];
const TARGET_FONT_FILES: &[&str] = &[
    "LiberationSans-Regular.ttf",
    "LiberationSans-Bold.ttf",
    "DejaVuSans.ttf",
    "DejaVuSans-Bold.ttf",
    "NotoSans-Regular.ttf",
    "NotoSans-Bold.ttf",
    "tahoma.ttf",
    "tahomabd.ttf",
];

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
    pub core_fonts_present: usize,
    pub core_fonts_copied: usize,
    pub storage_pnp_updated: bool,
    pub cleartype_updated: bool,
    pub acpi_status: Option<AcpiBridgeStatus>,
    pub disk_model: Option<String>,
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

/// Ensures the shared `base-prefix`, isolated server prefix, fonts, `dxvk.conf`, and registry rules exist.
pub fn prepare_prefixes(
    layout: &PrefixLayout,
    dxvk_config: &DxvkConfig,
    env: &BTreeMap<String, String>,
    wine_bin: Option<&Path>,
    allow_wine_tools: bool,
    borderless: bool,
) -> Result<PrefixPrepReport, RuntimeError> {
    let mut noop = NoopProgressReporter;
    prepare_prefixes_with_progress(
        layout,
        dxvk_config,
        env,
        wine_bin,
        allow_wine_tools,
        borderless,
        None,
        &mut noop,
    )
}

/// Full MaxiGuard/KGuard-aware prefix pipeline emitting live progress updates for splash/launcher UI.
#[allow(clippy::too_many_arguments)]
pub fn prepare_prefixes_with_progress(
    layout: &PrefixLayout,
    dxvk_config: &DxvkConfig,
    env: &BTreeMap<String, String>,
    wine_bin: Option<&Path>,
    allow_wine_tools: bool,
    borderless: bool,
    analysis: Option<&AnalysisReport>,
    reporter: &mut dyn ProgressReporter,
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

    let needs_core_fonts = analysis.is_none_or(|a| a.profile.needs_core_fonts || a.profile.safe_full_compat);
    let needs_cleartype = analysis.is_none_or(|a| a.profile.needs_cleartype || a.profile.safe_full_compat);
    let needs_anti_vm = analysis.is_none_or(|a| a.profile.needs_anti_vm || a.profile.safe_full_compat);
    let needs_cp1254 = analysis.is_none_or(|a| a.profile.needs_cp1254 || a.profile.safe_full_compat);
    let needs_dotnet48 = analysis.is_some_and(|a| a.profile.needs_dotnet48);

    reporter.report(&ProvisionProgress {
        component: ProvisionComponent::Fonts,
        stage: ProvisionStage::Checking,
        percent: Some(58),
        downloaded_bytes: 0,
        total_bytes: None,
        message: "Provisioning 15 core Windows .ttf font slots & ClearType...".to_string(),
    });

    let base_fonts_dir = layout.base_prefix.join("drive_c/windows/Fonts");
    let font_roots = collect_font_search_roots(&layout.data_root, env, wine_bin);
    let mut core_fonts_copied = 0usize;
    if needs_core_fonts {
        core_fonts_copied += provision_core_fonts_from_roots(&base_fonts_dir, &font_roots)?;
    }
    let _ = provision_system_fonts(&base_fonts_dir, env, wine_bin);
    let base_system_reg = layout.base_prefix.join("system.reg");
    if base_system_reg.is_file() && needs_cp1254 {
        let _ = apply_turkish_codepage_to_system_reg(&base_system_reg);
    }

    let server_prefix_created =
        ensure_server_prefix_from_base(&layout.base_prefix, &layout.server_prefix)?;
    if allow_wine_tools
        && needs_dotnet48
        && ensure_server_dotnet48(&layout.server_prefix, wine_bin, env, reporter)?
    {
        winetricks_applied.push("dotnet48".to_string());
    }
    let server_fonts_dir = layout.server_prefix.join("drive_c/windows/Fonts");
    if server_fonts_dir.is_dir() && !is_symlink(&server_fonts_dir) {
        if needs_core_fonts {
            core_fonts_copied += provision_core_fonts_from_roots(&server_fonts_dir, &font_roots)?;
        }
        let _ = provision_system_fonts(&server_fonts_dir, env, wine_bin);
    }
    fs::create_dir_all(&layout.dxvk_cache_dir)?;

    let dxvk_conf_updated = dxvk_config.write_to(&layout.dxvk_conf_path)?;
    let user_reg_path = layout.server_prefix.join("user.reg");
    let dll_overrides_updated =
        apply_dll_overrides_to_user_reg(&user_reg_path, DEFAULT_DLL_OVERRIDES)?;
    let x11_driver_updated = apply_x11_driver_safety_to_user_reg(&user_reg_path, borderless)?;
    let cleartype_updated = if needs_cleartype {
        apply_cleartype_to_user_reg(&user_reg_path)?
    } else {
        false
    };

    let hw_identity = HostHardwareIdentity::detect_from_host(env);
    let system_reg_path = layout.server_prefix.join("system.reg");
    let hw_identity_updated = apply_hardware_identity_to_system_reg(&system_reg_path, &hw_identity)?;
    let codepage_updated = if needs_cp1254 {
        apply_turkish_codepage_to_system_reg(&system_reg_path)?
    } else {
        false
    };
    let effective_fonts_dir = if server_fonts_dir.exists() {
        &server_fonts_dir
    } else {
        &base_fonts_dir
    };
    let core_fonts_reg_updated = if needs_core_fonts {
        apply_core_fonts_to_system_reg(&system_reg_path, effective_fonts_dir)?
    } else {
        false
    };
    let font_subs_updated =
        apply_font_substitutes_to_system_reg(&system_reg_path, effective_fonts_dir)?;
    let core_fonts_present = count_present_core_fonts(effective_fonts_dir);

    let (acpi_status, storage_pnp_updated, disk_model) = if needs_anti_vm {
        reporter.report(&ProvisionProgress {
            component: ProvisionComponent::AntiVm,
            stage: ProvisionStage::Checking,
            percent: Some(74),
            downloaded_bytes: 0,
            total_bytes: None,
            message: "Applying ACPI bridge & dynamic NVMe/Storage PnP registry...".to_string(),
        });
        let acpi = bridge_acpi_tables(&layout.data_root, Path::new(SYSFS_ACPI_TABLES_DIR));
        let disk = detect_primary_host_disk();
        let (pnp_changed, model) = if let Some(d) = &disk {
            let changed = apply_storage_pnp_to_system_reg(&system_reg_path, d)?;
            (changed, Some(d.model.clone()))
        } else {
            (false, None)
        };
        (Some(acpi), pnp_changed, model)
    } else {
        (None, false, None)
    };

    let registry_overrides_updated = dll_overrides_updated
        || x11_driver_updated
        || hw_identity_updated
        || codepage_updated
        || font_subs_updated
        || core_fonts_reg_updated
        || storage_pnp_updated
        || cleartype_updated;

    reporter.report(&ProvisionProgress {
        component: ProvisionComponent::Registry,
        stage: ProvisionStage::Completed,
        percent: Some(88),
        downloaded_bytes: 0,
        total_bytes: None,
        message: format!("Prefix ready ({core_fonts_present}/15 core fonts)"),
    });

    Ok(PrefixPrepReport {
        base_prefix_initialized: base_initialized,
        dxvk_bundle: dxvk_bundle.map(|b: DxvkBundle| b.root),
        dxvk_dlls_installed,
        winetricks_applied,
        server_prefix_created,
        dxvk_conf_updated,
        registry_overrides_updated,
        core_fonts_present,
        core_fonts_copied,
        storage_pnp_updated,
        cleartype_updated,
        acpi_status,
        disk_model,
    })
}

fn collect_font_search_roots(
    data_root: &Path,
    env: &BTreeMap<String, String>,
    wine_bin: Option<&Path>,
) -> Vec<PathBuf> {
    let mut search_roots = Vec::new();
    // Highest priority: user/runtime-cached genuine Windows fonts under <data_root>/fonts.
    search_roots.push(data_root.join("fonts"));
    if let Some(wine) = wine_bin {
        if let Some(bin_dir) = wine.parent() {
            if let Some(root) = bin_dir.parent() {
                search_roots.push(root.join("share/fonts"));
                search_roots.push(root.join("share/wine/fonts"));
            }
        }
    }
    // Prefer genuine core Windows TTFs bundled in managed runners (e.g. GE-Proton, Wine)
    // before falling back to Linux open-source font substitutes.
    let runners_dir = data_root.join("runners");
    if let Ok(entries) = fs::read_dir(&runners_dir) {
        let mut runner_dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        runner_dirs.sort();
        for runner in runner_dirs {
            search_roots.push(runner.join("files/share/fonts"));
            search_roots.push(runner.join("files/share/wine/fonts"));
            search_roots.push(runner.join("share/fonts"));
            search_roots.push(runner.join("share/wine/fonts"));
        }
    }
    if let Some(xdg) = env.get("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        search_roots.push(PathBuf::from(xdg).join("fonts"));
    } else if let Some(home) = env.get("HOME").filter(|v| !v.is_empty()) {
        search_roots.push(PathBuf::from(home).join(".local/share/fonts"));
    }
    let data_dirs = env
        .get("XDG_DATA_DIRS")
        .map(String::as_str)
        .filter(|v| !v.is_empty())
        .unwrap_or("/usr/local/share:/usr/share");
    for dir in std::env::split_paths(data_dirs) {
        search_roots.push(dir.join("fonts/truetype/msttcorefonts"));
        search_roots.push(dir.join("fonts"));
        search_roots.push(dir.join("wine/fonts"));
    }
    search_roots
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

const DOTNET48_MARKER_FILE: &str = ".sro-dotnet48.done";

/// Returns true if `.NET Framework 4.8` has already been installed in `server_prefix`.
pub fn is_server_dotnet48_installed(server_prefix: &Path) -> bool {
    if server_prefix.join(DOTNET48_MARKER_FILE).is_file() {
        return true;
    }
    fs::read_to_string(server_prefix.join("winetricks.log"))
        .map(|log| log.lines().any(|line| line.trim() == "dotnet48"))
        .unwrap_or(false)
}

/// Replaces a shared `drive_c/windows/Microsoft.NET` symlink in `server_prefix` with a real
/// per-server directory so isolated `.NET` installation never mutates `base-prefix`.
pub fn isolate_server_dotnet_dir(server_prefix: &Path) -> Result<bool, RuntimeError> {
    let dotnet_dir = server_prefix.join("drive_c/windows/Microsoft.NET");
    if is_symlink(&dotnet_dir) {
        fs::remove_file(&dotnet_dir)?;
        fs::create_dir_all(&dotnet_dir)?;
        return Ok(true);
    }
    if !dotnet_dir.exists() {
        fs::create_dir_all(&dotnet_dir)?;
        return Ok(true);
    }
    Ok(false)
}

fn ensure_server_dotnet48(
    server_prefix: &Path,
    wine_bin: Option<&Path>,
    env: &BTreeMap<String, String>,
    reporter: &mut dyn ProgressReporter,
) -> Result<bool, RuntimeError> {
    if is_server_dotnet48_installed(server_prefix) {
        return Ok(false);
    }

    let isolated = isolate_server_dotnet_dir(server_prefix)?;
    if isolated {
        info!(
            prefix = %server_prefix.display(),
            "isolated per-server drive_c/windows/Microsoft.NET directory for dotnet48"
        );
    }

    let Some(winetricks) = resolve_binary("winetricks", env) else {
        warn!(
            prefix = %server_prefix.display(),
            "WPF/.NET 4.x target detected, but winetricks not found in PATH; skipping dotnet48"
        );
        return Ok(false);
    };

    reporter.report(&ProvisionProgress {
        component: ProvisionComponent::Registry,
        stage: ProvisionStage::Extracting,
        percent: Some(66),
        downloaded_bytes: 0,
        total_bytes: None,
        message: "Installing isolated .NET Framework 4.8 (dotnet48) for WPF launcher..."
            .to_string(),
    });

    let mut cmd = Command::new(&winetricks);
    cmd.args(["-q", "dotnet48"])
        .env("WINEPREFIX", server_prefix)
        .env("WINEDEBUG", "-all");
    if let Some(wine) = wine_bin {
        cmd.env("WINE", wine);
        if let Some(wineserver) = wine.parent().map(|dir| dir.join("wineserver")) {
            if wineserver.is_file() {
                cmd.env("WINESERVER", wineserver);
            }
        }
    }

    info!(
        prefix = %server_prefix.display(),
        winetricks = %winetricks.display(),
        "installing isolated dotnet48 via winetricks"
    );
    match cmd.status() {
        Ok(status) if status.success() => {
            let _ = fs::write(server_prefix.join(DOTNET48_MARKER_FILE), "dotnet48\n");
            Ok(true)
        }
        Ok(status) => {
            warn!(
                prefix = %server_prefix.display(),
                status = %status,
                "winetricks dotnet48 failed; continuing"
            );
            Ok(false)
        }
        Err(err) => {
            warn!(
                prefix = %server_prefix.display(),
                error = %err,
                "failed to invoke winetricks for dotnet48; continuing"
            );
            Ok(false)
        }
    }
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

/// Reads the first `model name` entry from `/proc/cpuinfo` for `system.reg` hardware normalization.
pub fn read_host_cpu_model_name() -> String {
    fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|text| parse_cpuinfo_model_name(&text))
        .unwrap_or_else(|| "Intel(R) Core(TM) Processor".to_string())
}

/// Parses the CPU `model name` field from Linux `/proc/cpuinfo` text.
pub fn parse_cpuinfo_model_name(cpuinfo: &str) -> Option<String> {
    for line in cpuinfo.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("model name") {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Dynamic host hardware identity read from `/proc/cpuinfo`, `/sys/class/dmi/id/*`, and GPU env.
/// Never hardcodes any developer machine's BIOS, motherboard, CPU, or GPU values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostHardwareIdentity {
    pub cpu_model: String,
    pub bios_version: String,
    pub bios_date: String,
    pub video_bios_version: String,
    pub sys_vendor: Option<String>,
    pub product_name: Option<String>,
    pub board_vendor: Option<String>,
    pub board_name: Option<String>,
}

impl HostHardwareIdentity {
    /// Dynamically reads hardware identity from the user's Linux host.
    pub fn detect_from_host(env: &BTreeMap<String, String>) -> Self {
        let dmi = Path::new("/sys/class/dmi/id");
        let bios_vendor = read_dmi_field(dmi, "bios_vendor");
        let bios_ver = read_dmi_field(dmi, "bios_version");
        let bios_version = match (bios_vendor.as_deref(), bios_ver.as_deref()) {
            (Some(v), Some(ver)) => format!("{v} - {ver}"),
            (Some(v), None) => v.to_string(),
            (None, Some(ver)) => ver.to_string(),
            (None, None) => "OEM - 1.0".to_string(),
        };
        let bios_date = read_dmi_field(dmi, "bios_date").unwrap_or_else(|| "01/01/2024".to_string());
        let video_bios_version = detect_video_bios_vendor(env);

        Self {
            cpu_model: read_host_cpu_model_name(),
            bios_version,
            bios_date,
            video_bios_version,
            sys_vendor: read_dmi_field(dmi, "sys_vendor"),
            product_name: read_dmi_field(dmi, "product_name"),
            board_vendor: read_dmi_field(dmi, "board_vendor"),
            board_name: read_dmi_field(dmi, "board_name"),
        }
    }
}

fn read_dmi_field(dmi_dir: &Path, file: &str) -> Option<String> {
    let raw = fs::read_to_string(dmi_dir.join(file)).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("To be filled by O.E.M.")
        || trimmed.eq_ignore_ascii_case("Default string")
        || trimmed.eq_ignore_ascii_case("None")
    {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn detect_video_bios_vendor(env: &BTreeMap<String, String>) -> String {
    if let Some(name) = env.get("DXVK_FILTER_DEVICE_NAME") {
        let lower = name.to_ascii_lowercase();
        if lower.contains("nvidia") || lower.contains("geforce") || lower.contains("rtx") || lower.contains("gtx") {
            return "NVIDIA".to_string();
        }
        if lower.contains("amd") || lower.contains("radeon") {
            return "AMD".to_string();
        }
        if lower.contains("intel") {
            return "Intel".to_string();
        }
    }
    if env.get("__GLX_VENDOR_LIBRARY_NAME").map(String::as_str) == Some("nvidia") {
        return "NVIDIA".to_string();
    }
    "VGA".to_string()
}

/// Idempotently writes dynamic host hardware identity keys into a server prefix `system.reg`.
pub fn apply_hardware_identity_to_system_reg(
    system_reg_path: &Path,
    hw: &HostHardwareIdentity,
) -> Result<bool, RuntimeError> {
    if let Some(parent) = system_reg_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let original = fs::read_to_string(system_reg_path)
        .unwrap_or_else(|_| "WINE REGISTRY Version 2\n;; Managed by sro-runtime\n\n".to_string());
    let step1 = upsert_registry_section_values(
        &original,
        "[HARDWARE\\\\DESCRIPTION\\\\System]",
        &[
            ("Identifier", "AT/AT COMPATIBLE"),
            ("SystemBiosDate", hw.bios_date.as_str()),
            ("SystemBiosVersion", hw.bios_version.as_str()),
            ("VideoBiosVersion", hw.video_bios_version.as_str()),
        ],
    );
    let step2 = upsert_registry_section_values(
        &step1,
        "[HARDWARE\\\\DESCRIPTION\\\\System\\\\CentralProcessor\\\\0]",
        &[("ProcessorNameString", hw.cpu_model.as_str())],
    );

    let mut bios_entries: Vec<(&str, &str)> = Vec::new();
    if let Some(v) = hw.sys_vendor.as_deref() {
        bios_entries.push(("SystemManufacturer", v));
    }
    if let Some(v) = hw.product_name.as_deref() {
        bios_entries.push(("SystemProductName", v));
    }
    if let Some(v) = hw.board_vendor.as_deref() {
        bios_entries.push(("BaseBoardManufacturer", v));
    }
    if let Some(v) = hw.board_name.as_deref() {
        bios_entries.push(("BaseBoardProduct", v));
    }
    let updated = if bios_entries.is_empty() {
        step2
    } else {
        upsert_registry_section_values(
            &step2,
            "[HARDWARE\\\\DESCRIPTION\\\\System\\\\BIOS]",
            &bios_entries,
        )
    };

    if updated == original && system_reg_path.exists() {
        return Ok(false);
    }

    fs::write(system_reg_path, updated)?;
    Ok(true)
}

/// Inserts or updates string values in a Wine `.reg` section (matched case-insensitively),
/// overwriting matching keys while preserving all unrelated keys and sections.
pub fn upsert_registry_section_values(
    content: &str,
    section_header: &str,
    entries: &[(&str, &str)],
) -> String {
    let header_lower = section_header.to_ascii_lowercase();
    let lines: Vec<&str> = content.lines().collect();
    let section_start = lines.iter().position(|line| {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        lower == header_lower
            || lower
                .strip_prefix(&header_lower)
                .is_some_and(|rest| rest.starts_with(' '))
    });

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
        let sorted: BTreeMap<String, (&str, &str)> = entries
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), (*k, *v)))
            .collect();
        for (_, (key, val)) in sorted {
            out.push_str(&format!("\"{key}\"=\"{}\"\n", escape_reg_string(val)));
        }
        return out;
    };

    let end_idx = lines[start_idx + 1..]
        .iter()
        .position(|line| line.trim().starts_with('['))
        .map(|rel| start_idx + 1 + rel)
        .unwrap_or(lines.len());

    let mut out_lines: Vec<String> = lines[..=start_idx].iter().map(|s| (*s).to_string()).collect();
    let mut existing_keys: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut extra_lines = Vec::new();

    for line in &lines[start_idx + 1..end_idx] {
        let trimmed = line.trim();
        if let Some((raw_key, raw_val)) = trimmed.split_once('=') {
            if let Some(key) = raw_key.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                existing_keys.insert(
                    key.to_ascii_lowercase(),
                    (key.to_string(), raw_val.to_string()),
                );
                continue;
            }
        }
        if !trimmed.is_empty() {
            extra_lines.push((*line).to_string());
        }
    }

    for (key, val) in entries {
        existing_keys.insert(
            key.to_ascii_lowercase(),
            ((*key).to_string(), format!("\"{}\"", escape_reg_string(val))),
        );
    }

    for line in extra_lines {
        out_lines.push(line);
    }
    for (_, (orig_key, val)) in existing_keys {
        out_lines.push(format!("\"{orig_key}\"={val}"));
    }
    if end_idx < lines.len() {
        out_lines.push(String::new());
        out_lines.extend(lines[end_idx..].iter().map(|s| (*s).to_string()));
    }

    let mut out = out_lines.join("\n");
    out.push('\n');
    out
}

fn escape_reg_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Reads the configured resolution (`width x height`) from Silkroad's binary `silkcfg.dat`.
pub fn read_silkcfg_resolution(target_dir: &Path) -> Option<(u32, u32)> {
    let entries = fs::read_dir(target_dir).ok()?;
    let path = entries
        .flatten()
        .find(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.eq_ignore_ascii_case("silkcfg.dat"))
        })?
        .path();
    let bytes = fs::read(path).ok()?;
    parse_silkcfg_resolution(&bytes)
}

/// Parses width and height (u32 LE at offsets 8 and 12) from Silkroad's 23-byte `silkcfg.dat`.
pub fn parse_silkcfg_resolution(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 16 {
        return None;
    }
    let width = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
    if (640..=7680).contains(&width) && (480..=4320).contains(&height) {
        Some((width, height))
    } else {
        None
    }
}

/// Links standard TrueType fonts from XDG/system font directories and the Wine runner into `fonts_dir`.
pub fn provision_system_fonts(
    fonts_dir: &Path,
    env: &BTreeMap<String, String>,
    wine_bin: Option<&Path>,
) -> Result<usize, RuntimeError> {
    let mut search_roots = Vec::new();
    if let Some(wine) = wine_bin {
        if let Some(bin_dir) = wine.parent() {
            if let Some(root) = bin_dir.parent() {
                search_roots.push(root.join("share/wine/fonts"));
            }
        }
    }
    if let Some(xdg) = env.get("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        search_roots.push(PathBuf::from(xdg).join("fonts"));
    } else if let Some(home) = env.get("HOME").filter(|v| !v.is_empty()) {
        search_roots.push(PathBuf::from(home).join(".local/share/fonts"));
    }
    let data_dirs = env
        .get("XDG_DATA_DIRS")
        .map(String::as_str)
        .filter(|v| !v.is_empty())
        .unwrap_or("/usr/local/share:/usr/share");
    for dir in std::env::split_paths(data_dirs) {
        search_roots.push(dir.join("fonts"));
        search_roots.push(dir.join("wine/fonts"));
    }

    provision_fonts_from_roots(fonts_dir, &search_roots)
}

/// Searches `search_roots` (bounded depth) and links matching TrueType fonts into `fonts_dir`.
pub fn provision_fonts_from_roots(
    fonts_dir: &Path,
    search_roots: &[PathBuf],
) -> Result<usize, RuntimeError> {
    fs::create_dir_all(fonts_dir)?;
    let mut found: BTreeMap<String, PathBuf> = BTreeMap::new();
    for root in search_roots {
        if found.len() == TARGET_FONT_FILES.len() {
            break;
        }
        collect_matching_fonts(root, 4, &mut found);
    }

    let mut linked = 0usize;
    for (file_name, src) in found {
        let dst = fonts_dir.join(&file_name);
        if dst.exists() || is_symlink(&dst) {
            continue;
        }
        if create_file_symlink(&src, &dst).is_ok() || fs::copy(&src, &dst).is_ok() {
            linked += 1;
        }
    }
    Ok(linked)
}

fn collect_matching_fonts(dir: &Path, depth_remaining: usize, found: &mut BTreeMap<String, PathBuf>) {
    if depth_remaining == 0 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            collect_matching_fonts(&path, depth_remaining - 1, found);
        } else if ft.is_file() || (ft.is_symlink() && path.is_file()) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(canonical) = TARGET_FONT_FILES
                .iter()
                .find(|target| target.eq_ignore_ascii_case(&name))
            {
                found.entry((*canonical).to_string()).or_insert(path);
            }
        }
    }
}

/// Checks whether the host OS has a `tr_TR.UTF-8` locale installed (via `locale -a`).
pub fn host_has_turkish_utf8_locale() -> bool {
    Command::new("locale")
        .arg("-a")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| has_turkish_utf8_locale(&String::from_utf8_lossy(&o.stdout)))
}

/// Pure parser checking whether `locale -a` output contains `tr_TR.UTF-8` / `tr_TR.utf8`.
pub fn has_turkish_utf8_locale(locale_a_output: &str) -> bool {
    locale_a_output.lines().any(|line| {
        let norm = line.trim().to_ascii_lowercase().replace('-', "");
        norm == "tr_tr.utf8"
    })
}

/// Idempotently writes Windows-1254 (Turkish) NLS codepage keys into `system.reg`
/// (`ACP=1254`, `OEMCP=857`, `MACCP=10081`) so CP1254 Turkish characters render cleanly.
pub fn apply_turkish_codepage_to_system_reg(system_reg_path: &Path) -> Result<bool, RuntimeError> {
    if let Some(parent) = system_reg_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let original = fs::read_to_string(system_reg_path)
        .unwrap_or_else(|_| "WINE REGISTRY Version 2\n;; Managed by sro-runtime\n\n".to_string());
    let updated = upsert_registry_section_values(
        &original,
        "[System\\\\CurrentControlSet\\\\Control\\\\Nls\\\\CodePage]",
        &[
            ("ACP", "1254"),
            ("MACCP", "10081"),
            ("OEMCP", "857"),
        ],
    );

    if updated == original && system_reg_path.exists() {
        return Ok(false);
    }

    fs::write(system_reg_path, updated)?;
    Ok(true)
}

/// Selects the best available UI font pair `(tahoma_fallback, arial_fallback)`
/// based on the font files actually present in `fonts_dir`.
/// Uses native `Tahoma` only when genuine Microsoft `tahoma.ttf` (>= 200 KB) is present;
/// avoids Wine's 144 KB open-source `tahoma.ttf` stub by preferring crisp `Arial` instead.
pub fn select_turkish_font_fallbacks(fonts_dir: &Path) -> (&'static str, &'static str) {
    let has_file = |name: &str| {
        let p = fonts_dir.join(name);
        p.exists() || is_symlink(&p)
    };
    let has_genuine_tahoma = fs::metadata(fonts_dir.join("tahoma.ttf"))
        .is_ok_and(|m| m.is_file() && m.len() >= 200_000);
    let has_arial = has_file("arial.ttf");
    let has_dejavu = has_file("DejaVuSans.ttf");
    let has_liberation = has_file("LiberationSans-Regular.ttf");
    let has_noto = has_file("NotoSans-Regular.ttf");

    let primary_sans = if has_genuine_tahoma {
        "Tahoma"
    } else if has_arial {
        "Arial"
    } else if has_dejavu {
        "DejaVu Sans"
    } else if has_liberation {
        "Liberation Sans"
    } else if has_noto {
        "Noto Sans"
    } else {
        "DejaVu Sans"
    };

    let arial_fallback = if has_arial {
        "Arial"
    } else if has_liberation {
        "Liberation Sans"
    } else {
        primary_sans
    };

    (primary_sans, arial_fallback)
}

/// Idempotently writes Windows `FontSubstitutes` mappings (including Turkish charset `162`)
/// into `system.reg` for crisp UI/chat text.
pub fn apply_font_substitutes_to_system_reg(
    system_reg_path: &Path,
    fonts_dir: &Path,
) -> Result<bool, RuntimeError> {
    if let Some(parent) = system_reg_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let (primary_sans, arial_fallback) = select_turkish_font_fallbacks(fonts_dir);
    let original = fs::read_to_string(system_reg_path)
        .unwrap_or_else(|_| "WINE REGISTRY Version 2\n;; Managed by sro-runtime\n\n".to_string());
    let updated = upsert_registry_section_values(
        &original,
        "[Software\\\\Microsoft\\\\Windows NT\\\\CurrentVersion\\\\FontSubstitutes]",
        &[
            ("Arial", arial_fallback),
            ("Arial,162", arial_fallback),
            ("MS Sans Serif", primary_sans),
            ("MS Sans Serif,162", primary_sans),
            ("MS Shell Dlg", primary_sans),
            ("MS Shell Dlg 2", primary_sans),
            ("Tahoma", primary_sans),
            ("Tahoma,162", primary_sans),
        ],
    );

    if updated == original && system_reg_path.exists() {
        return Ok(false);
    }

    fs::write(system_reg_path, updated)?;
    Ok(true)
}

/// Detects the active desktop resolution via `SRO_DESKTOP_RESOLUTION`, `xrandr --current`, or DRM sysfs.
pub fn detect_desktop_resolution(env: &BTreeMap<String, String>) -> Option<(u32, u32)> {
    if let Some(raw) = env.get("SRO_DESKTOP_RESOLUTION").filter(|v| !v.trim().is_empty()) {
        if let Some(res) = parse_resolution_pair(raw) {
            return Some(res);
        }
    }

    if let Ok(output) = Command::new("xrandr").arg("--current").output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(res) = parse_xrandr_current_resolution(&stdout) {
                return Some(res);
            }
        }
    }

    read_drm_primary_mode(Path::new("/sys/class/drm"))
}

/// Parses active resolution from `xrandr --current` output (e.g. `current 1920 x 1080` or `1920x1080 ... *`).
pub fn parse_xrandr_current_resolution(output: &str) -> Option<(u32, u32)> {
    for line in output.lines() {
        if line.contains('*') {
            if let Some(first_token) = line.split_whitespace().next() {
                if let Some(res) = parse_resolution_pair(first_token) {
                    return Some(res);
                }
            }
        }
    }
    for line in output.lines() {
        if let Some(idx) = line.find("current ") {
            let rest = &line[idx + "current ".len()..];
            let chunk = rest.split(',').next().unwrap_or(rest).trim();
            if let Some((w_str, h_str)) = chunk.split_once('x') {
                if let (Ok(w), Ok(h)) = (w_str.trim().parse::<u32>(), h_str.trim().parse::<u32>()) {
                    if (640..=7680).contains(&w) && (480..=4320).contains(&h) {
                        return Some((w, h));
                    }
                }
            }
        }
    }
    None
}

fn parse_resolution_pair(raw: &str) -> Option<(u32, u32)> {
    let (w_str, h_str) = raw.trim().split_once(['x', 'X'])?;
    let w = w_str.trim().parse::<u32>().ok()?;
    let h = h_str.trim().parse::<u32>().ok()?;
    if (640..=7680).contains(&w) && (480..=4320).contains(&h) {
        Some((w, h))
    } else {
        None
    }
}

fn read_drm_primary_mode(drm_dir: &Path) -> Option<(u32, u32)> {
    let entries = fs::read_dir(drm_dir).ok()?;
    for entry in entries.flatten() {
        let modes_path = entry.path().join("modes");
        if let Ok(content) = fs::read_to_string(modes_path) {
            if let Some(first_line) = content.lines().next() {
                if let Some(res) = parse_resolution_pair(first_line) {
                    return Some(res);
                }
            }
        }
    }
    None
}

/// Disables X11 fullscreen keyboard grabs in Wine's `user.reg` and toggles window decorations
/// (`Decorated=N` for borderless windowed mode when game resolution matches desktop resolution).
pub fn apply_x11_driver_safety_to_user_reg(
    user_reg_path: &Path,
    borderless: bool,
) -> Result<bool, RuntimeError> {
    if let Some(parent) = user_reg_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let original = fs::read_to_string(user_reg_path)
        .unwrap_or_else(|_| "WINE REGISTRY Version 2\n;; Managed by sro-runtime\n\n".to_string());
    let decorated = if borderless { "N" } else { "Y" };
    let step1 = upsert_registry_section_values(
        &original,
        "[Software\\\\Wine\\\\X11 Driver]",
        &[
            ("Decorated", decorated),
            ("GrabFullscreen", "N"),
            ("Managed", "Y"),
        ],
    );
    // Use black backdrop instead of default white so swapchain teardown never flashes white.
    let updated = upsert_registry_section_values(
        &step1,
        "[Control Panel\\\\Colors]",
        &[("AppWorkSpace", "0 0 0"), ("Background", "0 0 0")],
    );

    if updated == original && user_reg_path.exists() {
        return Ok(false);
    }

    fs::write(user_reg_path, updated)?;
    Ok(true)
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
                let lower_key = key.to_ascii_lowercase();
                if REMOVED_DLL_OVERRIDES.contains(&lower_key.as_str()) {
                    continue;
                }
                existing_keys.insert(lower_key, raw_val.to_string());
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
        let report = prepare_prefixes(&layout, &dxvk_cfg, &env, None, false, false).unwrap();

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
        let second = prepare_prefixes(&layout, &dxvk_cfg, &env, None, false, false).unwrap();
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
\"srchromium\"=\"\"\n\
\"custom\"=\"native\"\n\n\
[Software\\\\Wine\\\\Drivers] 1700000000\n\
\"Audio\"=\"pulse\"\n";

        let updated =
            upsert_dll_overrides_section(initial, &[("d3d9", "n,b"), ("d3dx9_43", "n,b")]);
        assert!(updated.contains("\"d3d9\"=\"builtin\""));
        assert!(updated.contains("\"custom\"=\"native\""));
        assert!(updated.contains("\"d3dx9_43\"=\"native,builtin\""));
        assert!(!updated.contains("\"srchromium\""));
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

    #[test]
    fn parses_cpuinfo_and_normalizes_system_reg_hardware_identity_idempotently() {
        let cpuinfo = "processor\t: 0\nvendor_id\t: GenuineIntel\nmodel name\t: Example CPU @ 3.00GHz\n";
        let cpu = parse_cpuinfo_model_name(cpuinfo).unwrap();
        assert_eq!(cpu, "Example CPU @ 3.00GHz");

        let hw = HostHardwareIdentity {
            cpu_model: cpu,
            bios_version: "ExampleVendor - 2.0.0".to_string(),
            bios_date: "05/01/2024".to_string(),
            video_bios_version: "AMD".to_string(),
            sys_vendor: Some("ExampleVendor".to_string()),
            product_name: Some("ExampleModel".to_string()),
            board_vendor: Some("ExampleBoardVendor".to_string()),
            board_name: Some("ExampleBoard".to_string()),
        };

        let root = create_temp_dir("hw_identity");
        let sys_reg = root.join("system.reg");
        fs::write(
            &sys_reg,
            "WINE REGISTRY Version 2\n#arch=win64\n\n\
[Hardware\\\\Description\\\\System] 1700000000\n\
\"Identifier\"=\"Wine\"\n\
\"KeepMe\"=\"yes\"\n\n\
[Software\\\\Other] 1700000000\n\
\"Foo\"=\"Bar\"\n",
        )
        .unwrap();

        assert!(apply_hardware_identity_to_system_reg(&sys_reg, &hw).unwrap());
        let text = fs::read_to_string(&sys_reg).unwrap();
        assert!(text.contains("\"Identifier\"=\"AT/AT COMPATIBLE\""));
        assert!(text.contains("\"SystemBiosVersion\"=\"ExampleVendor - 2.0.0\""));
        assert!(text.contains("\"SystemBiosDate\"=\"05/01/2024\""));
        assert!(text.contains("\"VideoBiosVersion\"=\"AMD\""));
        assert!(text.contains("\"KeepMe\"=\"yes\""));
        assert!(text.contains("[HARDWARE\\\\DESCRIPTION\\\\System\\\\CentralProcessor\\\\0]"));
        assert!(text.contains("\"ProcessorNameString\"=\"Example CPU @ 3.00GHz\""));
        assert!(text.contains("[HARDWARE\\\\DESCRIPTION\\\\System\\\\BIOS]"));
        assert!(text.contains("\"SystemManufacturer\"=\"ExampleVendor\""));
        assert!(text.contains("[Software\\\\Other]"));

        // Second pass is strictly idempotent.
        assert!(!apply_hardware_identity_to_system_reg(&sys_reg, &hw).unwrap());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_silkcfg_resolution_and_writes_x11_grab_safety_to_user_reg() {
        let silkcfg: [u8; 23] = [
            0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
            0x00, 0x05, 0x00, 0x00, // 1280
            0x00, 0x04, 0x00, 0x00, // 1024
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
        ];
        assert_eq!(parse_silkcfg_resolution(&silkcfg), Some((1280, 1024)));
        assert_eq!(parse_silkcfg_resolution(&[0u8; 8]), None);

        let root = create_temp_dir("x11_safety");
        let user_reg = root.join("user.reg");
        assert!(apply_x11_driver_safety_to_user_reg(&user_reg, false).unwrap());
        let text = fs::read_to_string(&user_reg).unwrap();
        assert!(text.contains("[Software\\\\Wine\\\\X11 Driver]"));
        assert!(text.contains("\"GrabFullscreen\"=\"N\""));
        assert!(text.contains("\"Managed\"=\"Y\""));
        assert!(text.contains("\"Decorated\"=\"Y\""));
        assert!(!apply_x11_driver_safety_to_user_reg(&user_reg, false).unwrap());

        // Borderless mode switches Decorated to N when resolution matches desktop.
        assert!(apply_x11_driver_safety_to_user_reg(&user_reg, true).unwrap());
        let borderless_text = fs::read_to_string(&user_reg).unwrap();
        assert!(borderless_text.contains("\"Decorated\"=\"N\""));

        let xrandr = "Screen 0: minimum 8 x 8, current 1920 x 1080, maximum 32767 x 32767\n\
eDP-1 connected primary 1920x1080+0+0\n\
   1920x1080     60.00*+  144.00\n";
        assert_eq!(parse_xrandr_current_resolution(xrandr), Some((1920, 1080)));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn provisions_system_fonts_and_writes_font_substitutes() {
        let root = create_temp_dir("fonts");
        let src_fonts = root.join("share/fonts/truetype/dejavu");
        let dst_fonts = root.join("base-prefix/drive_c/windows/Fonts");
        let sys_reg = root.join("server/system.reg");
        fs::create_dir_all(&src_fonts).unwrap();
        fs::write(src_fonts.join("DejaVuSans.ttf"), b"ttf").unwrap();
        fs::write(src_fonts.join("LiberationSans-Regular.ttf"), b"ttf").unwrap();

        let count = provision_fonts_from_roots(&dst_fonts, &[root.join("share/fonts")]).unwrap();
        assert_eq!(count, 2);
        assert!(dst_fonts.join("DejaVuSans.ttf").exists());
        assert!(dst_fonts.join("LiberationSans-Regular.ttf").exists());

        assert!(apply_font_substitutes_to_system_reg(&sys_reg, &dst_fonts).unwrap());
        let text = fs::read_to_string(&sys_reg).unwrap();
        assert!(text.contains("[Software\\\\Microsoft\\\\Windows NT\\\\CurrentVersion\\\\FontSubstitutes]"));
        assert!(text.contains("\"Tahoma\"=\"DejaVu Sans\""));
        assert!(text.contains("\"Tahoma,162\"=\"DejaVu Sans\""));
        assert!(text.contains("\"Arial\"=\"Liberation Sans\""));
        assert!(text.contains("\"Arial,162\"=\"Liberation Sans\""));
        assert!(text.contains("\"MS Sans Serif\"=\"DejaVu Sans\""));
        assert!(!apply_font_substitutes_to_system_reg(&sys_reg, &dst_fonts).unwrap());

        // Fallback when only LiberationSans is present.
        let lib_only = root.join("lib_only_fonts");
        fs::create_dir_all(&lib_only).unwrap();
        fs::write(lib_only.join("LiberationSans-Regular.ttf"), b"ttf").unwrap();
        assert_eq!(
            select_turkish_font_fallbacks(&lib_only),
            ("Liberation Sans", "Liberation Sans")
        );

        // Genuine Tahoma (>= 200 KB) uses native Tahoma; small Wine stub (< 200 KB) falls back to Arial.
        let stub_tahoma = root.join("stub_tahoma_fonts");
        fs::create_dir_all(&stub_tahoma).unwrap();
        fs::write(stub_tahoma.join("tahoma.ttf"), vec![0u8; 144_000]).unwrap();
        fs::write(stub_tahoma.join("arial.ttf"), b"ttf").unwrap();
        assert_eq!(
            select_turkish_font_fallbacks(&stub_tahoma),
            ("Arial", "Arial")
        );

        let native_fonts = root.join("native_fonts");
        fs::create_dir_all(&native_fonts).unwrap();
        fs::write(native_fonts.join("tahoma.ttf"), vec![0u8; 380_000]).unwrap();
        fs::write(native_fonts.join("arial.ttf"), b"ttf").unwrap();
        assert_eq!(
            select_turkish_font_fallbacks(&native_fonts),
            ("Tahoma", "Arial")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn applies_turkish_cp1254_codepage_and_detects_locale() {
        assert!(has_turkish_utf8_locale("C\nen_US.utf8\ntr_TR.utf8\n"));
        assert!(has_turkish_utf8_locale("tr_TR.UTF-8\n"));
        assert!(!has_turkish_utf8_locale("C\nPOSIX\nen_US.utf8\n"));

        let root = create_temp_dir("cp1254");
        let sys_reg = root.join("system.reg");
        fs::write(
            &sys_reg,
            "WINE REGISTRY Version 2\n\n\
[SYSTEM\\\\CurrentControlSet\\\\Control\\\\Nls\\\\CodePage] 1700000000\n\
\"ACP\"=\"1252\"\n\
\"OEMCP\"=\"437\"\n",
        )
        .unwrap();

        assert!(apply_turkish_codepage_to_system_reg(&sys_reg).unwrap());
        let text = fs::read_to_string(&sys_reg).unwrap();
        assert!(text.contains("\"ACP\"=\"1254\""));
        assert!(text.contains("\"OEMCP\"=\"857\""));
        assert!(text.contains("\"MACCP\"=\"10081\""));
        assert!(!apply_turkish_codepage_to_system_reg(&sys_reg).unwrap());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn isolates_server_dotnet_directory_without_touching_base_prefix() {
        let root = create_temp_dir("dotnet_isolate");
        let base = root.join("base-prefix");
        let server = root.join("server-prefix");
        let base_dotnet = base.join("drive_c/windows/Microsoft.NET");
        fs::create_dir_all(&base_dotnet).unwrap();
        fs::write(base_dotnet.join("base-marker.txt"), b"immutable").unwrap();
        fs::create_dir_all(server.join("drive_c/windows")).unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(&base_dotnet, server.join("drive_c/windows/Microsoft.NET"))
            .unwrap();

        assert!(!is_server_dotnet48_installed(&server));
        assert!(isolate_server_dotnet_dir(&server).unwrap());
        assert!(!is_symlink(&server.join("drive_c/windows/Microsoft.NET")));
        assert!(server.join("drive_c/windows/Microsoft.NET").is_dir());
        assert!(base_dotnet.join("base-marker.txt").is_file());
        assert!(!isolate_server_dotnet_dir(&server).unwrap());

        fs::write(server.join("winetricks.log"), "corefonts\ndotnet48\n").unwrap();
        assert!(is_server_dotnet48_installed(&server));

        let _ = fs::remove_dir_all(&root);
    }
}
