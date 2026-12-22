pub mod dxvk;
pub mod gpu;
pub mod prefix;
pub mod provisioner;
pub mod splash;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use sro_core::{detect_target, Component, TargetKind};
use thiserror::Error;
use tracing::{info, warn};

use crate::dxvk::{discover_dxvk_bundle, merge_dll_overrides, DxvkConfig, DEFAULT_DLL_OVERRIDES};
use crate::gpu::{build_gpu_env, detect_gpus, GpuReport};
use crate::prefix::{prepare_prefixes, PrefixLayout, PrefixPrepReport};
use crate::provisioner::{ensure_dxvk, ensure_wine_runner, ProvisionPaths, ResolvedWine};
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
        install_runner: bool,
        install_dxvk: bool,
        no_splash: bool,
    },
}

/// Complete launch specification prepared before mutating prefixes or spawning Wine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub kind: TargetKind,
    pub target: PathBuf,
    pub target_dir: PathBuf,
    pub args: Vec<OsString>,
    pub wine: Option<ResolvedWine>,
    pub gpu: GpuReport,
    pub dxvk_config: DxvkConfig,
    pub dxvk_bundle: Option<PathBuf>,
    pub layout: PrefixLayout,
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
            self.layout.dxvk_conf_path.display()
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
    let mut install_runner = false;
    let mut install_dxvk = false;
    let mut no_splash = false;
    let mut target: Option<PathBuf> = None;
    let mut passthrough_args = Vec::new();

    while let Some(raw) = iter.next() {
        match raw.to_str() {
            Some("--version" | "-V") if target.is_none() => {
                return Ok(RuntimeCommand::Version);
            }
            Some("--dry-run") if target.is_none() => {
                dry_run = true;
            }
            Some("--prepare-only") if target.is_none() => {
                prepare_only = true;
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
            install_runner,
            install_dxvk,
            no_splash,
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

/// Builds a full `LaunchPlan` using host GPU detection, DXVK config, and prefix layout.
pub fn build_launch_plan(
    target: PathBuf,
    args: Vec<OsString>,
    kind_override: Option<TargetKind>,
    host_env: &BTreeMap<String, String>,
) -> Result<LaunchPlan, RuntimeError> {
    let kind = resolve_target_kind(&target, kind_override)?;
    let gpu = detect_gpus();
    let dxvk_config = DxvkConfig::for_host();
    let layout = PrefixLayout::from_env_for_target(host_env, &target)?;
    let provision_paths = ProvisionPaths::from_data_root(layout.data_root.clone());
    let home_dir = host_env.get("HOME").map(PathBuf::from);
    let dxvk_bundle = discover_dxvk_bundle(host_env, home_dir.as_deref()).map(|b| b.root);
    let wine = crate::provisioner::resolve_wine_runner(&provision_paths, host_env);

    let env = assemble_launch_env(&gpu, &layout, host_env);
    let target_dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    Ok(LaunchPlan {
        kind,
        target,
        target_dir,
        args,
        wine,
        gpu,
        dxvk_config,
        dxvk_bundle,
        layout,
        env,
    })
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
    env.insert("WINE_LARGE_ADDRESS_AWARE".to_string(), "1".to_string());

    if let Some(hud) = host_env.get("DXVK_HUD") {
        env.insert("DXVK_HUD".to_string(), hud.clone());
    }
    if let Some(fps) = host_env.get("DXVK_FRAME_RATE") {
        env.insert("DXVK_FRAME_RATE".to_string(), fps.clone());
    }

    env
}

/// Builds the final Wine command preserving target and game arguments verbatim.
pub fn build_game_command(plan: &LaunchPlan, wine_bin: &Path) -> Command {
    let mut cmd = Command::new(wine_bin);
    cmd.current_dir(&plan.target_dir);
    cmd.arg(&plan.target);
    cmd.args(&plan.args);
    cmd.envs(&plan.env);
    cmd
}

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
            install_runner,
            install_dxvk,
            no_splash,
        } => {
            let host_env = collect_host_env();
            let mut plan = build_launch_plan(target, args, kind_override, &host_env)?;

            info!(
                component = Component::Runtime.as_str(),
                target = %plan.target.display(),
                kind = plan.kind.as_str(),
                hybrid = plan.gpu.is_hybrid,
                selected_gpu = %plan
                    .gpu
                    .selected
                    .as_ref()
                    .map(|g| g.display_name())
                    .unwrap_or_else(|| "none".to_string()),
                server_prefix = %plan.layout.server_prefix.display(),
                dry_run,
                prepare_only,
                "prepared Silkroad launch plan"
            );

            if dry_run {
                return Ok(plan.format_summary("dry-run", None));
            }

            let title = match plan.kind {
                TargetKind::SilkroadBot => "Silkroad Bot",
                _ => "Silkroad Online",
            };
            let server_label = plan
                .target_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty() && s != ".");
            let mut splash =
                SplashClient::maybe_spawn(&host_env, no_splash, title, server_label.as_deref());

            let gpu_name = plan
                .gpu
                .selected
                .as_ref()
                .map(|g| g.display_name())
                .unwrap_or_else(|| "Default renderer".to_string());
            splash.progress(
                "gpu",
                Some(12),
                format!("GPU selected: {gpu_name}"),
                Some(format!("Sync: {}", plan.gpu.sync_mode.as_str())),
            );

            let provision_paths = ProvisionPaths::from_data_root(plan.layout.data_root.clone());

            if install_runner || plan.wine.is_none() {
                splash.progress(
                    "wine",
                    Some(25),
                    "Checking portable Wine runner...",
                    None,
                );
                let mut reporter = SplashProgressReporter::new(&mut splash);
                let resolved =
                    match ensure_wine_runner(&provision_paths, &host_env, install_runner, &mut reporter) {
                        Ok(r) => r,
                        Err(err) => {
                            splash.fail(err.to_string());
                            return Err(err.into());
                        }
                    };
                plan.wine = Some(resolved);
            }

            if install_dxvk || plan.dxvk_bundle.is_none() {
                splash.progress("dxvk", Some(50), "Checking DXVK Vulkan layer...", None);
                let mut reporter = SplashProgressReporter::new(&mut splash);
                match ensure_dxvk(&provision_paths, &host_env, install_dxvk, &mut reporter) {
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

            splash.progress(
                "prefix",
                Some(80),
                "Preparing Wine prefix and dxvk.conf...",
                Some("d3d9=n,b · GPL enabled".to_string()),
            );
            let wine_bin_ref = plan.wine.as_ref().map(|w| w.binary.as_path());
            let prep = match prepare_prefixes(
                &plan.layout,
                &plan.dxvk_config,
                &host_env,
                wine_bin_ref,
                !prepare_only,
            ) {
                Ok(p) => p,
                Err(err) => {
                    splash.fail(err.to_string());
                    return Err(err.into());
                }
            };

            if prepare_only {
                splash.finish(Some("Environment ready".to_string()));
                return Ok(plan.format_summary("prepare-only", Some(&prep)));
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

            let exe_label = plan
                .target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Silkroad.exe".to_string());
            splash.progress(
                "launch",
                Some(96),
                format!("Launching {exe_label}..."),
                Some(format!("Wine: {}", wine_bin.display())),
            );

            let mut child = match build_game_command(&plan, wine_bin).spawn() {
                Ok(child) => child,
                Err(source) => {
                    let err = RuntimeError::SpawnFailed {
                        wine: wine_bin.to_path_buf(),
                        source,
                    };
                    splash.fail(err.to_string());
                    return Err(err.into());
                }
            };

            // Close and reap `sro-splash` immediately once the game process starts (0 MB resident UI).
            splash.finish(Some("Game launched".to_string()));

            info!(
                pid = child.id(),
                target = %plan.target.display(),
                "launched game process; sleeping on waitpid (0% CPU)"
            );

            // Blocks inside kernel waitpid(2) with zero polling or background CPU usage.
            let status = child.wait()?;
            if !status.success() {
                let code = status.code().unwrap_or(1);
                return Err(RuntimeError::GameExitedNonZero(code).into());
            }

            Ok(format!("exited cleanly: {}", plan.target.display()))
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
                install_runner: false,
                install_dxvk: false,
                no_splash: false,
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
            wine: Some(ResolvedWine {
                binary: PathBuf::from("/usr/bin/wine"),
                source: crate::provisioner::WineSource::System,
                root: None,
            }),
            gpu,
            dxvk_config: DxvkConfig::for_cpu_cores(4),
            dxvk_bundle: None,
            layout,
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
}
