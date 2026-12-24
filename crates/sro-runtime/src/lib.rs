pub mod dxvk;
pub mod gpu;
pub mod injector;
pub mod installer;
pub mod keyboard;
pub mod maxiguard;
pub mod prefix;
pub mod provisioner;
pub mod session;
pub mod splash;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::Result;
use sro_core::{
    analyze_target, detect_target, parse_wine_loaddll_errors, AnalysisReport, Component,
    LauncherConfig, TargetKind, TurkishKeyboardMode,
};
use thiserror::Error;
use tracing::{info, warn};

use crate::dxvk::{discover_dxvk_bundle, merge_dll_overrides, DxvkConfig, DEFAULT_DLL_OVERRIDES};
use crate::gpu::{build_gpu_env, detect_gpus, GpuReport};
use crate::injector::{
    build_injection_plan, build_injector_args, DirectClientRequest, InjectionPlan,
};
use crate::installer::{
    find_new_installed_game_exe, installer_watch_roots, record_installed_profile,
    snapshot_game_dirs,
};
use crate::keyboard::{
    apply_locale_and_keyboard_env, host_has_en_us_utf8_locale, is_turkish_primary_layout,
    query_host_xkb_layouts, XkbGroupGuard,
};
use crate::maxiguard::{apply_disk_env, detect_primary_host_disk};
use crate::prefix::{
    detect_desktop_resolution, host_has_turkish_utf8_locale, prepare_prefixes_with_progress,
    read_silkcfg_resolution, PrefixLayout, PrefixPrepReport,
};
use crate::provisioner::{
    ensure_dxvk, ensure_wine_runner, ProgressReporter, ProvisionPaths, ResolvedWine, WineSource,
};
use crate::session::{
    apply_session_and_resource_env, current_unix_secs, decide_session_bridge,
    dxvk_conf_path_for_mode, dxvk_config_for_mode, inspect_sessions, load_and_prune_sessions,
    normalize_virtual_desktop, parse_bool_env, register_session, resolve_wineserver_binary,
    sessions_dir_from_data_root, shutdown_wineserver_if_last_session, update_session_child_pid,
    SessionEnvContext, SessionRecord, SESSION_SCHEMA_VERSION,
};
use crate::splash::{SplashClient, SplashProgressReporter};

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("unsupported runtime argument: {0}")]
    UnsupportedArgument(String),

    #[error("missing value for argument: {0}")]
    MissingArgumentValue(&'static str),

    #[error("missing executable path for {0}")]
    MissingExecutablePath(&'static str),

    #[error("missing required environment variable: {0}")]
    MissingEnv(&'static str),

    #[error("refusing non-Silkroad target: {0}")]
    NonSilkroadTarget(PathBuf),

    #[error("system wine binary not found in PATH")]
    WineNotFound,

    #[error("could not locate Silkroad client executable (sro_client.exe / *Client.exe) in {0}")]
    ClientExecutableNotFound(PathBuf),

    #[error("sro-injector.exe not found; build target i686-pc-windows-gnu or set SRO_INJECTOR_PATH")]
    InjectorNotFound,

    #[error("invalid virtual desktop dimensions: {0} (expected WxH, minimum 320x240)")]
    InvalidVirtualDesktop(String),

    #[error("prefix initialization failed: {0}")]
    PrefixInit(String),

    #[error("provisioning error: {0}")]
    Provision(String),

    #[error("failed to execute Wine tool ({tool}): {source}")]
    WineToolFailed {
        tool: String,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to spawn game process ({wine}): {source}")]
    SpawnFailed {
        wine: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("game process exited with non-zero status: {0}")]
    GameExitedNonZero(i32),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Core(#[from] sro_core::CoreError),
}

/// Parsed command-line operation for `sro-runtime`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeCommand {
    Version,
    NoOp,
    ProvisionOnly {
        install_runner: bool,
        install_dxvk: bool,
        no_splash: bool,
    },
    Launch {
        target: PathBuf,
        args: Vec<OsString>,
        kind_override: Option<TargetKind>,
        dry_run: bool,
        prepare_only: bool,
        skip_prepare: bool,
        install_runner: bool,
        install_dxvk: bool,
        no_splash: bool,
        direct_client: bool,
        client_override: Option<PathBuf>,
        client_args: Option<String>,
        dll_overrides: Vec<PathBuf>,
        clientless: bool,
        windowed: bool,
        virtual_desktop: Option<String>,
        installer: bool,
        tr_kbd: Option<TurkishKeyboardMode>,
        runner_override: Option<String>,
    },
}

/// Optional launch controls for direct-client injection, clientless throttling, installer, and keyboard fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchOptions {
    pub direct_client: DirectClientRequest,
    pub clientless: bool,
    pub windowed: bool,
    pub virtual_desktop: Option<String>,
    pub prune_stale_sessions: bool,
    pub installer: bool,
    pub skip_prepare: bool,
    pub tr_kbd_mode: TurkishKeyboardMode,
    pub runner_override: Option<String>,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            direct_client: DirectClientRequest::default(),
            clientless: false,
            windowed: true,
            virtual_desktop: None,
            prune_stale_sessions: false,
            installer: false,
            skip_prepare: false,
            tr_kbd_mode: TurkishKeyboardMode::Auto,
            runner_override: None,
        }
    }
}

/// Complete launch specification prepared before mutating prefixes or spawning Wine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub kind: TargetKind,
    pub target: PathBuf,
    pub target_dir: PathBuf,
    pub args: Vec<OsString>,
    pub analysis: Option<AnalysisReport>,
    pub is_installer: bool,
    pub tr_kbd_mode: TurkishKeyboardMode,
    pub xkb_layouts: Vec<String>,
    pub wine: Option<ResolvedWine>,
    pub wineserver: Option<PathBuf>,
    pub gpu: GpuReport,
    pub dxvk_config: DxvkConfig,
    pub dxvk_conf_target_path: PathBuf,
    pub dxvk_bundle: Option<PathBuf>,
    pub layout: PrefixLayout,
    pub sessions_dir: PathBuf,
    pub pruned_sessions: usize,
    pub attached_session: Option<SessionRecord>,
    pub multi_session: bool,
    pub sync_inherited: bool,
    pub clientless: bool,
    pub windowed: bool,
    pub borderless: bool,
    pub silkcfg_resolution: Option<(u32, u32)>,
    pub desktop_resolution: Option<(u32, u32)>,
    pub virtual_desktop: Option<String>,
    pub injection: Option<InjectionPlan>,
    pub env: BTreeMap<String, String>,
}

impl LaunchPlan {
    /// Formats a deterministic, human-readable summary for `--dry-run` and `--prepare-only`.
    pub fn format_summary(&self, mode: &str, prep: Option<&PrefixPrepReport>) -> String {
        let mut lines = Vec::new();
        lines.push(format!("[{mode}] component={}", Component::Runtime.as_str()));
        lines.push(format!("target={}", self.target.display()));
        lines.push(format!("target_dir={}", self.target_dir.display()));
        lines.push(format!("kind={}", self.kind.as_str()));
        lines.push(format!("is_installer={}", self.is_installer));
        lines.push(format!("tr_kbd_mode={}", self.tr_kbd_mode.as_str()));
        if let Some(analysis) = &self.analysis {
            lines.push(format!("pe_arch={}", analysis.arch.as_str()));
            lines.push(format!("pe_guard={}", analysis.guard_summary()));
            lines.push(format!("pe_scan_ms={}", analysis.scan_duration_ms));
            lines.push(format!("pe_dlls_scanned={}", analysis.scanned_dll_count));
            lines.push(format!("pe_max_entropy={:.2}", analysis.max_entropy()));
            lines.push(format!("pe_safe_compat={}", analysis.profile.safe_full_compat));
        }
        lines.push(format!("args_count={}", self.args.len()));
        lines.push(format!(
            "wine={}",
            self.wine
                .as_ref()
                .map(|w| format!("{} (source={})", w.binary.display(), w.source.as_str()))
                .unwrap_or_else(|| "not-found (source=missing)".to_string())
        ));
        lines.push(format!("gpu_count={}", self.gpu.devices.len()));
        lines.push(format!("gpu_hybrid={}", self.gpu.is_hybrid));
        lines.push(format!(
            "vulkaninfo_available={}",
            self.gpu.vulkaninfo_available
        ));
        if let Some(selected) = &self.gpu.selected {
            lines.push(format!(
                "gpu_selected={} (vendor={} id=0x{:04x}:0x{:04x} type={} kernel_driver={} vulkan_name={})",
                selected.display_name(),
                selected.vendor.as_str(),
                selected.vendor.vendor_id(),
                selected.device_id,
                selected.device_type.as_str(),
                selected.kernel_driver.as_deref().unwrap_or("unknown"),
                selected.vulkan_device_name.as_deref().unwrap_or("none")
            ));
        } else {
            lines.push("gpu_selected=none".to_string());
        }
        lines.push(format!("sync_mode={}", self.gpu.sync_mode.as_str()));
        lines.push(format!("sync_inherited={}", self.sync_inherited));
        lines.push(format!("multi_session={}", self.multi_session));
        lines.push(format!("clientless={}", self.clientless));
        lines.push(format!("windowed={}", self.windowed));
        lines.push(format!("borderless={}", self.borderless));
        lines.push(format!(
            "silkcfg_resolution={}",
            self.silkcfg_resolution
                .map(|(w, h)| format!("{w}x{h}"))
                .unwrap_or_else(|| "none".to_string())
        ));
        lines.push(format!(
            "desktop_resolution={}",
            self.desktop_resolution
                .map(|(w, h)| format!("{w}x{h}"))
                .unwrap_or_else(|| "none".to_string())
        ));
        lines.push(format!(
            "virtual_desktop={}",
            self.virtual_desktop.as_deref().unwrap_or("none")
        ));
        lines.push(format!(
            "wineserver={}",
            self.wineserver
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "not-found".to_string())
        ));
        lines.push(format!("sessions_dir={}", self.sessions_dir.display()));
        lines.push(format!("pruned_sessions={}", self.pruned_sessions));
        if let Some(session) = &self.attached_session {
            lines.push(format!("attached_session_pid={}", session.pid));
            lines.push(format!(
                "attached_session_prefix={}",
                session.wineprefix.display()
            ));
        } else {
            lines.push("attached_session_pid=none".to_string());
        }
        if let Some(inj) = &self.injection {
            lines.push("direct_client=true".to_string());
            lines.push(format!(
                "injector_binary={}",
                inj.injector_binary
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "missing".to_string())
            ));
            lines.push(format!("client_exe={}", inj.client_exe.display()));
            lines.push(format!("client_args={}", inj.client_args));
            lines.push(format!(
                "guard_dlls={}",
                if inj.guard_dlls.is_empty() {
                    "none".to_string()
                } else {
                    inj.guard_dlls
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                }
            ));
        } else {
            lines.push("direct_client=false".to_string());
        }
        lines.push(format!("base_prefix={}", self.layout.base_prefix.display()));
        lines.push(format!(
            "server_prefix={}",
            self.layout.server_prefix.display()
        ));
        lines.push(format!("server_id={}", self.layout.server_id));
        lines.push(format!(
            "dxvk_bundle={}",
            self.dxvk_bundle
                .as_ref()
                .map(|p| format!("found ({})", p.display()))
                .unwrap_or_else(|| "missing".to_string())
        ));
        lines.push(format!(
            "dxvk_conf_path={}",
            self.dxvk_conf_target_path.display()
        ));

        if let Some(prep) = prep {
            lines.push(format!(
                "prep_base_initialized={}",
                prep.base_prefix_initialized
            ));
            lines.push(format!(
                "prep_dxvk_dlls_installed={}",
                prep.dxvk_dlls_installed
            ));
            lines.push(format!(
                "prep_winetricks_applied={}",
                if prep.winetricks_applied.is_empty() {
                    "none".to_string()
                } else {
                    prep.winetricks_applied.join(",")
                }
            ));
            lines.push(format!(
                "prep_server_prefix_created={}",
                prep.server_prefix_created
            ));
            lines.push(format!("prep_dxvk_conf_updated={}", prep.dxvk_conf_updated));
            lines.push(format!(
                "prep_registry_overrides_updated={}",
                prep.registry_overrides_updated
            ));
            lines.push(format!("prep_core_fonts={}/15", prep.core_fonts_present));
            lines.push(format!("prep_core_fonts_copied={}", prep.core_fonts_copied));
            lines.push(format!("prep_storage_pnp_updated={}", prep.storage_pnp_updated));
            lines.push(format!("prep_cleartype_updated={}", prep.cleartype_updated));
            if let Some(acpi) = &prep.acpi_status {
                lines.push(format!("prep_acpi={}", acpi.short_label()));
            }
            if let Some(disk) = &prep.disk_model {
                lines.push(format!("prep_disk={disk}"));
            }
        }

        lines.push("env:".to_string());
        for (key, value) in &self.env {
            lines.push(format!("  {key}={value}"));
        }

        lines.push("dxvk_conf:".to_string());
        for line in self.dxvk_config.render().lines() {
            lines.push(format!("  {line}"));
        }

        lines.join("\n")
    }
}

pub fn parse_args<I, S>(args: I) -> std::result::Result<RuntimeCommand, RuntimeError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().map(Into::into);
    let mut kind_override = None;
    let mut dry_run = false;
    let mut prepare_only = false;
    let mut skip_prepare = false;
    let mut install_runner = false;
    let mut install_dxvk = false;
    let mut no_splash = false;
    let mut direct_client = false;
    let mut client_override: Option<PathBuf> = None;
    let mut client_args: Option<String> = None;
    let mut dll_overrides: Vec<PathBuf> = Vec::new();
    let mut clientless = false;
    let mut windowed = true;
    let mut virtual_desktop: Option<String> = None;
    let mut installer = false;
    let mut tr_kbd: Option<TurkishKeyboardMode> = None;
    let mut runner_override: Option<String> = None;
    let mut target: Option<PathBuf> = None;
    let mut passthrough_args = Vec::new();

    while let Some(raw) = iter.next() {
        let raw_str = raw.to_str();
        if target.is_none() {
            if let Some(val) = raw_str.and_then(|s| s.strip_prefix("--client=")) {
                client_override = Some(PathBuf::from(val));
                direct_client = true;
                continue;
            }
            if let Some(val) = raw_str.and_then(|s| s.strip_prefix("--client-args=")) {
                client_args = Some(val.to_string());
                continue;
            }
            if let Some(val) = raw_str.and_then(|s| s.strip_prefix("--dll=")) {
                dll_overrides.push(PathBuf::from(val));
                direct_client = true;
                continue;
            }
            if let Some(val) = raw_str.and_then(|s| s.strip_prefix("--virtual-desktop=")) {
                virtual_desktop = Some(validate_virtual_desktop_arg(val)?);
                continue;
            }
            if let Some(val) = raw_str.and_then(|s| s.strip_prefix("--tr-kbd=")) {
                tr_kbd = Some(
                    TurkishKeyboardMode::parse(val)
                        .ok_or_else(|| RuntimeError::UnsupportedArgument(format!("--tr-kbd={val}")))?,
                );
                continue;
            }
            if let Some(val) = raw_str.and_then(|s| s.strip_prefix("--runner=")) {
                runner_override = Some(val.to_string());
                continue;
            }
        }

        match raw_str {
            Some("--version" | "-V") if target.is_none() => {
                return Ok(RuntimeCommand::Version);
            }
            Some("--dry-run") if target.is_none() => {
                dry_run = true;
            }
            Some("--prepare-only") if target.is_none() => {
                prepare_only = true;
            }
            Some("--skip-prepare") if target.is_none() => {
                skip_prepare = true;
            }
            Some("--install-runner") if target.is_none() => {
                install_runner = true;
            }
            Some("--install-dxvk") if target.is_none() => {
                install_dxvk = true;
            }
            Some("--provision") if target.is_none() => {
                install_runner = true;
                install_dxvk = true;
            }
            Some("--no-splash") if target.is_none() => {
                no_splash = true;
            }
            Some("--direct-client") if target.is_none() => {
                direct_client = true;
            }
            Some("--client") if target.is_none() => {
                let value = iter
                    .next()
                    .ok_or(RuntimeError::MissingArgumentValue("--client"))?;
                client_override = Some(PathBuf::from(value));
                direct_client = true;
            }
            Some("--client-args") if target.is_none() => {
                let value = iter
                    .next()
                    .ok_or(RuntimeError::MissingArgumentValue("--client-args"))?;
                client_args = Some(value.to_string_lossy().into_owned());
            }
            Some("--dll") if target.is_none() => {
                let value = iter
                    .next()
                    .ok_or(RuntimeError::MissingArgumentValue("--dll"))?;
                dll_overrides.push(PathBuf::from(value));
                direct_client = true;
            }
            Some("--clientless") if target.is_none() => {
                clientless = true;
            }
            Some("--windowed") if target.is_none() => {
                windowed = true;
            }
            Some("--fullscreen") if target.is_none() => {
                windowed = false;
            }
            Some("--virtual-desktop") if target.is_none() => {
                let value = iter
                    .next()
                    .ok_or(RuntimeError::MissingArgumentValue("--virtual-desktop"))?;
                virtual_desktop = Some(validate_virtual_desktop_arg(&value.to_string_lossy())?);
            }
            Some("--installer") if target.is_none() => {
                installer = true;
            }
            Some("--tr-kbd") if target.is_none() => {
                let value = iter
                    .next()
                    .ok_or(RuntimeError::MissingArgumentValue("--tr-kbd"))?;
                let s = value.to_string_lossy();
                tr_kbd = Some(
                    TurkishKeyboardMode::parse(&s)
                        .ok_or_else(|| RuntimeError::UnsupportedArgument(format!("--tr-kbd {s}")))?,
                );
            }
            Some("--runner") if target.is_none() => {
                let value = iter
                    .next()
                    .ok_or(RuntimeError::MissingArgumentValue("--runner"))?;
                runner_override = Some(value.to_string_lossy().into_owned());
            }
            Some("--kind") if target.is_none() => {
                let value = iter
                    .next()
                    .ok_or(RuntimeError::MissingArgumentValue("--kind"))?;
                let parsed = match value.to_str() {
                    Some("silkroad-client") => TargetKind::SilkroadClient,
                    Some("silkroad-bot") => TargetKind::SilkroadBot,
                    _ => {
                        return Err(RuntimeError::UnsupportedArgument(format!(
                            "--kind {}",
                            value.to_string_lossy()
                        )));
                    }
                };
                kind_override = Some(parsed);
            }
            Some("--") if target.is_none() => {
                let next_target = iter
                    .next()
                    .ok_or(RuntimeError::MissingExecutablePath("--"))?;
                target = Some(PathBuf::from(next_target));
                passthrough_args.extend(iter);
                break;
            }
            Some(flag) if flag.starts_with('-') && target.is_none() => {
                return Err(RuntimeError::UnsupportedArgument(flag.to_string()));
            }
            _ => {
                target = Some(PathBuf::from(raw));
                passthrough_args.extend(iter);
                break;
            }
        }
    }

    match target {
        Some(target) => Ok(RuntimeCommand::Launch {
            target,
            args: passthrough_args,
            kind_override,
            dry_run,
            prepare_only,
            skip_prepare,
            install_runner,
            install_dxvk,
            no_splash,
            direct_client,
            client_override,
            client_args,
            dll_overrides,
            clientless,
            windowed,
            virtual_desktop,
            installer,
            tr_kbd,
            runner_override,
        }),
        None if dry_run => Err(RuntimeError::MissingExecutablePath("--dry-run")),
        None if prepare_only => Err(RuntimeError::MissingExecutablePath("--prepare-only")),
        None if install_runner || install_dxvk => Ok(RuntimeCommand::ProvisionOnly {
            install_runner,
            install_dxvk,
            no_splash,
        }),
        None => Ok(RuntimeCommand::NoOp),
    }
}

fn validate_virtual_desktop_arg(raw: &str) -> Result<String, RuntimeError> {
    if raw.trim().eq_ignore_ascii_case("auto") {
        return Ok("auto".to_string());
    }
    normalize_virtual_desktop(raw)
        .ok_or_else(|| RuntimeError::InvalidVirtualDesktop(raw.to_string()))
}

fn resolve_virtual_desktop(
    raw: &str,
    silkcfg_resolution: Option<(u32, u32)>,
) -> Result<String, RuntimeError> {
    if raw.trim().eq_ignore_ascii_case("auto") {
        let (w, h) = silkcfg_resolution.unwrap_or((1280, 720));
        return Ok(format!("{w}x{h}"));
    }
    normalize_virtual_desktop(raw)
        .ok_or_else(|| RuntimeError::InvalidVirtualDesktop(raw.to_string()))
}

/// Builds a default `LaunchPlan` without direct-client injection or session pruning.
pub fn build_launch_plan(
    target: PathBuf,
    args: Vec<OsString>,
    kind_override: Option<TargetKind>,
    host_env: &BTreeMap<String, String>,
) -> Result<LaunchPlan, RuntimeError> {
    build_launch_plan_with_options(target, args, kind_override, host_env, &LaunchOptions::default())
}

/// Builds a full `LaunchPlan` including session bridging, clientless throttling, and DLL injection.
pub fn build_launch_plan_with_options(
    target: PathBuf,
    args: Vec<OsString>,
    kind_override: Option<TargetKind>,
    host_env: &BTreeMap<String, String>,
    options: &LaunchOptions,
) -> Result<LaunchPlan, RuntimeError> {
    let analysis = if target.exists() {
        Some(analyze_target(&target))
    } else {
        None
    };
    let is_installer = options.installer || analysis.as_ref().is_some_and(|a| a.is_installer);
    let kind = if is_installer && kind_override.is_none() {
        TargetKind::SilkroadClient
    } else {
        resolve_target_kind(&target, kind_override)?
    };
    let target_dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut gpu = detect_gpus();
    let base_dxvk_config = DxvkConfig::for_host();
    let mut layout = PrefixLayout::from_env_for_target(host_env, &target)?;
    let provision_paths = ProvisionPaths::from_data_root(layout.data_root.clone());
    let home_dir = host_env.get("HOME").map(PathBuf::from);
    let dxvk_bundle = discover_dxvk_bundle(host_env, home_dir.as_deref()).map(|b| b.root);
    let mut wine = resolve_preferred_wine(&provision_paths, host_env, options.runner_override.as_deref());
    let xkb_layouts = query_host_xkb_layouts();
    let tr_kbd_mode = host_env
        .get("SRO_TR_KEYBOARD_FIX")
        .and_then(|v| TurkishKeyboardMode::parse(v))
        .unwrap_or(options.tr_kbd_mode);

    let sessions_dir = sessions_dir_from_data_root(&layout.data_root);
    let session_snap = if options.prune_stale_sessions {
        load_and_prune_sessions(&sessions_dir)?
    } else {
        inspect_sessions(&sessions_dir)
    };
    let bridge = decide_session_bridge(kind, &target_dir, &layout.server_id, &session_snap.active);

    let mut wineserver = resolve_wineserver_binary(
        wine.as_ref().map(|w| w.binary.as_path()),
        host_env,
    );
    if let Some(attached) = &bridge.attached_session {
        layout.server_id = attached.server_id.clone();
        layout.server_prefix = attached.wineprefix.clone();
        layout.dxvk_conf_path = attached.wineprefix.join("dxvk.conf");
        layout.dxvk_cache_dir = attached.wineprefix.join("dxvk-cache");
        gpu.sync_mode = attached.sync_mode;

        if let Some(attached_wine) = &attached.wine_bin {
            if attached_wine.is_file() {
                let source = if attached_wine.starts_with(provision_paths.runners_dir()) {
                    WineSource::Managed
                } else {
                    WineSource::System
                };
                wine = Some(ResolvedWine {
                    binary: attached_wine.clone(),
                    source,
                    root: None,
                });
            }
        }
        if attached.wineserver.is_some() {
            wineserver = attached.wineserver.clone();
        }
    }

    let clientless = options.clientless || parse_bool_env(host_env, "SRO_CLIENTLESS");
    let windowed = options.windowed && !parse_bool_env(host_env, "SRO_FULLSCREEN");
    let silkcfg_resolution = if kind == TargetKind::SilkroadClient {
        read_silkcfg_resolution(&target_dir)
    } else {
        None
    };
    let desktop_resolution = if kind == TargetKind::SilkroadClient {
        detect_desktop_resolution(host_env)
    } else {
        None
    };
    let borderless = windowed
        && silkcfg_resolution.is_some()
        && silkcfg_resolution == desktop_resolution;
    let virtual_desktop = match &options.virtual_desktop {
        Some(v) => Some(resolve_virtual_desktop(v, silkcfg_resolution)?),
        None => host_env
            .get("SRO_VIRTUAL_DESKTOP")
            .filter(|v| !v.trim().is_empty())
            .map(|v| resolve_virtual_desktop(v, silkcfg_resolution))
            .transpose()?,
    };

    let mut dxvk_config =
        dxvk_config_for_mode(&base_dxvk_config, clientless, bridge.multi_session, kind);
    dxvk_config.d3d9_force_windowed = windowed;
    let dxvk_conf_target_path = dxvk_conf_path_for_mode(
        &layout.server_prefix,
        &layout.dxvk_conf_path,
        clientless,
        bridge.multi_session,
        kind,
    );

    let mut env = assemble_launch_env(&gpu, &layout, host_env);
    apply_locale_and_keyboard_env(
        &mut env,
        host_env,
        tr_kbd_mode,
        host_has_turkish_utf8_locale(),
        host_has_en_us_utf8_locale(),
        is_turkish_primary_layout(&xkb_layouts),
    );
    if let Some(disk) = detect_primary_host_disk() {
        apply_disk_env(&mut env, host_env, &disk);
    }
    if let Some(report) = &analysis {
        if !report.profile.recommended_overrides.is_empty() {
            let extra: Vec<(&str, &str)> = report
                .profile
                .recommended_overrides
                .iter()
                .map(|s| (s.as_str(), "n,b"))
                .collect();
            let existing = env.get("WINEDLLOVERRIDES").map(String::as_str);
            env.insert(
                "WINEDLLOVERRIDES".to_string(),
                merge_dll_overrides(existing, &extra),
            );
        }
    }
    apply_session_and_resource_env(
        &mut env,
        host_env,
        &SessionEnvContext {
            kind,
            attached_session: bridge.attached_session.as_ref(),
            wineserver: wineserver.as_deref(),
            clientless,
            multi_session: bridge.multi_session,
            dxvk_conf_target_path: &dxvk_conf_target_path,
        },
    );

    let injection = if is_installer {
        None
    } else {
        build_injection_plan(
            kind,
            &target,
            &target_dir,
            &layout.data_root,
            &options.direct_client,
            host_env,
        )?
    };

    Ok(LaunchPlan {
        kind,
        target,
        target_dir,
        args,
        analysis,
        is_installer,
        tr_kbd_mode,
        xkb_layouts,
        wine,
        wineserver,
        gpu,
        dxvk_config,
        dxvk_conf_target_path,
        dxvk_bundle,
        layout,
        sessions_dir,
        pruned_sessions: session_snap.pruned_count,
        attached_session: bridge.attached_session,
        multi_session: bridge.multi_session,
        sync_inherited: bridge.sync_inherited,
        clientless,
        windowed,
        borderless,
        silkcfg_resolution,
        desktop_resolution,
        virtual_desktop,
        injection,
        env,
    })
}

/// Lists available Wine runner directory names under `<data_root>/runners/` plus `"System"` if present.
pub fn list_available_runners(host_env: &BTreeMap<String, String>) -> Vec<String> {
    let mut out = vec!["Auto".to_string()];
    if let Ok(paths) = ProvisionPaths::from_env(host_env) {
        if let Ok(entries) = std::fs::read_dir(paths.runners_dir()) {
            let mut names: Vec<String> = entries
                .flatten()
                .filter(|e| e.path().join("bin/wine").is_file())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            out.extend(names);
        }
    }
    if crate::prefix::resolve_binary("wine", host_env).is_some() {
        out.push("System".to_string());
    }
    out
}

fn resolve_preferred_wine(
    provision_paths: &ProvisionPaths,
    host_env: &BTreeMap<String, String>,
    runner_override: Option<&str>,
) -> Option<ResolvedWine> {
    let req = runner_override
        .or_else(|| host_env.get("SRO_RUNNER").map(String::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
    if let Some(name) = req {
        if name.eq_ignore_ascii_case("system") {
            return crate::prefix::resolve_binary("wine", host_env).map(|binary| ResolvedWine {
                binary,
                source: WineSource::System,
                root: None,
            });
        }
        let custom_root = provision_paths.runners_dir().join(name);
        let custom_bin = custom_root.join("bin/wine");
        if custom_bin.is_file() {
            return Some(ResolvedWine {
                binary: custom_bin,
                source: WineSource::Managed,
                root: Some(custom_root),
            });
        }
    }
    crate::provisioner::resolve_wine_runner(provision_paths, host_env)
}

fn resolve_target_kind(
    target: &Path,
    kind_override: Option<TargetKind>,
) -> Result<TargetKind, RuntimeError> {
    if let Some(kind) = kind_override {
        return Ok(kind);
    }

    let detection = detect_target(target);
    match detection.kind {
        TargetKind::SilkroadClient | TargetKind::SilkroadBot => Ok(detection.kind),
        TargetKind::OtherWindowsApp => Err(RuntimeError::NonSilkroadTarget(target.to_path_buf())),
    }
}

/// Combines GPU/sync environment variables, DXVK paths, prefix path, and merged DLL overrides.
pub fn assemble_launch_env(
    gpu: &GpuReport,
    layout: &PrefixLayout,
    host_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut env = build_gpu_env(gpu, host_env);

    env.insert(
        "WINEPREFIX".to_string(),
        layout.server_prefix.to_string_lossy().into_owned(),
    );
    env.insert("WINEDLLOVERRIDES".to_string(), {
        let existing = host_env.get("WINEDLLOVERRIDES").map(String::as_str);
        merge_dll_overrides(existing, DEFAULT_DLL_OVERRIDES)
    });
    env.insert(
        "DXVK_CONFIG_FILE".to_string(),
        host_env
            .get("DXVK_CONFIG_FILE")
            .cloned()
            .unwrap_or_else(|| layout.dxvk_conf_path.to_string_lossy().into_owned()),
    );
    env.insert(
        "DXVK_STATE_CACHE_PATH".to_string(),
        host_env
            .get("DXVK_STATE_CACHE_PATH")
            .cloned()
            .unwrap_or_else(|| layout.dxvk_cache_dir.to_string_lossy().into_owned()),
    );
    env.insert(
        "DXVK_LOG_PATH".to_string(),
        host_env
            .get("DXVK_LOG_PATH")
            .cloned()
            .unwrap_or_else(|| "none".to_string()),
    );
    env.insert(
        "DXVK_LOG_LEVEL".to_string(),
        host_env
            .get("DXVK_LOG_LEVEL")
            .cloned()
            .unwrap_or_else(|| "none".to_string()),
    );
    env.insert(
        "WINEDEBUG".to_string(),
        host_env
            .get("WINEDEBUG")
            .cloned()
            .unwrap_or_else(|| "-all".to_string()),
    );
    env.insert("WINE_LARGE_ADDRESS_AWARE".to_string(), "1".to_string());
    env.insert(
        "WINE_HIDE_EXPORTS".to_string(),
        host_env
            .get("WINE_HIDE_EXPORTS")
            .cloned()
            .unwrap_or_else(|| "1".to_string()),
    );
    env.insert(
        "STAGING_SHARED_MEMORY".to_string(),
        host_env
            .get("STAGING_SHARED_MEMORY")
            .cloned()
            .unwrap_or_else(|| "1".to_string()),
    );

    if let Some(hud) = host_env.get("DXVK_HUD") {
        env.insert("DXVK_HUD".to_string(), hud.clone());
    }
    if let Some(fps) = host_env.get("DXVK_FRAME_RATE") {
        env.insert("DXVK_FRAME_RATE".to_string(), fps.clone());
    }

    apply_turkish_locale_env(&mut env, host_env, host_has_turkish_utf8_locale());

    env
}

/// Configures `LC_ALL`/`LANG` for Turkish CP1254 rendering only when `tr_TR.UTF-8` exists on host
/// (or when `SRO_LOCALE` is explicitly set); preserves host locale otherwise.
pub fn apply_turkish_locale_env(
    env: &mut BTreeMap<String, String>,
    host_env: &BTreeMap<String, String>,
    turkish_locale_available: bool,
) {
    if let Some(explicit) = host_env.get("SRO_LOCALE").filter(|v| !v.trim().is_empty()) {
        env.insert("LC_ALL".to_string(), explicit.clone());
        env.insert("LANG".to_string(), explicit.clone());
        return;
    }

    if turkish_locale_available {
        env.insert("LC_ALL".to_string(), "tr_TR.UTF-8".to_string());
        env.insert("LANG".to_string(), "tr_TR.UTF-8".to_string());
    }
}

/// Detects the `SRChromium.dll` Vulkan `apiVersion == 0` crash signature in launcher stderr/log output.
pub fn is_srchromium_vulkan_error(log_text: &str) -> bool {
    let lower = log_text.to_ascii_lowercase();
    if lower.contains("apiversion has value of 0") {
        return true;
    }
    if lower.contains("srchromium")
        && (lower.contains("vulkan") || lower.contains("vkinstance") || lower.contains("apiversion"))
    {
        return true;
    }
    lower.contains("vkinstancecreateinfo")
        && lower.contains("apiversion")
        && lower.contains('0')
}

/// Decides whether a failed/crashed `Silkroad.exe` launcher run should trigger a one-shot
/// automatic fallback to `--direct-client` (`sro-injector.exe`).
pub fn should_fallback_to_direct_client(
    kind: TargetKind,
    is_direct_client: bool,
    already_fell_back: bool,
    log_text: &str,
) -> bool {
    kind == TargetKind::SilkroadClient
        && !is_direct_client
        && !already_fell_back
        && is_srchromium_vulkan_error(log_text)
}

/// Builds the final Wine command preserving target, injector, virtual desktop, and game arguments.
/// Applies `nice -n -5` scheduling priority on Unix when permitted, falling back silently otherwise.
pub fn build_game_command(plan: &LaunchPlan, wine_bin: &Path) -> Command {
    let mut cmd = Command::new(wine_bin);
    cmd.current_dir(&plan.target_dir);
    if let Some(res) = &plan.virtual_desktop {
        if plan.kind == TargetKind::SilkroadClient {
            cmd.arg("explorer");
            cmd.arg(format!("/desktop=SRO_Clientless,{res}"));
        }
    }
    if let Some(inj) = &plan.injection {
        if let Some(injector_bin) = &inj.injector_binary {
            cmd.arg(injector_bin);
            cmd.args(build_injector_args(inj));
        } else {
            cmd.arg(&plan.target);
            cmd.args(&plan.args);
        }
    } else {
        cmd.arg(&plan.target);
        cmd.args(&plan.args);
    }
    cmd.envs(&plan.env);
    apply_high_priority_hint(&mut cmd);
    cmd
}

#[cfg(unix)]
fn apply_high_priority_hint(cmd: &mut Command) {
    use std::ffi::c_int;
    use std::os::unix::process::CommandExt;

    extern "C" {
        fn setpriority(which: c_int, who: u32, prio: c_int) -> c_int;
    }

    const PRIO_PROCESS: c_int = 0;
    const TARGET_NICENESS: c_int = -5;

    // SAFETY: `setpriority(2)` is async-signal-safe; unprivileged `EPERM` is intentionally ignored.
    unsafe {
        cmd.pre_exec(|| {
            let _ = setpriority(PRIO_PROCESS, 0, TARGET_NICENESS);
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn apply_high_priority_hint(_cmd: &mut Command) {}

fn collect_host_env() -> BTreeMap<String, String> {
    std::env::vars_os()
        .filter_map(|(k, v)| {
            Some((k.into_string().ok()?, v.into_string().ok()?))
        })
        .collect()
}

pub fn run<I, S>(args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let command = parse_args(args)?;
    match command {
        RuntimeCommand::Version => {
            let banner = Component::Runtime.version_banner();
            info!(component = Component::Runtime.as_str(), "reporting version");
            Ok(banner)
        }
        RuntimeCommand::NoOp => {
            info!(
                component = Component::Runtime.as_str(),
                "sro-runtime ready; pass --dry-run, --prepare-only, --install-runner, --install-dxvk, or a Silkroad executable path"
            );
            Ok(Component::Runtime.version_banner())
        }
        RuntimeCommand::ProvisionOnly {
            install_runner,
            install_dxvk,
            no_splash,
        } => {
            let host_env = collect_host_env();
            let paths = ProvisionPaths::from_env(&host_env)?;
            let mut splash =
                SplashClient::maybe_spawn(&host_env, no_splash, "Silkroad Online", Some("Setup"));
            let mut lines = vec![format!("[provision] component={}", Component::Runtime.as_str())];

            if install_runner {
                let mut reporter = SplashProgressReporter::new(&mut splash);
                match ensure_wine_runner(&paths, &host_env, true, &mut reporter) {
                    Ok(wine) => {
                        lines.push(format!(
                            "wine={} (source={})",
                            wine.binary.display(),
                            wine.source.as_str()
                        ));
                    }
                    Err(err) => {
                        splash.fail(err.to_string());
                        return Err(err.into());
                    }
                }
            }
            if install_dxvk {
                let mut reporter = SplashProgressReporter::new(&mut splash);
                match ensure_dxvk(&paths, &host_env, true, &mut reporter) {
                    Ok(dxvk_dir) => {
                        lines.push(format!("dxvk_bundle=found ({})", dxvk_dir.display()));
                    }
                    Err(err) => {
                        splash.fail(err.to_string());
                        return Err(err.into());
                    }
                }
            }

            splash.finish(Some("Provisioning complete".to_string()));
            Ok(lines.join("\n"))
        }
        RuntimeCommand::Launch {
            target,
            args,
            kind_override,
            dry_run,
            prepare_only,
            skip_prepare,
            install_runner,
            install_dxvk,
            no_splash,
            direct_client,
            client_override,
            client_args,
            dll_overrides,
            clientless,
            windowed,
            virtual_desktop,
            installer,
            tr_kbd,
            runner_override,
        } => {
            let host_env = collect_host_env();
            let options = LaunchOptions {
                direct_client: DirectClientRequest {
                    enabled: direct_client,
                    client_override,
                    client_args,
                    dll_overrides,
                },
                clientless,
                windowed,
                virtual_desktop,
                prune_stale_sessions: !dry_run,
                installer,
                skip_prepare,
                tr_kbd_mode: tr_kbd.unwrap_or(TurkishKeyboardMode::Auto),
                runner_override,
            };
            run_launch_with_callback(
                target,
                args,
                kind_override,
                dry_run,
                prepare_only,
                install_runner,
                install_dxvk,
                no_splash,
                &host_env,
                options,
                &mut |_pct, _msg| {},
            )
        }
    }
}

/// Runs a full Silkroad launch pipeline while reporting live `0..=100` progress to a callback
/// (consumed by `sro-launcher`'s purple patch loading bar and `sro-splash` IPC).
#[allow(clippy::too_many_arguments)]
pub fn run_launch_with_callback(
    target: PathBuf,
    args: Vec<OsString>,
    kind_override: Option<TargetKind>,
    dry_run: bool,
    prepare_only: bool,
    install_runner: bool,
    install_dxvk: bool,
    no_splash: bool,
    host_env: &BTreeMap<String, String>,
    mut options: LaunchOptions,
    on_progress: &mut dyn FnMut(u8, &str),
) -> Result<String> {
    let mut already_fell_back = false;

    loop {
        on_progress(5, "Analyzing PE headers & guard DLLs...");
        let mut plan = build_launch_plan_with_options(
            target.clone(),
            args.clone(),
            kind_override,
            host_env,
            &options,
        )?;
        if let Some(a) = &plan.analysis {
            on_progress(
                10,
                &format!(
                    "PE/DLL scan done ({} DLLs, {} ms): {}",
                    a.scanned_dll_count,
                    a.scan_duration_ms,
                    a.guard_summary()
                ),
            );
        }

        info!(
            component = Component::Runtime.as_str(),
            target = %plan.target.display(),
            kind = plan.kind.as_str(),
            is_installer = plan.is_installer,
            hybrid = plan.gpu.is_hybrid,
            selected_gpu = %plan
                .gpu
                .selected
                .as_ref()
                .map(|g| g.display_name())
                .unwrap_or_else(|| "none".to_string()),
            server_prefix = %plan.layout.server_prefix.display(),
            attached_session = ?plan.attached_session.as_ref().map(|s| s.pid),
            direct_client = plan.injection.is_some(),
            clientless = plan.clientless,
            multi_session = plan.multi_session,
            already_fell_back,
            dry_run,
            prepare_only,
            "prepared Silkroad launch plan"
        );

        if dry_run {
            return Ok(plan.format_summary("dry-run", None));
        }

        let title = match plan.kind {
            TargetKind::SilkroadBot => "Silkroad Bot",
            _ if plan.is_installer => "Silkroad Setup",
            _ => "Silkroad Online",
        };
        let server_label = plan
            .target_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty() && s != ".");
        let mut splash = SplashClient::maybe_spawn(
            host_env,
            no_splash || already_fell_back,
            title,
            server_label.as_deref(),
        );

        let gpu_name = plan
            .gpu
            .selected
            .as_ref()
            .map(|g| g.display_name())
            .unwrap_or_else(|| "Default renderer".to_string());
        on_progress(15, &format!("GPU: {gpu_name} ({})", plan.gpu.sync_mode.as_str()));
        splash.progress(
            "gpu",
            Some(15),
            format!("GPU selected: {gpu_name}"),
            Some(format!("Sync: {}", plan.gpu.sync_mode.as_str())),
        );

        let provision_paths = ProvisionPaths::from_data_root(plan.layout.data_root.clone());

        let needs_custom_wine = plan
            .analysis
            .as_ref()
            .is_some_and(|a| a.profile.needs_anti_vm)
            && options.runner_override.is_none()
            && !host_env.contains_key("SRO_RUNNER")
            && !provision_paths
                .runners_dir()
                .join(crate::provisioner::CUSTOM_WINE_RUNNER_NAME)
                .join("bin/wine")
                .is_file();

        if install_runner || plan.wine.is_none() || needs_custom_wine {
            on_progress(25, "Checking portable Wine runner...");
            splash.progress(
                "wine",
                Some(25),
                "Checking portable Wine runner...",
                None,
            );
            let mut reporter = SplashProgressReporter::new(&mut splash);
            let resolved = match ensure_wine_runner(
                &provision_paths,
                host_env,
                install_runner || needs_custom_wine,
                &mut reporter,
            ) {
                Ok(r) => Some(r),
                Err(err) if !install_runner && plan.wine.is_some() => {
                    warn!(
                        error = %err,
                        "automatic wine-sro-custom download failed; continuing with existing Wine"
                    );
                    None
                }
                Err(err) => {
                    splash.fail(err.to_string());
                    return Err(err.into());
                }
            };
            if let Some(resolved) = resolved {
                if plan.attached_session.is_none() {
                    plan.wineserver = resolve_wineserver_binary(Some(&resolved.binary), host_env);
                    if let Some(ws) = &plan.wineserver {
                        if !host_env.contains_key("WINESERVER") {
                            plan.env.insert(
                                "WINESERVER".to_string(),
                                ws.to_string_lossy().into_owned(),
                            );
                        }
                    }
                }
                plan.wine = Some(resolved);
            }
        }

        if install_dxvk || plan.dxvk_bundle.is_none() {
            on_progress(42, "Checking DXVK Vulkan layer...");
            splash.progress("dxvk", Some(42), "Checking DXVK Vulkan layer...", None);
            let mut reporter = SplashProgressReporter::new(&mut splash);
            match ensure_dxvk(&provision_paths, host_env, install_dxvk, &mut reporter) {
                Ok(dir) => plan.dxvk_bundle = Some(dir),
                Err(err) if !install_dxvk => {
                    warn!(error = %err, "automatic DXVK provisioning failed; continuing without DXVK bundle");
                }
                Err(err) => {
                    splash.fail(err.to_string());
                    return Err(err.into());
                }
            }
        }

        let prep = if (plan.attached_session.is_some() && plan.kind == TargetKind::SilkroadBot)
            || (options.skip_prepare && !prepare_only && plan.layout.server_prefix.join("system.reg").is_file())
        {
            on_progress(80, "Joining active Silkroad wineserver session...");
            splash.progress(
                "session",
                Some(80),
                "Joining active Silkroad wineserver session...",
                Some(plan.layout.server_prefix.display().to_string()),
            );
            std::fs::create_dir_all(&plan.layout.dxvk_cache_dir)?;
            let dxvk_conf_updated = plan.dxvk_config.write_to(&plan.dxvk_conf_target_path)?;
            PrefixPrepReport {
                base_prefix_initialized: false,
                dxvk_bundle: plan.dxvk_bundle.clone(),
                dxvk_dlls_installed: 0,
                winetricks_applied: Vec::new(),
                server_prefix_created: false,
                dxvk_conf_updated,
                registry_overrides_updated: false,
                core_fonts_present: 0,
                core_fonts_copied: 0,
                storage_pnp_updated: false,
                cleartype_updated: false,
                acpi_status: None,
                disk_model: None,
            }
        } else {
            on_progress(55, "Preparing prefix, Core Fonts, ACPI & NVMe registry...");
            splash.progress(
                "prefix",
                Some(55),
                "Preparing Wine prefix, fonts & Anti-VM...",
                Some("d3d9=n,b · GPL · ClearType".to_string()),
            );
            let wine_bin_ref = plan.wine.as_ref().map(|w| w.binary.as_path());
            let mut forward_cb = ForwardCallbackReporter {
                splash: &mut splash,
                on_progress: &mut *on_progress,
            };
            let mut prep = match prepare_prefixes_with_progress(
                &plan.layout,
                &plan.dxvk_config,
                host_env,
                wine_bin_ref,
                !prepare_only,
                plan.borderless,
                plan.analysis.as_ref(),
                &mut forward_cb,
            ) {
                Ok(p) => p,
                Err(err) => {
                    splash.fail(err.to_string());
                    return Err(err.into());
                }
            };
            if plan.dxvk_conf_target_path != plan.layout.dxvk_conf_path {
                prep.dxvk_conf_updated |=
                    plan.dxvk_config.write_to(&plan.dxvk_conf_target_path)?;
            }
            prep
        };

        if prepare_only {
            on_progress(100, "Environment ready");
            splash.finish(Some("Environment ready".to_string()));
            return Ok(plan.format_summary("prepare-only", Some(&prep)));
        }

        if plan
            .injection
            .as_ref()
            .is_some_and(|inj| inj.injector_binary.is_none())
        {
            splash.fail(RuntimeError::InjectorNotFound.to_string());
            return Err(RuntimeError::InjectorNotFound.into());
        }

        let wine_bin = match plan.wine.as_ref().map(|w| w.binary.as_path()) {
            Some(bin) => bin,
            None => {
                splash.fail(RuntimeError::WineNotFound.to_string());
                return Err(RuntimeError::WineNotFound.into());
            }
        };
        if plan.dxvk_bundle.is_none() {
            warn!("DXVK bundle not installed; Wine will fall back to builtin d3d9 if native d3d9.dll is absent");
        }

        let home_dir = host_env.get("HOME").map(PathBuf::from);
        let watch_roots = installer_watch_roots(&plan.layout.server_prefix, home_dir.as_deref());
        let pre_install_dirs = if plan.is_installer {
            on_progress(92, "Running installer in managed prefix...");
            snapshot_game_dirs(&watch_roots)
        } else {
            std::collections::BTreeSet::new()
        };

        let exe_label = plan
            .injection
            .as_ref()
            .and_then(|inj| inj.client_exe.file_name())
            .or_else(|| plan.target.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Silkroad.exe".to_string());
        on_progress(96, &format!("Launching {exe_label}..."));
        splash.progress(
            "launch",
            Some(96),
            format!("Launching {exe_label}..."),
            Some(format!("Wine: {}", wine_bin.display())),
        );

        let _xkb_guard = XkbGroupGuard::maybe_switch_to_us(plan.tr_kbd_mode, &plan.xkb_layouts);

        let mut session_record = SessionRecord {
            version: SESSION_SCHEMA_VERSION.to_string(),
            pid: std::process::id(),
            child_pid: None,
            kind: plan.kind,
            server_id: plan.layout.server_id.clone(),
            target: plan.target.clone(),
            target_dir: plan.target_dir.clone(),
            wineprefix: plan.layout.server_prefix.clone(),
            wineserver: plan.wineserver.clone(),
            wine_bin: Some(wine_bin.to_path_buf()),
            sync_mode: plan.gpu.sync_mode,
            winentsync: plan.env.get("WINENTSYNC").map(String::as_str) == Some("1"),
            winefsync: plan.env.get("WINEFSYNC").map(String::as_str) == Some("1"),
            wineesync: plan.env.get("WINEESYNC").map(String::as_str) == Some("1"),
            clientless: plan.clientless,
            started_at_secs: current_unix_secs(),
        };
        let mut session_guard = register_session(&plan.sessions_dir, &session_record)?;

        let is_client_exe = plan
            .target
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase())
            .is_some_and(|n| n.contains("client"));
        let monitor_stderr =
            plan.kind == TargetKind::SilkroadClient && !already_fell_back && !plan.is_installer;
        let monitor_srchromium = monitor_stderr && plan.injection.is_none() && !is_client_exe;
        let mut cmd = build_game_command(&plan, wine_bin);
        if monitor_stderr {
            cmd.stderr(Stdio::piped());
        }

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(source) => {
                session_guard.cleanup();
                let err = RuntimeError::SpawnFailed {
                    wine: wine_bin.to_path_buf(),
                    source,
                };
                splash.fail(err.to_string());
                return Err(err.into());
            }
        };
        let _ = update_session_child_pid(&session_guard, &mut session_record, child.id());

        let srchromium_detected = Arc::new(AtomicBool::new(false));
        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let stderr_handle = if monitor_stderr {
            child.stderr.take().map(|pipe| {
                let flag = Arc::clone(&srchromium_detected);
                let captured = Arc::clone(&stderr_buf);
                thread::spawn(move || {
                    let mut reader = BufReader::new(pipe);
                    let mut line = String::new();
                    let mut host_stderr = std::io::stderr();
                    while let Ok(n) = reader.read_line(&mut line) {
                        if n == 0 {
                            break;
                        }
                        if monitor_srchromium && is_srchromium_vulkan_error(&line) {
                            flag.store(true, Ordering::Relaxed);
                        }
                        if let Ok(mut buf) = captured.lock() {
                            if buf.len() < 64 * 1024 {
                                buf.push_str(&line);
                            }
                        }
                        let _ = host_stderr.write_all(line.as_bytes());
                        line.clear();
                    }
                })
            })
        } else {
            None
        };

        on_progress(100, &format!("Running {exe_label}"));
        splash.finish(Some("Game launched".to_string()));

        info!(
            pid = child.id(),
            target = %plan.target.display(),
            "launched game process; sleeping on waitpid (0% CPU)"
        );

        // Blocks inside kernel waitpid(2) with zero polling or background CPU usage.
        let launched_at = std::time::Instant::now();
        let status = child.wait()?;
        if let Some(handle) = stderr_handle {
            let _ = handle.join();
        }
        session_guard.cleanup();
        shutdown_wineserver_if_last_session(
            &plan.sessions_dir,
            &plan.layout.server_prefix,
            plan.wineserver.as_deref(),
            &plan.env,
        );

        if plan.is_installer && status.success() {
            if let Some(installed_exe) = find_new_installed_game_exe(&pre_install_dirs, &watch_roots)
            {
                if let Some(cfg_path) = LauncherConfig::default_path(host_env) {
                    let _ = record_installed_profile(&cfg_path, &installed_exe);
                }
                return Ok(format!(
                    "installer completed; profile saved: {}",
                    installed_exe.display()
                ));
            }
        }

        if let Ok(log_text) = stderr_buf.lock() {
            let missing = parse_wine_loaddll_errors(&log_text);
            for item in missing {
                if let Some(hint) = item.hint {
                    warn!(dll = %item.dll_name, hint, "missing runtime DLL reported by Wine");
                } else {
                    warn!(dll = %item.dll_name, "missing DLL reported by Wine");
                }
            }
        }

        if monitor_srchromium
            && srchromium_detected.load(Ordering::Relaxed)
            && !status.success()
            && launched_at.elapsed() < std::time::Duration::from_secs(20)
        {
            warn!(
                target = %plan.target.display(),
                "detected SRChromium.dll Vulkan apiVersion=0 crash; retrying once in --direct-client mode"
            );
            eprintln!(
                "[sro-runtime] SRChromium.dll Vulkan apiVersion=0 hatası tespit edildi; --direct-client (sro-injector.exe) moduna otomatik geçiliyor..."
            );
            already_fell_back = true;
            options.direct_client.enabled = true;
            continue;
        }

        if !status.success() {
            let code = status.code().unwrap_or(1);
            return Err(RuntimeError::GameExitedNonZero(code).into());
        }

        return Ok(format!("exited cleanly: {}", plan.target.display()));
    }
}

struct ForwardCallbackReporter<'a> {
    splash: &'a mut SplashClient,
    on_progress: &'a mut dyn FnMut(u8, &str),
}

impl ProgressReporter for ForwardCallbackReporter<'_> {
    fn report(&mut self, event: &crate::provisioner::ProvisionProgress) {
        let pct = event.percent.unwrap_or(55);
        (self.on_progress)(pct, &event.message);
        if self.splash.is_active() {
            self.splash.send(&crate::splash::provision_event_to_splash(event));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{GpuDevice, GpuDeviceType, GpuVendor, WineSyncMode};
    use std::ffi::OsStr;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn create_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sro_runtime_test_{nanos}_{label}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_version_dry_run_prepare_and_spaced_args() {
        assert_eq!(parse_args(["--version"]).unwrap(), RuntimeCommand::Version);
        assert_eq!(parse_args(["-V"]).unwrap(), RuntimeCommand::Version);

        let cmd = parse_args([
            "--dry-run",
            "--kind",
            "silkroad-client",
            "--",
            "/home/halil/Games/GoldenOnline/Golden Online/Silkroad.exe",
            "/0",
            "arg with spaces",
        ])
        .unwrap();
        assert_eq!(
            cmd,
            RuntimeCommand::Launch {
                target: PathBuf::from(
                    "/home/halil/Games/GoldenOnline/Golden Online/Silkroad.exe"
                ),
                args: vec![OsString::from("/0"), OsString::from("arg with spaces")],
                kind_override: Some(TargetKind::SilkroadClient),
                dry_run: true,
                prepare_only: false,
                skip_prepare: false,
                install_runner: false,
                install_dxvk: false,
                no_splash: false,
                direct_client: false,
                client_override: None,
                client_args: None,
                dll_overrides: Vec::new(),
                clientless: false,
                windowed: true,
                virtual_desktop: None,
                installer: false,
                tr_kbd: None,
                runner_override: None,
            }
        );

        let direct = parse_args([
            "--direct-client",
            "--client-args",
            "0 /22 1 0",
            "--dll",
            "/games/sro/MaxiGuard.dll",
            "--dll=/games/sro/CustomGuard.dll",
            "--clientless",
            "--windowed",
            "--virtual-desktop",
            "640x480",
            "/games/sro/Silkroad.exe",
        ])
        .unwrap();
        assert_eq!(
            direct,
            RuntimeCommand::Launch {
                target: PathBuf::from("/games/sro/Silkroad.exe"),
                args: Vec::new(),
                kind_override: None,
                dry_run: false,
                prepare_only: false,
                skip_prepare: false,
                install_runner: false,
                install_dxvk: false,
                no_splash: false,
                direct_client: true,
                client_override: None,
                client_args: Some("0 /22 1 0".to_string()),
                dll_overrides: vec![
                    PathBuf::from("/games/sro/MaxiGuard.dll"),
                    PathBuf::from("/games/sro/CustomGuard.dll"),
                ],
                clientless: true,
                windowed: true,
                virtual_desktop: Some("640x480".to_string()),
                installer: false,
                tr_kbd: None,
                runner_override: None,
            }
        );

        let prep = parse_args(["--prepare-only", "--no-splash", "/games/sro/Silkroad.exe"]).unwrap();
        assert!(matches!(
            prep,
            RuntimeCommand::Launch {
                prepare_only: true,
                dry_run: false,
                no_splash: true,
                ..
            }
        ));

        assert_eq!(
            parse_args(["--install-dxvk"]).unwrap(),
            RuntimeCommand::ProvisionOnly {
                install_runner: false,
                install_dxvk: true,
                no_splash: false,
            }
        );
        assert_eq!(
            parse_args(["--install-runner", "--no-splash"]).unwrap(),
            RuntimeCommand::ProvisionOnly {
                install_runner: true,
                install_dxvk: false,
                no_splash: true,
            }
        );
    }

    #[test]
    fn rejects_unknown_argument_and_invalid_kind() {
        let err = parse_args(["--bad"]).unwrap_err();
        assert_eq!(err.to_string(), "unsupported runtime argument: --bad");
        assert!(matches!(
            parse_args(["--kind", "notepad", "a.exe"]).unwrap_err(),
            RuntimeError::UnsupportedArgument(_)
        ));
    }

    #[test]
    fn run_returns_runtime_banner() {
        let output = run(["--version"]).unwrap();
        assert!(output.starts_with("sro-runtime "));
    }

    #[test]
    fn refuses_non_silkroad_target_without_override() {
        let root = create_temp_dir("ordinary");
        let notepad = root.join("notepad.exe");
        fs::write(&notepad, b"stub").unwrap();

        let err = build_launch_plan(notepad, Vec::new(), None, &BTreeMap::new()).unwrap_err();
        assert!(matches!(err, RuntimeError::NonSilkroadTarget(_)));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn assembles_complete_dxvk_and_wine_env_preserving_user_overrides() {
        let gpu = GpuReport {
            devices: vec![GpuDevice {
                vendor: GpuVendor::Nvidia,
                device_id: 0x1f99,
                device_type: GpuDeviceType::Discrete,
                vulkan_device_name: Some("NVIDIA GeForce GTX 1650".to_string()),
                driver_name: Some("NVIDIA".to_string()),
                kernel_driver: Some("nvidia".to_string()),
                pci_slot: Some("0000:01:00.0".to_string()),
                drm_card: Some("card2".to_string()),
                boot_vga: Some(false),
            }],
            selected: Some(GpuDevice {
                vendor: GpuVendor::Nvidia,
                device_id: 0x1f99,
                device_type: GpuDeviceType::Discrete,
                vulkan_device_name: Some("NVIDIA GeForce GTX 1650".to_string()),
                driver_name: Some("NVIDIA".to_string()),
                kernel_driver: Some("nvidia".to_string()),
                pci_slot: Some("0000:01:00.0".to_string()),
                drm_card: Some("card2".to_string()),
                boot_vga: Some(false),
            }),
            is_hybrid: false,
            sync_mode: WineSyncMode::Fsync,
            vulkaninfo_available: true,
        };
        let layout = PrefixLayout::from_data_root(
            PathBuf::from("/tmp/sro-data"),
            Path::new("/games/Golden Online/Silkroad.exe"),
        );
        let mut host_env = BTreeMap::new();
        host_env.insert("DXVK_HUD".to_string(), "devinfo,fps".to_string());
        host_env.insert("WINEDLLOVERRIDES".to_string(), "customguard=n,b".to_string());

        let env = assemble_launch_env(&gpu, &layout, &host_env);
        assert_eq!(env.get("DXVK_HUD").map(String::as_str), Some("devinfo,fps"));
        assert!(env
            .get("WINEDLLOVERRIDES")
            .unwrap()
            .starts_with("customguard=n,b;d3d9=n,b"));
        assert!(env
            .get("WINEDLLOVERRIDES")
            .unwrap()
            .contains("webview2loader=n,b"));
        assert!(!env
            .get("WINEDLLOVERRIDES")
            .unwrap()
            .contains("srchromium="));
        assert_eq!(
            env.get("DXVK_CONFIG_FILE").map(String::as_str),
            Some(layout.dxvk_conf_path.to_str().unwrap())
        );
        assert_eq!(
            env.get("WINEPREFIX").map(String::as_str),
            Some(layout.server_prefix.to_str().unwrap())
        );
        assert_eq!(
            env.get("WINE_LARGE_ADDRESS_AWARE").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            env.get("WINE_HIDE_EXPORTS").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            env.get("STAGING_SHARED_MEMORY").map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn build_game_command_sets_cwd_and_preserves_spaced_paths() {
        let gpu = GpuReport {
            devices: Vec::new(),
            selected: None,
            is_hybrid: false,
            sync_mode: WineSyncMode::Fsync,
            vulkaninfo_available: false,
        };
        let layout = PrefixLayout::from_data_root(
            PathBuf::from("/tmp/sro-data"),
            Path::new("/games/Golden Online/Silkroad.exe"),
        );
        let plan = LaunchPlan {
            kind: TargetKind::SilkroadClient,
            target: PathBuf::from("/games/Golden Online/Silkroad.exe"),
            target_dir: PathBuf::from("/games/Golden Online"),
            args: vec![OsString::from("/0"), OsString::from("two words")],
            analysis: None,
            is_installer: false,
            tr_kbd_mode: TurkishKeyboardMode::Auto,
            xkb_layouts: Vec::new(),
            wine: Some(ResolvedWine {
                binary: PathBuf::from("/usr/bin/wine"),
                source: crate::provisioner::WineSource::System,
                root: None,
            }),
            wineserver: Some(PathBuf::from("/usr/bin/wineserver")),
            gpu,
            dxvk_config: DxvkConfig::for_cpu_cores(4),
            dxvk_conf_target_path: PathBuf::from("/tmp/sro-data/prefixes/golden/dxvk.conf"),
            dxvk_bundle: None,
            layout,
            sessions_dir: PathBuf::from("/tmp/sro-data/sessions"),
            pruned_sessions: 0,
            attached_session: None,
            multi_session: false,
            sync_inherited: false,
            clientless: false,
            windowed: true,
            borderless: false,
            silkcfg_resolution: None,
            desktop_resolution: None,
            virtual_desktop: None,
            injection: None,
            env: BTreeMap::new(),
        };

        let cmd = build_game_command(&plan, Path::new("/usr/bin/wine"));
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/games/Golden Online")));
        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(
            args,
            vec![
                OsStr::new("/games/Golden Online/Silkroad.exe"),
                OsStr::new("/0"),
                OsStr::new("two words"),
            ]
        );
    }

    #[test]
    fn direct_client_plan_and_command_invoke_sro_injector_with_guard_dlls() {
        let root = create_temp_dir("direct_client");
        let game_dir = root.join("Golden Online");
        let data_dir = root.join("xdg");
        fs::create_dir_all(&game_dir).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        let launcher = game_dir.join("Silkroad.exe");
        let client = game_dir.join("GoldenClient.exe");
        let guard = game_dir.join("MaxiGuard.dll");
        let injector_bin = root.join("sro-injector.exe");
        fs::write(&launcher, b"stub").unwrap();
        fs::write(&client, b"stub").unwrap();
        let mut pe32_dll = vec![0u8; 128];
        pe32_dll[0..2].copy_from_slice(b"MZ");
        pe32_dll[0x3C..0x40].copy_from_slice(&64u32.to_le_bytes());
        pe32_dll[64..68].copy_from_slice(b"PE\0\0");
        pe32_dll[68..70].copy_from_slice(&0x014Cu16.to_le_bytes());
        pe32_dll[84..86].copy_from_slice(&2u16.to_le_bytes());
        pe32_dll[86..88].copy_from_slice(&0x2000u16.to_le_bytes());
        pe32_dll[88..90].copy_from_slice(&0x010Bu16.to_le_bytes());
        fs::write(&guard, pe32_dll).unwrap();
        fs::write(game_dir.join("Media.pk2"), b"").unwrap();
        fs::write(game_dir.join("Data.pk2"), b"").unwrap();
        fs::write(&injector_bin, b"stub").unwrap();

        let mut env = BTreeMap::new();
        env.insert(
            "XDG_DATA_HOME".to_string(),
            data_dir.to_string_lossy().into_owned(),
        );
        env.insert(
            "SRO_INJECTOR_PATH".to_string(),
            injector_bin.to_string_lossy().into_owned(),
        );

        let options = LaunchOptions {
            direct_client: DirectClientRequest {
                enabled: true,
                ..Default::default()
            },
            clientless: true,
            windowed: true,
            virtual_desktop: Some("640x480".to_string()),
            prune_stale_sessions: false,
            ..Default::default()
        };
        let plan =
            build_launch_plan_with_options(launcher, Vec::new(), None, &env, &options).unwrap();

        assert!(plan.clientless);
        assert_eq!(plan.dxvk_config.num_compiler_threads, 1);
        assert_eq!(
            plan.env.get("DXVK_FRAME_RATE").map(String::as_str),
            Some("15")
        );
        let inj = plan.injection.as_ref().unwrap();
        assert_eq!(inj.client_exe, client);
        assert_eq!(inj.guard_dlls, vec![guard.clone()]);

        let cmd = build_game_command(&plan, Path::new("/usr/bin/wine"));
        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(args[0], OsStr::new("explorer"));
        assert_eq!(args[1], OsStr::new("/desktop=SRO_Clientless,640x480"));
        assert_eq!(args[2], injector_bin.as_os_str());
        assert_eq!(args[3], OsStr::new("--client"));
        assert_eq!(
            args[4],
            OsStr::new(&crate::injector::unix_to_wine_path(&client))
        );
        assert_eq!(args[5], OsStr::new("--args"));
        assert_eq!(args[6], OsStr::new("0 /22 0 0"));
        assert_eq!(args[7], OsStr::new("--dll"));
        assert_eq!(
            args[8],
            OsStr::new(&crate::injector::unix_to_wine_path(&guard))
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bot_launch_plan_bridges_to_active_silkroad_session_and_sync_mode() {
        let root = create_temp_dir("bot_bridge");
        let game_dir = root.join("Golden Online");
        let bot_dir = root.join("mBot");
        let xdg_dir = root.join("xdg");
        fs::create_dir_all(&game_dir).unwrap();
        fs::create_dir_all(&bot_dir).unwrap();
        fs::create_dir_all(&xdg_dir).unwrap();

        let bot_exe = bot_dir.join("mBotLoader.exe");
        fs::write(&bot_exe, b"stub").unwrap();

        let sessions_dir = xdg_dir.join("silkroad-linux-runtime/sessions");
        let active_prefix = xdg_dir.join("silkroad-linux-runtime/prefixes/golden-online-deadbeef");
        let fake_wine = root.join("wine");
        let fake_ws = root.join("wineserver");
        fs::write(&fake_wine, b"#!/bin/sh\n").unwrap();
        fs::write(&fake_ws, b"#!/bin/sh\n").unwrap();

        let record = SessionRecord {
            version: SESSION_SCHEMA_VERSION.to_string(),
            pid: std::process::id(),
            child_pid: None,
            kind: TargetKind::SilkroadClient,
            server_id: "golden-online-deadbeef".to_string(),
            target: game_dir.join("Silkroad.exe"),
            target_dir: game_dir,
            wineprefix: active_prefix.clone(),
            wineserver: Some(fake_ws.clone()),
            wine_bin: Some(fake_wine.clone()),
            sync_mode: WineSyncMode::Esync,
            winentsync: false,
            winefsync: false,
            wineesync: true,
            clientless: false,
            started_at_secs: current_unix_secs(),
        };
        let mut guard = register_session(&sessions_dir, &record).unwrap();

        let mut env = BTreeMap::new();
        env.insert(
            "XDG_DATA_HOME".to_string(),
            xdg_dir.to_string_lossy().into_owned(),
        );
        let plan = build_launch_plan_with_options(
            bot_exe,
            Vec::new(),
            None,
            &env,
            &LaunchOptions::default(),
        )
        .unwrap();

        assert_eq!(plan.kind, TargetKind::SilkroadBot);
        assert!(plan.sync_inherited);
        assert!(plan.multi_session);
        assert_eq!(plan.layout.server_prefix, active_prefix);
        assert_eq!(
            plan.env.get("WINEPREFIX").map(String::as_str),
            active_prefix.to_str()
        );
        assert_eq!(
            plan.env.get("WINESERVER").map(String::as_str),
            fake_ws.to_str()
        );
        assert_eq!(plan.env.get("WINEFSYNC").map(String::as_str), Some("0"));
        assert_eq!(plan.env.get("WINEESYNC").map(String::as_str), Some("1"));
        assert_eq!(plan.gpu.sync_mode, WineSyncMode::Esync);
        assert_eq!(
            plan.wine.as_ref().map(|w| w.binary.as_path()),
            Some(fake_wine.as_path())
        );

        guard.cleanup();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_srchromium_vulkan_crash_and_enforces_one_shot_fallback() {
        let log = "VUID-VkApplicationInfo-apiVersion: VkInstanceCreateInfo::pApplicationInfo::apiVersion has value of 0";
        assert!(is_srchromium_vulkan_error(log));
        assert!(is_srchromium_vulkan_error("err: SRChromium.dll failed VkInstance init"));
        assert!(!is_srchromium_vulkan_error("info: DXVK initialized NVIDIA GTX 1650"));

        assert!(should_fallback_to_direct_client(
            TargetKind::SilkroadClient,
            false,
            false,
            log
        ));
        // Must not loop after already falling back, nor trigger for direct-client or bots.
        assert!(!should_fallback_to_direct_client(
            TargetKind::SilkroadClient,
            false,
            true,
            log
        ));
        assert!(!should_fallback_to_direct_client(
            TargetKind::SilkroadClient,
            true,
            false,
            log
        ));
        assert!(!should_fallback_to_direct_client(
            TargetKind::SilkroadBot,
            false,
            false,
            log
        ));
    }

    #[test]
    fn configures_turkish_locale_only_when_available_or_explicitly_set() {
        let host = BTreeMap::new();
        let mut env_avail = BTreeMap::new();
        apply_turkish_locale_env(&mut env_avail, &host, true);
        assert_eq!(env_avail.get("LC_ALL").map(String::as_str), Some("tr_TR.UTF-8"));
        assert_eq!(env_avail.get("LANG").map(String::as_str), Some("tr_TR.UTF-8"));

        let mut env_missing = BTreeMap::new();
        apply_turkish_locale_env(&mut env_missing, &host, false);
        assert!(!env_missing.contains_key("LC_ALL"));
        assert!(!env_missing.contains_key("LANG"));

        let mut explicit_host = BTreeMap::new();
        explicit_host.insert("SRO_LOCALE".to_string(), "en_US.UTF-8".to_string());
        let mut env_explicit = BTreeMap::new();
        apply_turkish_locale_env(&mut env_explicit, &explicit_host, true);
        assert_eq!(env_explicit.get("LC_ALL").map(String::as_str), Some("en_US.UTF-8"));
    }
}
