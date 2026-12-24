use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use sro_core::{analyze_target, AnalysisReport, LaunchMode, LauncherConfig, TargetKind};
use sro_runtime::gpu::detect_gpus;
use sro_runtime::injector::{DirectClientRequest, DEFAULT_CLIENT_ARGS};
use sro_runtime::maxiguard::{
    bridge_acpi_tables, count_present_core_fonts, detect_primary_host_disk, AcpiBridgeStatus,
    HostDiskInfo, SYSFS_ACPI_TABLES_DIR,
};
use sro_runtime::prefix::{resolve_binary, resolve_runtime_data_root, BASE_PREFIX_NAME};
use sro_runtime::{list_available_runners, run_launch_with_callback, LaunchOptions};

use crate::state::WorkerEvent;

/// Snapshot of host runtime environment collected once at launcher startup.
#[derive(Debug, Clone)]
pub struct EnvSnapshot {
    pub gpu_summary: String,
    pub sync_summary: String,
    pub disk_info: Option<HostDiskInfo>,
    pub acpi_status: AcpiBridgeStatus,
    pub fonts_count: usize,
    pub runners: Vec<String>,
    pub config: LauncherConfig,
    pub config_path: Option<PathBuf>,
}

/// Request sent from `LauncherController` to `LauncherBackend` to start a game/bot/installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    pub exe: PathBuf,
    pub kind_override: Option<TargetKind>,
    pub is_installer: bool,
    pub is_direct_client_exe: bool,
    pub config: LauncherConfig,
}

/// Abstraction over all side-effecting runtime operations so `LauncherController`
/// is 100% unit-testable without X11, Wine, or host filesystem access.
pub trait LauncherBackend {
    fn probe_environment(&self) -> EnvSnapshot;
    fn analyze_executable(&self, path: &Path) -> AnalysisReport;
    fn save_config(&self, path: &Path, config: &LauncherConfig);
    fn pick_executable(&self, title: &str, start_dir: Option<&Path>) -> Option<PathBuf>;
    fn open_url(&self, url: &str);
    fn spawn_launch(&self, req: LaunchRequest, tx: mpsc::Sender<WorkerEvent>);
}

/// Production backend delegating to `sro-core`, `sro-runtime`, and XDG desktop tools.
pub struct RealLauncherBackend {
    host_env: BTreeMap<String, String>,
}

impl RealLauncherBackend {
    pub fn from_process_env() -> Self {
        let host_env = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        Self { host_env }
    }
}

impl LauncherBackend for RealLauncherBackend {
    fn probe_environment(&self) -> EnvSnapshot {
        let cfg_path = LauncherConfig::default_path(&self.host_env);
        let config = cfg_path
            .as_deref()
            .map(LauncherConfig::load)
            .unwrap_or_default();

        let gpu = detect_gpus();
        let gpu_summary = gpu
            .selected
            .as_ref()
            .map(|g| g.display_name())
            .unwrap_or_else(|| "Default Vulkan/WineD3D".to_string());
        let sync_summary = gpu.sync_mode.as_str().to_string();
        let disk_info = detect_primary_host_disk();
        let data_root =
            resolve_runtime_data_root(&self.host_env).unwrap_or_else(|_| PathBuf::from("/tmp"));
        let acpi_status = bridge_acpi_tables(&data_root, Path::new(SYSFS_ACPI_TABLES_DIR));
        let fonts_count =
            count_present_core_fonts(&data_root.join(BASE_PREFIX_NAME).join("drive_c/windows/Fonts"));
        let runners = list_available_runners(&self.host_env);

        EnvSnapshot {
            gpu_summary,
            sync_summary,
            disk_info,
            acpi_status,
            fonts_count,
            runners,
            config,
            config_path: cfg_path,
        }
    }

    fn analyze_executable(&self, path: &Path) -> AnalysisReport {
        analyze_target(path)
    }

    fn save_config(&self, path: &Path, config: &LauncherConfig) {
        let _ = config.save(path);
    }

    fn pick_executable(&self, title: &str, start_dir: Option<&Path>) -> Option<PathBuf> {
        let start_arg = start_dir
            .filter(|d| d.is_dir())
            .map(|d| format!("{}/", d.display()));

        let mut zenity = Command::new("zenity");
        zenity.args([
            "--file-selection",
            "--title",
            title,
            "--file-filter=Windows Executables (*.exe *.msi) | *.exe *.EXE *.msi *.MSI",
        ]);
        if let Some(dir) = &start_arg {
            zenity.args(["--filename", dir]);
        }
        if let Ok(out) = zenity.output() {
            if out.status.success() {
                let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !raw.is_empty() {
                    return Some(PathBuf::from(raw));
                }
            }
            return None;
        }

        let mut kdialog = Command::new("kdialog");
        kdialog.arg("--getopenfilename");
        kdialog.arg(start_dir.unwrap_or_else(|| Path::new(".")));
        kdialog.arg("*.exe *.msi|Windows Executables");
        if let Ok(out) = kdialog.output() {
            if out.status.success() {
                let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !raw.is_empty() {
                    return Some(PathBuf::from(raw));
                }
            }
        }
        None
    }

    fn open_url(&self, url: &str) {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }

    fn spawn_launch(&self, req: LaunchRequest, tx: mpsc::Sender<WorkerEvent>) {
        let mut launch_env = self.host_env.clone();
        thread::spawn(move || {
            if !req.config.dxvk_enabled {
                launch_env.insert("WINEDLLOVERRIDES".to_string(), "d3d9=b".to_string());
            }
            let virtual_desktop = if req.config.resolution != "Auto" {
                Some(req.config.resolution.clone())
            } else {
                None
            };
            // Only use sro-injector.exe when explicitly requested in DirectClient (Inject) mode
            // and NOT when launching a native client exe that already loads its own Guard DLLs.
            let use_injector = req.config.launch_mode == LaunchMode::DirectClient
                && !req.is_installer
                && !req.is_direct_client_exe
                && req.kind_override != Some(TargetKind::SilkroadBot);

            let options = LaunchOptions {
                direct_client: DirectClientRequest {
                    enabled: use_injector,
                    ..Default::default()
                },
                clientless: false,
                windowed: true,
                virtual_desktop: virtual_desktop.clone(),
                prune_stale_sessions: true,
                installer: req.is_installer,
                skip_prepare: false,
                tr_kbd_mode: req.config.tr_keyboard_mode,
                runner_override: if req.config.runner == "Auto" {
                    None
                } else {
                    Some(req.config.runner.clone())
                },
            };

            let _ = tx.send(WorkerEvent::Progress {
                percent: 15,
                message: "Launching game, please wait...".to_string(),
            });

            // Stage 1: Prepare prefix, fonts, ACPI, NVMe PnP & DXVK with live progress bar updates.
            let mut progress_cb = |pct: u8, _msg: &str| {
                let scaled = (pct as u16 * 85 / 100).clamp(15, 88) as u8;
                let _ = tx.send(WorkerEvent::Progress {
                    percent: scaled,
                    message: "Launching game, please wait...".to_string(),
                });
            };

            if let Err(err) = run_launch_with_callback(
                req.exe.clone(),
                Vec::new(),
                req.kind_override,
                false,
                true,
                false,
                false,
                true,
                &launch_env,
                options,
                &mut progress_cb,
            ) {
                let _ = tx.send(WorkerEvent::Failed(err.to_string()));
                return;
            }

            let _ = tx.send(WorkerEvent::Progress {
                percent: 94,
                message: "Launching game, please wait...".to_string(),
            });

            // Stage 2: Spawn detached `sro-runtime` so launcher can auto-close cleanly (0 MB UI RAM).
            let Some(runtime_bin) = resolve_sro_runtime_binary(&launch_env) else {
                let _ = tx.send(WorkerEvent::Failed(
                    "sro-runtime binary not found beside sro-launcher or in PATH".to_string(),
                ));
                return;
            };

            let mut cmd = Command::new(runtime_bin);
            cmd.arg("--no-splash");
            cmd.arg("--skip-prepare");
            cmd.args(["--tr-kbd", req.config.tr_keyboard_mode.as_str()]);
            if req.config.runner != "Auto" {
                cmd.args(["--runner", &req.config.runner]);
            }
            if let Some(vd) = &virtual_desktop {
                cmd.args(["--virtual-desktop", vd]);
            }
            if req.is_installer {
                cmd.arg("--installer");
            }
            if use_injector {
                cmd.arg("--direct-client");
            }
            if let Some(kind) = req.kind_override {
                cmd.args(["--kind", kind.as_str()]);
            }
            cmd.arg("--");
            cmd.arg(&req.exe);
            // Native client executables (GoldenClient.exe, sro_client.exe) require Silkroad launch args.
            if req.is_direct_client_exe && !use_injector && !req.is_installer {
                for tok in DEFAULT_CLIENT_ARGS.split_whitespace() {
                    cmd.arg(tok);
                }
            }
            if !req.config.dxvk_enabled {
                cmd.env("WINEDLLOVERRIDES", "d3d9=b");
            }
            let log_stdio = resolve_runtime_data_root(&launch_env)
                .ok()
                .and_then(|root| {
                    let _ = std::fs::create_dir_all(&root);
                    std::fs::File::create(root.join("last-launch.log")).ok()
                });
            cmd.stdin(Stdio::null());
            if let Some(log_file) = log_stdio {
                if let Ok(err_file) = log_file.try_clone() {
                    cmd.stdout(Stdio::from(log_file))
                        .stderr(Stdio::from(err_file));
                } else {
                    cmd.stdout(Stdio::null()).stderr(Stdio::from(log_file));
                }
            } else {
                cmd.stdout(Stdio::null()).stderr(Stdio::null());
            }
            detach_process_session(&mut cmd);

            match cmd.spawn() {
                Ok(_child) => {
                    let _ = tx.send(WorkerEvent::Progress {
                        percent: 100,
                        message: "Launching game, please wait...".to_string(),
                    });
                    thread::sleep(Duration::from_millis(650));
                    let _ = tx.send(WorkerEvent::GameLaunched);
                }
                Err(err) => {
                    let _ = tx.send(WorkerEvent::Failed(format!(
                        "failed to start sro-runtime: {err}"
                    )));
                }
            }
        });
    }
}

#[cfg(unix)]
fn detach_process_session(cmd: &mut Command) {
    use std::ffi::c_int;
    use std::os::unix::process::CommandExt;

    extern "C" {
        fn setsid() -> c_int;
    }

    // SAFETY: `setsid(2)` is async-signal-safe; detaches `sro-runtime` so closing `sro-launcher`
    // never sends SIGHUP/SIGTERM to the running game session.
    unsafe {
        cmd.pre_exec(|| {
            let _ = setsid();
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn detach_process_session(_cmd: &mut Command) {}

fn resolve_sro_runtime_binary(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("sro-runtime");
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    resolve_binary("sro-runtime", env)
}
