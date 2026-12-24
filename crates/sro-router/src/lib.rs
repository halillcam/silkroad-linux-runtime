pub mod desktop;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use sro_core::{detect_target, Component, DetectionReason, DetectionResult, TargetKind};
use thiserror::Error;
use tracing::info;

#[derive(Debug, Error)]
pub enum RouterError {
    #[error("unsupported router argument: {0}")]
    UnsupportedArgument(String),

    #[error("missing executable path for {0}")]
    MissingExecutablePath(&'static str),

    #[error("system wine binary not found in PATH")]
    WineNotFound,

    #[error("failed to execute system wine ({path}): {source}")]
    WineExecFailed {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("sro-runtime binary not found beside sro-router or in PATH")]
    RuntimeNotFound,

    #[error("failed to execute sro-runtime ({path}): {source}")]
    RuntimeExecFailed {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("desktop integration error: {0}")]
    Desktop(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Core(#[from] sro_core::CoreError),
}

/// Parsed command-line operation for `sro-router`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterCommand {
    Version,
    InstallDesktop,
    UninstallDesktop,
    Route {
        target: PathBuf,
        args: Vec<OsString>,
        dry_run: bool,
    },
    NoOp,
}

/// Handoff payload from `sro-router` to `sro-runtime`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeHandoff {
    pub kind: TargetKind,
    pub target: PathBuf,
    pub args: Vec<OsString>,
    pub reason: DetectionReason,
}

impl RuntimeHandoff {
    pub fn from_detection(detection: DetectionResult, args: Vec<OsString>) -> Self {
        Self {
            kind: detection.kind,
            target: detection.target,
            args,
            reason: detection.reason,
        }
    }

    pub fn format_summary(&self, dry_run: bool, runtime_bin: Option<&Path>) -> String {
        let mode = if dry_run { "dry-run" } else { "handoff" };
        let reason = format_reason(&self.reason);
        let runtime_label = runtime_bin
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "not-found".to_string());
        format!(
            "[{mode}] target={} kind={} reason={reason} args={} next=sro-runtime runtime={runtime_label}",
            self.target.display(),
            self.kind.as_str(),
            self.args.len()
        )
    }
}

pub fn parse_args<I, S>(args: I) -> std::result::Result<RouterCommand, RouterError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().map(Into::into);
    let Some(first) = iter.next() else {
        return Ok(RouterCommand::NoOp);
    };

    match first.to_str() {
        Some("--version" | "-V") => Ok(RouterCommand::Version),
        Some("--install-desktop") => Ok(RouterCommand::InstallDesktop),
        Some("--uninstall-desktop") => Ok(RouterCommand::UninstallDesktop),
        Some("--dry-run") => {
            let target = iter
                .next()
                .ok_or(RouterError::MissingExecutablePath("--dry-run"))?;
            Ok(RouterCommand::Route {
                target: PathBuf::from(target),
                args: iter.collect(),
                dry_run: true,
            })
        }
        Some("--") => {
            let target = iter
                .next()
                .ok_or(RouterError::MissingExecutablePath("--"))?;
            Ok(RouterCommand::Route {
                target: PathBuf::from(target),
                args: iter.collect(),
                dry_run: false,
            })
        }
        Some(flag) if flag.starts_with('-') => {
            Err(RouterError::UnsupportedArgument(flag.to_string()))
        }
        _ => Ok(RouterCommand::Route {
            target: PathBuf::from(first),
            args: iter.collect(),
            dry_run: false,
        }),
    }
}

/// Resolves the system `wine` binary dynamically via `PATH`, skipping `current_exe` to avoid recursion.
pub fn resolve_system_wine() -> Result<PathBuf, RouterError> {
    let path_var = std::env::var_os("PATH").ok_or(RouterError::WineNotFound)?;
    let self_canonical = std::env::current_exe()
        .ok()
        .and_then(|p| fs::canonicalize(p).ok());

    resolve_wine_in_dirs(std::env::split_paths(&path_var), self_canonical.as_deref())
}

fn resolve_wine_in_dirs<I>(dirs: I, self_canonical: Option<&Path>) -> Result<PathBuf, RouterError>
where
    I: IntoIterator<Item = PathBuf>,
{
    for dir in dirs {
        let candidate = dir.join("wine");
        if !candidate.is_file() {
            continue;
        }
        if !is_executable(&candidate) {
            continue;
        }
        if let Some(self_path) = self_canonical {
            if fs::canonicalize(&candidate).ok().as_deref() == Some(self_path) {
                continue;
            }
        }
        return Ok(candidate);
    }
    Err(RouterError::WineNotFound)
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

/// Resolves `sro-runtime` beside the current router executable first, then via `PATH`.
pub fn resolve_sro_runtime() -> Result<PathBuf, RouterError> {
    let sibling_candidate = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("sro-runtime")));
    let path_dirs = std::env::var_os("PATH")
        .map(|raw| std::env::split_paths(&raw).collect::<Vec<_>>())
        .unwrap_or_default();

    resolve_runtime_in_locations(sibling_candidate.as_deref(), path_dirs)
}

fn resolve_runtime_in_locations<I>(
    sibling_candidate: Option<&Path>,
    path_dirs: I,
) -> Result<PathBuf, RouterError>
where
    I: IntoIterator<Item = PathBuf>,
{
    if let Some(candidate) = sibling_candidate {
        if candidate.is_file() && is_executable(candidate) {
            return Ok(candidate.to_path_buf());
        }
    }

    for dir in path_dirs {
        let candidate = dir.join("sro-runtime");
        if candidate.is_file() && is_executable(&candidate) {
            return Ok(candidate);
        }
    }

    Err(RouterError::RuntimeNotFound)
}

/// Builds an `sro-runtime` command preserving target paths and arguments verbatim.
pub fn build_runtime_command(
    runtime_bin: &Path,
    handoff: &RuntimeHandoff,
    dry_run: bool,
) -> Command {
    let mut cmd = Command::new(runtime_bin);
    if dry_run {
        cmd.arg("--dry-run");
    }
    cmd.arg("--kind");
    cmd.arg(handoff.kind.as_str());
    cmd.arg("--");
    cmd.arg(&handoff.target);
    cmd.args(&handoff.args);
    cmd
}

#[cfg(unix)]
fn exec_sro_runtime(runtime_bin: &Path, handoff: &RuntimeHandoff) -> RouterError {
    use std::os::unix::process::CommandExt;
    let err = build_runtime_command(runtime_bin, handoff, false).exec();
    RouterError::RuntimeExecFailed {
        path: runtime_bin.to_path_buf(),
        source: err,
    }
}

#[cfg(not(unix))]
fn exec_sro_runtime(runtime_bin: &Path, handoff: &RuntimeHandoff) -> RouterError {
    match build_runtime_command(runtime_bin, handoff, false).status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(source) => RouterError::RuntimeExecFailed {
            path: runtime_bin.to_path_buf(),
            source,
        },
    }
}

/// Builds a clean `wine` command without altering environment variables.
pub fn build_wine_command(wine_bin: &Path, target: &Path, args: &[OsString]) -> Command {
    let mut cmd = Command::new(wine_bin);
    cmd.arg(target);
    cmd.args(args);
    cmd
}

#[cfg(unix)]
fn exec_system_wine(wine_bin: &Path, target: &Path, args: &[OsString]) -> RouterError {
    use std::os::unix::process::CommandExt;
    let err = build_wine_command(wine_bin, target, args).exec();
    RouterError::WineExecFailed {
        path: wine_bin.to_path_buf(),
        source: err,
    }
}

#[cfg(not(unix))]
fn exec_system_wine(wine_bin: &Path, target: &Path, args: &[OsString]) -> RouterError {
    match build_wine_command(wine_bin, target, args).status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(source) => RouterError::WineExecFailed {
            path: wine_bin.to_path_buf(),
            source,
        },
    }
}

/// Executes `sro-router` and returns output text to print (if any).
pub fn run<I, S>(args: I) -> Result<Option<String>>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let command = parse_args(args)?;
    match command {
        RouterCommand::Version => {
            let banner = Component::Router.version_banner();
            info!(component = Component::Router.as_str(), "reporting version");
            Ok(Some(banner))
        }
        RouterCommand::NoOp => {
            info!(
                component = Component::Router.as_str(),
                "sro-router ready; pass an executable path, --dry-run, --install-desktop, or --uninstall-desktop"
            );
            Ok(Some(Component::Router.version_banner()))
        }
        RouterCommand::InstallDesktop => {
            let router_bin = desktop::resolve_router_exec_path()?;
            let xdg = desktop::XdgPaths::from_env()?;
            let message = desktop::install_desktop(&router_bin, &xdg)?;
            Ok(Some(message))
        }
        RouterCommand::UninstallDesktop => {
            let xdg = desktop::XdgPaths::from_env()?;
            let message = desktop::uninstall_desktop(&xdg)?;
            Ok(Some(message))
        }
        RouterCommand::Route {
            target,
            args,
            dry_run,
        } => {
            let detection = detect_target(&target);
            match detection.kind {
                TargetKind::SilkroadClient | TargetKind::SilkroadBot => {
                    let handoff = RuntimeHandoff::from_detection(detection, args);
                    let runtime_bin = resolve_sro_runtime().ok();
                    info!(
                        component = Component::Router.as_str(),
                        target = %handoff.target.display(),
                        kind = handoff.kind.as_str(),
                        reason = %format_reason(&handoff.reason),
                        arg_count = handoff.args.len(),
                        runtime = %runtime_bin
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "not-found".to_string()),
                        dry_run,
                        "detected Silkroad target; routing to sro-runtime"
                    );
                    if dry_run {
                        return Ok(Some(handoff.format_summary(true, runtime_bin.as_deref())));
                    }

                    let runtime_bin = runtime_bin.ok_or(RouterError::RuntimeNotFound)?;
                    Err(exec_sro_runtime(&runtime_bin, &handoff).into())
                }
                TargetKind::OtherWindowsApp => {
                    let reason = format_reason(&detection.reason);
                    if dry_run {
                        let wine = resolve_system_wine()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|_| "not-found".to_string());
                        info!(
                            component = Component::Router.as_str(),
                            target = %target.display(),
                            kind = detection.kind.as_str(),
                            reason = %reason,
                            wine = %wine,
                            "dry-run fallback to system wine"
                        );
                        return Ok(Some(format!(
                            "[dry-run] target={} kind={} reason={reason} args={} fallback={wine}",
                            target.display(),
                            detection.kind.as_str(),
                            args.len()
                        )));
                    }

                    let wine_bin = resolve_system_wine()?;
                    info!(
                        component = Component::Router.as_str(),
                        target = %target.display(),
                        wine = %wine_bin.display(),
                        reason = %reason,
                        "forwarding non-Silkroad executable to system wine"
                    );
                    Err(exec_system_wine(&wine_bin, &target, &args).into())
                }
            }
        }
    }
}

fn format_reason(reason: &DetectionReason) -> String {
    match reason {
        DetectionReason::BotFileName(name) => format!("bot-filename:{name}"),
        DetectionReason::BotPeMetadata { field, value } => format!("bot-pe:{field}={value}"),
        DetectionReason::Pk2Directory { matched, .. } => format!("pk2:[{}]", matched.join(",")),
        DetectionReason::SroClientSibling { matched, .. } => format!("sro-client:{matched}"),
        DetectionReason::NotWindowsExecutable => "not-exe".to_string(),
        DetectionReason::NoMatchingSignature => "no-signature".to_string(),
    }
}

/// Convenience helper for tests and callers passing `&str` slices.
pub fn as_os_args<I, S>(args: I) -> Vec<OsString>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    args.into_iter().map(|s| s.as_ref().to_os_string()).collect()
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
        let dir = std::env::temp_dir().join(format!("sro_router_test_{nanos}_{label}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_version_and_desktop_flags() {
        assert_eq!(parse_args(["--version"]).unwrap(), RouterCommand::Version);
        assert_eq!(parse_args(["-V"]).unwrap(), RouterCommand::Version);
        assert_eq!(
            parse_args(["--install-desktop"]).unwrap(),
            RouterCommand::InstallDesktop
        );
        assert_eq!(
            parse_args(["--uninstall-desktop"]).unwrap(),
            RouterCommand::UninstallDesktop
        );
    }

    #[test]
    fn parses_route_and_dry_run_preserving_spaced_args() {
        let cmd = parse_args([
            "--dry-run",
            "/home/halil/Games/GoldenOnline/Golden Online/Silkroad.exe",
            "--mode",
            "full screen",
        ])
        .unwrap();

        assert_eq!(
            cmd,
            RouterCommand::Route {
                target: PathBuf::from(
                    "/home/halil/Games/GoldenOnline/Golden Online/Silkroad.exe"
                ),
                args: as_os_args(["--mode", "full screen"]),
                dry_run: true,
            }
        );
    }

    #[test]
    fn rejects_unknown_flag_and_missing_target() {
        let err = parse_args(["--invalid"]).unwrap_err();
        assert_eq!(err.to_string(), "unsupported router argument: --invalid");
        assert!(matches!(
            parse_args(["--dry-run"]).unwrap_err(),
            RouterError::MissingExecutablePath("--dry-run")
        ));
    }

    #[test]
    fn run_returns_router_banner() {
        let output = run(["--version"]).unwrap().unwrap();
        assert!(output.starts_with("sro-router "));
    }

    #[test]
    fn dry_run_routes_silkroad_client_and_falls_back_for_other_app() {
        let root = create_temp_dir("Golden Online");
        let sro_exe = root.join("Silkroad.exe");
        fs::write(&sro_exe, b"").unwrap();
        fs::write(root.join("Media.pk2"), b"").unwrap();
        fs::write(root.join("Data.pk2"), b"").unwrap();

        let sro_out = run([
            OsString::from("--dry-run"),
            sro_exe.into_os_string(),
            OsString::from("/0"),
        ])
        .unwrap()
        .unwrap();
        assert!(sro_out.contains("kind=silkroad-client"));
        assert!(sro_out.contains("next=sro-runtime"));

        let other_dir = create_temp_dir("other_app");
        let notepad = other_dir.join("notepad.exe");
        fs::write(&notepad, b"").unwrap();
        let other_out = run([OsString::from("--dry-run"), notepad.into_os_string()])
            .unwrap()
            .unwrap();
        assert!(other_out.contains("kind=other-windows-app"));
        assert!(other_out.contains("fallback="));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&other_dir);
    }

    #[test]
    fn build_wine_command_preserves_target_and_args_verbatim() {
        let cmd = build_wine_command(
            Path::new("/usr/bin/wine"),
            Path::new("/tmp/my app/notepad.exe"),
            &as_os_args(["/p", "file with spaces.txt"]),
        );
        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(cmd.get_program(), OsStr::new("/usr/bin/wine"));
        assert_eq!(
            args,
            vec![
                OsStr::new("/tmp/my app/notepad.exe"),
                OsStr::new("/p"),
                OsStr::new("file with spaces.txt"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_wine_in_dirs_skips_self_symlink() {
        use std::os::unix::fs::PermissionsExt;

        let dir_self = create_temp_dir("wine_self");
        let dir_real = create_temp_dir("wine_real");

        let fake_self = dir_self.join("wine");
        fs::write(&fake_self, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&fake_self, fs::Permissions::from_mode(0o755)).unwrap();

        let real_wine = dir_real.join("wine");
        fs::write(&real_wine, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&real_wine, fs::Permissions::from_mode(0o755)).unwrap();

        let self_canon = fs::canonicalize(&fake_self).unwrap();
        let resolved =
            resolve_wine_in_dirs([dir_self.clone(), dir_real.clone()], Some(&self_canon)).unwrap();
        assert_eq!(resolved, real_wine);

        let _ = fs::remove_dir_all(&dir_self);
        let _ = fs::remove_dir_all(&dir_real);
    }

    #[test]
    fn build_runtime_command_preserves_kind_and_spaced_target() {
        let handoff = RuntimeHandoff {
            kind: TargetKind::SilkroadClient,
            target: PathBuf::from("/home/halil/Games/GoldenOnline/Golden Online/Silkroad.exe"),
            args: as_os_args(["/0", "server name"]),
            reason: DetectionReason::Pk2Directory {
                directory: PathBuf::from("/home/halil/Games/GoldenOnline/Golden Online"),
                matched: vec!["Media.pk2".to_string(), "Data.pk2".to_string()],
            },
        };

        let cmd = build_runtime_command(Path::new("/usr/local/bin/sro-runtime"), &handoff, true);
        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(cmd.get_program(), OsStr::new("/usr/local/bin/sro-runtime"));
        assert_eq!(
            args,
            vec![
                OsStr::new("--dry-run"),
                OsStr::new("--kind"),
                OsStr::new("silkroad-client"),
                OsStr::new("--"),
                OsStr::new("/home/halil/Games/GoldenOnline/Golden Online/Silkroad.exe"),
                OsStr::new("/0"),
                OsStr::new("server name"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_runtime_prefers_sibling_over_path() {
        use std::os::unix::fs::PermissionsExt;

        let sibling_dir = create_temp_dir("rt_sibling");
        let path_dir = create_temp_dir("rt_path");
        let sibling_bin = sibling_dir.join("sro-runtime");
        let path_bin = path_dir.join("sro-runtime");

        fs::write(&sibling_bin, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&sibling_bin, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(&path_bin, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&path_bin, fs::Permissions::from_mode(0o755)).unwrap();

        let resolved =
            resolve_runtime_in_locations(Some(&sibling_bin), [path_dir.clone()]).unwrap();
        assert_eq!(resolved, sibling_bin);

        let fallback = resolve_runtime_in_locations(None, [path_dir.clone()]).unwrap();
        assert_eq!(fallback, path_bin);

        let _ = fs::remove_dir_all(&sibling_dir);
        let _ = fs::remove_dir_all(&path_dir);
    }
}
