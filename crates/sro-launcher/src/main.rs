mod controller;
mod desktop;
mod service;
mod state;
mod ui;

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;
use sro_core::Component;
use tracing::{info, warn};

use crate::controller::LauncherController;
use crate::desktop::{
    install_desktop_integration, is_ephemeral_appimage_mount, is_packaged_install,
    resolve_desktop_exec_path,
    uninstall_desktop_integration,
};
use crate::service::RealLauncherBackend;
use crate::ui::assets::APP_ICON_PNG;

fn collect_env() -> BTreeMap<String, String> {
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

fn main() -> Result<()> {
    sro_core::logging::init_logging("info");

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{}", Component::Launcher.version_banner());
        return Ok(());
    }

    let env = collect_env();
    if args.iter().any(|a| a == "--install-desktop") {
        let exe = resolve_desktop_exec_path(&env)?;
        let report = install_desktop_integration(&exe, APP_ICON_PNG, &env)?;
        println!("icon={}", report.icon_path.display());
        println!("desktop_app={}", report.app_desktop_path.display());
        if let Some(shortcut) = report.user_desktop_path {
            println!("desktop_shortcut={}", shortcut.display());
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--uninstall-desktop") {
        uninstall_desktop_integration(&env)?;
        println!("uninstalled Silkroad Linux Runtime desktop integration");
        return Ok(());
    }

    let mut initial_exe: Option<PathBuf> = None;
    let mut snapshot_out: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--render-ppm" && i + 1 < args.len() {
            snapshot_out = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else if initial_exe.is_none() && !args[i].starts_with('-') {
            initial_exe = Some(PathBuf::from(&args[i]));
            i += 1;
        } else {
            i += 1;
        }
    }

    let backend = RealLauncherBackend::from_process_env();
    let mut controller = LauncherController::new(backend, initial_exe);

    if let Some(ppm_path) = snapshot_out {
        ui::render_ppm_snapshot(&controller, &ppm_path)?;
        println!("rendered snapshot to {}", ppm_path.display());
        return Ok(());
    }

    // Auto-install app menu icon & desktop shortcut once if missing.
    if let Ok(exe) = resolve_desktop_exec_path(&env) {
        if !is_ephemeral_appimage_mount(&exe, &env) && !is_packaged_install(&exe) {
            let data_home = env
                .get("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| env.get("HOME").map(|h| PathBuf::from(h).join(".local/share")));
            if let Some(dh) = data_home {
                let desktop_file = dh.join("applications").join(desktop::DESKTOP_FILE_NAME);
                if !desktop_file.exists() {
                    if let Ok(rep) = install_desktop_integration(&exe, APP_ICON_PNG, &env) {
                        info!(
                            desktop = %rep.app_desktop_path.display(),
                            icon = %rep.icon_path.display(),
                            "installed Silkroad Linux Runtime desktop entry and icon"
                        );
                    }
                }
            }
        }
    }

    if let Err(err) = ui::run_x11_loop(&mut controller) {
        warn!(error = %err, "cannot open X11 launcher window");
        eprintln!("[sro-launcher] X11 error: {err}");
        std::process::exit(1);
    }

    Ok(())
}
