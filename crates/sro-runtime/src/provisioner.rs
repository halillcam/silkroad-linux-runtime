use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tracing::info;

use crate::dxvk::discover_dxvk_in_candidates;
use crate::prefix::{resolve_binary, resolve_runtime_data_root};
use crate::RuntimeError;

pub const RUNNERS_SUBDIR: &str = "runners";
pub const DXVK_SUBDIR: &str = "dxvk";
pub const CACHE_SUBDIR: &str = "cache";
pub const RELEASE_META_FILE: &str = ".sro-release.meta";
pub const CUSTOM_WINE_RUNNER_NAME: &str = "wine-sro-custom";

pub const DEFAULT_CUSTOM_WINE_RELEASES_API: &str =
    "https://api.github.com/repos/halillcam/silkroad-linux-runtime/releases/tags/wine-sro-custom";
pub const DEFAULT_WINE_RELEASES_API: &str =
    "https://api.github.com/repos/Kron4ek/Wine-Builds/releases/latest";
pub const DEFAULT_DXVK_RELEASES_API: &str =
    "https://api.github.com/repos/doitsujin/dxvk/releases/latest";

const USER_AGENT: &str = "sro-linux-runtime";
const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;
const UNKNOWN_TOTAL_REPORT_STEP: u64 = 512 * 1024;

/// Managed component handled by the automatic provisioner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionComponent {
    Analyzer,
    WineRunner,
    Dxvk,
    Fonts,
    AntiVm,
    Registry,
}

impl ProvisionComponent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Analyzer => "analyzer",
            Self::WineRunner => "wine-runner",
            Self::Dxvk => "dxvk",
            Self::Fonts => "fonts",
            Self::AntiVm => "anti-vm",
            Self::Registry => "registry",
        }
    }
}

/// Lifecycle stage reported during provisioning (ready for FAZ 4 `sro-splash` IPC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionStage {
    Checking,
    FetchingMetadata,
    Downloading,
    Extracting,
    Completed,
}

impl ProvisionStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::FetchingMetadata => "fetching-metadata",
            Self::Downloading => "downloading",
            Self::Extracting => "extracting",
            Self::Completed => "completed",
        }
    }
}

/// Progress update emitted during download and extraction operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionProgress {
    pub component: ProvisionComponent,
    pub stage: ProvisionStage,
    pub percent: Option<u8>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub message: String,
}

/// Callback interface consumed by CLI logging now and `sro-splash` IPC in Phase 4.
pub trait ProgressReporter {
    fn report(&mut self, event: &ProvisionProgress);
}

/// Logs progress events via `tracing`.
#[derive(Debug, Default)]
pub struct TracingProgressReporter {
    last_logged_percent: Option<u8>,
    last_stage: Option<ProvisionStage>,
}

impl ProgressReporter for TracingProgressReporter {
    fn report(&mut self, event: &ProvisionProgress) {
        let should_log = match event.stage {
            ProvisionStage::Downloading => {
                let step = event.percent.map(|p| p / 10);
                let prev_step = self.last_logged_percent.map(|p| p / 10);
                self.last_stage != Some(event.stage)
                    || step != prev_step
                    || event.percent == Some(100)
            }
            _ => true,
        };

        self.last_stage = Some(event.stage);
        self.last_logged_percent = event.percent;

        if should_log {
            info!(
                component = event.component.as_str(),
                stage = event.stage.as_str(),
                percent = ?event.percent,
                downloaded_bytes = event.downloaded_bytes,
                total_bytes = ?event.total_bytes,
                "{}",
                event.message
            );
        }
    }
}

/// Adapter allowing any closure to act as a `ProgressReporter`.
pub struct FnProgressReporter<F>(pub F);

impl<F> ProgressReporter for FnProgressReporter<F>
where
    F: FnMut(&ProvisionProgress),
{
    fn report(&mut self, event: &ProvisionProgress) {
        (self.0)(event);
    }
}

/// Silent reporter for non-interactive callers.
#[derive(Debug, Default)]
pub struct NoopProgressReporter;

impl ProgressReporter for NoopProgressReporter {
    fn report(&mut self, _event: &ProvisionProgress) {}
}

/// Origin of the resolved Wine executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WineSource {
    Managed,
    System,
}

impl WineSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::System => "system",
        }
    }
}

/// Resolved Wine binary along with its source (managed portable runner or system `PATH`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWine {
    pub binary: PathBuf,
    pub source: WineSource,
    pub root: Option<PathBuf>,
}

/// Managed storage paths under `$XDG_DATA_HOME/silkroad-linux-runtime`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionPaths {
    pub data_root: PathBuf,
}

impl ProvisionPaths {
    pub fn from_env(env: &BTreeMap<String, String>) -> Result<Self, RuntimeError> {
        Ok(Self {
            data_root: resolve_runtime_data_root(env)?,
        })
    }

    pub fn from_data_root(data_root: PathBuf) -> Self {
        Self { data_root }
    }

    pub fn runners_dir(&self) -> PathBuf {
        self.data_root.join(RUNNERS_SUBDIR)
    }

    pub fn dxvk_dir(&self) -> PathBuf {
        self.data_root.join(DXVK_SUBDIR)
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.data_root.join(CACHE_SUBDIR)
    }
}

/// Parsed GitHub release metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseMetadata {
    pub tag_name: String,
    pub assets: Vec<ReleaseAsset>,
}

/// Single downloadable file in a GitHub release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: Option<u64>,
}

/// Outcome of provisioning a Wine runner or DXVK bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionResult {
    pub component: ProvisionComponent,
    pub tag_name: String,
    pub asset_name: String,
    pub install_dir: PathBuf,
    pub binary_or_marker: PathBuf,
}

/// Resolves Wine preferring managed portable runners over system `PATH` `wine`.
pub fn resolve_wine_runner(
    paths: &ProvisionPaths,
    env: &BTreeMap<String, String>,
) -> Option<ResolvedWine> {
    if let Some(managed) = discover_managed_wine(&paths.runners_dir()) {
        return Some(managed);
    }

    resolve_binary("wine", env).map(|binary| ResolvedWine {
        binary,
        source: WineSource::System,
        root: None,
    })
}

/// Searches `<runners_dir>` for an installed portable Wine build (`<runner>/bin/wine`).
/// Always prefers `wine-sro-custom` (patched for MaxiGuard disk/ACPI compatibility) when present.
pub fn discover_managed_wine(runners_dir: &Path) -> Option<ResolvedWine> {
    let custom_root = runners_dir.join(CUSTOM_WINE_RUNNER_NAME);
    let custom_bin = custom_root.join("bin/wine");
    if custom_bin.is_file() && is_executable(&custom_bin) {
        return Some(ResolvedWine {
            binary: custom_bin,
            source: WineSource::Managed,
            root: Some(custom_root),
        });
    }

    let direct_bin = runners_dir.join("bin/wine");
    if direct_bin.is_file() && is_executable(&direct_bin) {
        return Some(ResolvedWine {
            binary: direct_bin,
            source: WineSource::Managed,
            root: Some(runners_dir.to_path_buf()),
        });
    }

    let entries = fs::read_dir(runners_dir).ok()?;
    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && !p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.'))
        })
        .collect();

    // Reverse lexicographical sort prefers newer release tags (e.g. wine-10.x over wine-9.x).
    candidates.sort();
    candidates.reverse();

    for root in candidates {
        let bin = root.join("bin/wine");
        if bin.is_file() && is_executable(&bin) {
            return Some(ResolvedWine {
                binary: bin,
                source: WineSource::Managed,
                root: Some(root),
            });
        }
    }

    None
}

/// Ensures a usable Wine binary exists; downloads a portable WoW64 build if missing or forced.
pub fn ensure_wine_runner(
    paths: &ProvisionPaths,
    env: &BTreeMap<String, String>,
    force_install: bool,
    reporter: &mut dyn ProgressReporter,
) -> Result<ResolvedWine, RuntimeError> {
    if !force_install {
        if let Some(found) = resolve_wine_runner(paths, env) {
            reporter.report(&ProvisionProgress {
                component: ProvisionComponent::WineRunner,
                stage: ProvisionStage::Completed,
                percent: Some(100),
                downloaded_bytes: 0,
                total_bytes: None,
                message: format!(
                    "Using {} Wine: {}",
                    found.source.as_str(),
                    found.binary.display()
                ),
            });
            return Ok(found);
        }
    }

    let result = provision_wine_runner(paths, env, reporter)?;
    Ok(ResolvedWine {
        binary: result.binary_or_marker,
        source: WineSource::Managed,
        root: Some(result.install_dir),
    })
}

/// Downloads and extracts a portable Linux WoW64 Wine release into `runners/`.
/// Prefers the project's `wine-sro-custom` release (MaxiGuard disk/ACPI support) and falls back
/// to `Kron4ek/Wine-Builds` if unavailable.
pub fn provision_wine_runner(
    paths: &ProvisionPaths,
    env: &BTreeMap<String, String>,
    reporter: &mut dyn ProgressReporter,
) -> Result<ProvisionResult, RuntimeError> {
    let explicit_url = env
        .get("SRO_WINE_RELEASES_URL")
        .map(String::as_str)
        .filter(|s| !s.is_empty());

    let candidate_urls: Vec<&str> = match explicit_url {
        Some(url) => vec![url],
        None => vec![DEFAULT_CUSTOM_WINE_RELEASES_API, DEFAULT_WINE_RELEASES_API],
    };

    let mut last_err: Option<RuntimeError> = None;
    let mut selected: Option<(ReleaseMetadata, ReleaseAsset)> = None;

    for api_url in candidate_urls {
        let label = if api_url == DEFAULT_CUSTOM_WINE_RELEASES_API {
            "wine-sro-custom (MaxiGuard/KGuard)"
        } else {
            "portable Wine WoW64"
        };
        reporter.report(&ProvisionProgress {
            component: ProvisionComponent::WineRunner,
            stage: ProvisionStage::FetchingMetadata,
            percent: Some(0),
            downloaded_bytes: 0,
            total_bytes: None,
            message: format!("Fetching {label} release metadata"),
        });

        let json = match fetch_text(api_url, env) {
            Ok(j) => j,
            Err(err) => {
                last_err = Some(err);
                continue;
            }
        };
        let Some(release) = parse_github_release_json(&json) else {
            last_err = Some(RuntimeError::Provision(
                "failed to parse GitHub release metadata for Wine".to_string(),
            ));
            continue;
        };
        let Some(asset) = select_wine_wow64_asset(&release).cloned() else {
            last_err = Some(RuntimeError::Provision(format!(
                "no compatible Linux amd64 WoW64 archive found in release {}",
                release.tag_name
            )));
            continue;
        };
        selected = Some((release, asset));
        break;
    }

    let (release, asset) = selected.ok_or_else(|| {
        last_err.unwrap_or_else(|| {
            RuntimeError::Provision("failed to resolve any Wine runner release".to_string())
        })
    })?;

    let runner_dir_name = if asset
        .name
        .to_ascii_lowercase()
        .contains(CUSTOM_WINE_RUNNER_NAME)
        || release.tag_name == CUSTOM_WINE_RUNNER_NAME
    {
        CUSTOM_WINE_RUNNER_NAME.to_string()
    } else {
        sanitize_dir_component(&format!("wine-{}", release.tag_name))
    };
    let install_dir = paths.runners_dir().join(runner_dir_name);
    let archive_path = paths.cache_dir().join(&asset.name);

    download_file_with_progress(
        &asset.download_url,
        &archive_path,
        asset.size,
        ProvisionComponent::WineRunner,
        env,
        reporter,
    )?;

    extract_archive_atomically(
        &archive_path,
        &install_dir,
        ProvisionComponent::WineRunner,
        env,
        reporter,
        |staging| {
            let wine_bin = staging.join("bin/wine");
            if wine_bin.is_file() {
                Ok(wine_bin)
            } else {
                Err(RuntimeError::Provision(
                    "extracted Wine archive does not contain bin/wine".to_string(),
                ))
            }
        },
    )?;

    let _ = fs::remove_file(&archive_path);
    write_release_meta(&install_dir, &release.tag_name, &asset.name, &asset.download_url)?;

    let wine_bin = install_dir.join("bin/wine");
    reporter.report(&ProvisionProgress {
        component: ProvisionComponent::WineRunner,
        stage: ProvisionStage::Completed,
        percent: Some(100),
        downloaded_bytes: asset.size.unwrap_or(0),
        total_bytes: asset.size,
        message: format!(
            "Installed portable Wine {} at {}",
            release.tag_name,
            install_dir.display()
        ),
    });

    let asset_name = asset.name.clone();
    Ok(ProvisionResult {
        component: ProvisionComponent::WineRunner,
        tag_name: release.tag_name,
        asset_name,
        install_dir,
        binary_or_marker: wine_bin,
    })
}

/// Ensures DXVK DLLs are installed in `<data_root>/dxvk`; downloads latest `doitsujin/dxvk` if missing or forced.
pub fn ensure_dxvk(
    paths: &ProvisionPaths,
    env: &BTreeMap<String, String>,
    force_install: bool,
    reporter: &mut dyn ProgressReporter,
) -> Result<PathBuf, RuntimeError> {
    let managed_dxvk = paths.dxvk_dir();
    if !force_install && discover_dxvk_in_candidates(std::slice::from_ref(&managed_dxvk)).is_some() {
        reporter.report(&ProvisionProgress {
            component: ProvisionComponent::Dxvk,
            stage: ProvisionStage::Completed,
            percent: Some(100),
            downloaded_bytes: 0,
            total_bytes: None,
            message: format!("Using managed DXVK at {}", managed_dxvk.display()),
        });
        return Ok(managed_dxvk);
    }

    let result = provision_dxvk(paths, env, reporter)?;
    Ok(result.install_dir)
}

/// Downloads and extracts the latest official `doitsujin/dxvk` release into `<data_root>/dxvk/`.
pub fn provision_dxvk(
    paths: &ProvisionPaths,
    env: &BTreeMap<String, String>,
    reporter: &mut dyn ProgressReporter,
) -> Result<ProvisionResult, RuntimeError> {
    let api_url = env
        .get("SRO_DXVK_RELEASES_URL")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_DXVK_RELEASES_API);

    reporter.report(&ProvisionProgress {
        component: ProvisionComponent::Dxvk,
        stage: ProvisionStage::FetchingMetadata,
        percent: Some(0),
        downloaded_bytes: 0,
        total_bytes: None,
        message: "Fetching latest official DXVK release metadata".to_string(),
    });

    let json = fetch_text(api_url, env)?;
    let release = parse_github_release_json(&json).ok_or_else(|| {
        RuntimeError::Provision("failed to parse GitHub release metadata for DXVK".to_string())
    })?;
    let asset = select_dxvk_asset(&release).ok_or_else(|| {
        RuntimeError::Provision(format!(
            "no compatible DXVK .tar.gz archive found in release {}",
            release.tag_name
        ))
    })?;

    let install_dir = paths.dxvk_dir();
    let archive_path = paths.cache_dir().join(&asset.name);

    download_file_with_progress(
        &asset.download_url,
        &archive_path,
        asset.size,
        ProvisionComponent::Dxvk,
        env,
        reporter,
    )?;

    extract_archive_atomically(
        &archive_path,
        &install_dir,
        ProvisionComponent::Dxvk,
        env,
        reporter,
        |staging| {
            let d3d9_x32 = staging.join("x32/d3d9.dll");
            if d3d9_x32.is_file() {
                Ok(d3d9_x32)
            } else {
                Err(RuntimeError::Provision(
                    "extracted DXVK archive does not contain x32/d3d9.dll".to_string(),
                ))
            }
        },
    )?;

    let _ = fs::remove_file(&archive_path);
    write_release_meta(&install_dir, &release.tag_name, &asset.name, &asset.download_url)?;

    let d3d9_marker = install_dir.join("x32/d3d9.dll");
    reporter.report(&ProvisionProgress {
        component: ProvisionComponent::Dxvk,
        stage: ProvisionStage::Completed,
        percent: Some(100),
        downloaded_bytes: asset.size.unwrap_or(0),
        total_bytes: asset.size,
        message: format!(
            "Installed DXVK {} at {}",
            release.tag_name,
            install_dir.display()
        ),
    });

    let asset_name = asset.name.clone();
    Ok(ProvisionResult {
        component: ProvisionComponent::Dxvk,
        tag_name: release.tag_name,
        asset_name,
        install_dir,
        binary_or_marker: d3d9_marker,
    })
}

/// Selects the best Linux x86_64/amd64 WoW64 Wine archive from a GitHub release.
pub fn select_wine_wow64_asset(release: &ReleaseMetadata) -> Option<&ReleaseAsset> {
    let candidates: Vec<&ReleaseAsset> = release
        .assets
        .iter()
        .filter(|a| {
            let lower = a.name.to_ascii_lowercase();
            let is_tar = lower.ends_with(".tar.xz") || lower.ends_with(".tar.gz");
            let excluded = lower.contains("arm64")
                || lower.contains("aarch64")
                || lower.contains("sha256")
                || lower.contains(".asc")
                || lower.contains("src");
            is_tar && !excluded
        })
        .collect();

    let patterns: &[&[&str]] = &[
        &["wine-sro-custom", "x86_64"],
        &["wine-sro-custom"],
        &["staging-tkg", "amd64", "wow64"],
        &["staging", "amd64", "wow64"],
        &["amd64", "wow64"],
        &["x86_64", "wow64"],
        &["wow64"],
        &["staging-tkg", "amd64"],
        &["wine-ge", "x86_64"],
        &["amd64"],
    ];

    for required_tokens in patterns {
        if let Some(asset) = candidates.iter().find(|a| {
            let lower = a.name.to_ascii_lowercase();
            required_tokens.iter().all(|tok| lower.contains(tok))
        }) {
            return Some(*asset);
        }
    }

    None
}

/// Selects the official `doitsujin/dxvk` binary tarball (`dxvk-*.tar.gz`, non-native).
pub fn select_dxvk_asset(release: &ReleaseMetadata) -> Option<&ReleaseAsset> {
    release.assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.starts_with("dxvk-")
            && lower.ends_with(".tar.gz")
            && !lower.contains("native")
            && !lower.contains("sha256")
            && !lower.contains("src")
    })
}

fn fetch_text(url: &str, env: &BTreeMap<String, String>) -> Result<String, RuntimeError> {
    let output = if let Some(curl) = resolve_binary("curl", env) {
        Command::new(curl)
            .args([
                "-fsSL",
                "-H",
                "Accept: application/vnd.github+json",
                "-H",
                &format!("User-Agent: {USER_AGENT}"),
                url,
            ])
            .output()
            .map_err(|err| RuntimeError::Provision(format!("failed to run curl: {err}")))?
    } else if let Some(wget) = resolve_binary("wget", env) {
        Command::new(wget)
            .args([
                "-qO-",
                "--header=Accept: application/vnd.github+json",
                &format!("--header=User-Agent: {USER_AGENT}"),
                url,
            ])
            .output()
            .map_err(|err| RuntimeError::Provision(format!("failed to run wget: {err}")))?
    } else {
        return Err(RuntimeError::Provision(
            "neither curl nor wget was found in PATH".to_string(),
        ));
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(RuntimeError::Provision(format!(
            "HTTP request to {url} failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }

    String::from_utf8(output.stdout)
        .map_err(|err| RuntimeError::Provision(format!("invalid UTF-8 response from {url}: {err}")))
}

fn download_file_with_progress(
    url: &str,
    dest_path: &Path,
    expected_size: Option<u64>,
    component: ProvisionComponent,
    env: &BTreeMap<String, String>,
    reporter: &mut dyn ProgressReporter,
) -> Result<(), RuntimeError> {
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let part_path = dest_path.with_extension("part");
    let _ = fs::remove_file(&part_path);

    let mut cmd = if let Some(curl) = resolve_binary("curl", env) {
        let mut c = Command::new(curl);
        c.args(["-fsSL", "-H", &format!("User-Agent: {USER_AGENT}"), url]);
        c
    } else if let Some(wget) = resolve_binary("wget", env) {
        let mut c = Command::new(wget);
        c.args([
            "-qO-",
            &format!("--header=User-Agent: {USER_AGENT}"),
            url,
        ]);
        c
    } else {
        return Err(RuntimeError::Provision(
            "neither curl nor wget was found in PATH".to_string(),
        ));
    };

    reporter.report(&ProvisionProgress {
        component,
        stage: ProvisionStage::Downloading,
        percent: Some(0),
        downloaded_bytes: 0,
        total_bytes: expected_size,
        message: format!("Downloading {}", dest_path.file_name().unwrap_or_default().to_string_lossy()),
    });

    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| RuntimeError::Provision(format!("failed to start download: {err}")))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| RuntimeError::Provision("failed to capture download stream".to_string()))?;

    let mut out_file = File::create(&part_path)?;
    let mut buf = [0u8; DOWNLOAD_CHUNK_BYTES];
    let mut downloaded: u64 = 0;
    let mut last_percent: Option<u8> = Some(0);
    let mut next_unknown_report = UNKNOWN_TOTAL_REPORT_STEP;

    loop {
        let read_res = stdout.read(&mut buf);
        match read_res {
            Ok(0) => break,
            Ok(n) => {
                if let Err(err) = out_file.write_all(&buf[..n]) {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = fs::remove_file(&part_path);
                    return Err(err.into());
                }
                downloaded = downloaded.saturating_add(n as u64);

                if let Some(total) = expected_size.filter(|&t| t > 0) {
                    let pct = ((downloaded.saturating_mul(100)) / total).min(100) as u8;
                    if last_percent != Some(pct) {
                        last_percent = Some(pct);
                        reporter.report(&ProvisionProgress {
                            component,
                            stage: ProvisionStage::Downloading,
                            percent: Some(pct),
                            downloaded_bytes: downloaded,
                            total_bytes: Some(total),
                            message: format!(
                                "Downloading {} ({pct}%)",
                                dest_path.file_name().unwrap_or_default().to_string_lossy()
                            ),
                        });
                    }
                } else if downloaded >= next_unknown_report {
                    next_unknown_report = downloaded.saturating_add(UNKNOWN_TOTAL_REPORT_STEP);
                    reporter.report(&ProvisionProgress {
                        component,
                        stage: ProvisionStage::Downloading,
                        percent: None,
                        downloaded_bytes: downloaded,
                        total_bytes: None,
                        message: format!(
                            "Downloading {} ({:.1} MiB)",
                            dest_path.file_name().unwrap_or_default().to_string_lossy(),
                            downloaded as f64 / (1024.0 * 1024.0)
                        ),
                    });
                }
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&part_path);
                return Err(err.into());
            }
        }
    }

    out_file.flush()?;
    drop(out_file);

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let _ = fs::remove_file(&part_path);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(RuntimeError::Provision(format!(
            "download failed for {url} ({}): {}",
            output.status,
            stderr.trim()
        )));
    }

    if let Some(expected) = expected_size.filter(|&t| t > 0) {
        if downloaded != expected {
            let _ = fs::remove_file(&part_path);
            return Err(RuntimeError::Provision(format!(
                "incomplete download for {url}: got {downloaded} bytes, expected {expected}"
            )));
        }
    }

    fs::rename(&part_path, dest_path)?;
    Ok(())
}

fn extract_archive_atomically<F>(
    archive_path: &Path,
    final_dir: &Path,
    component: ProvisionComponent,
    env: &BTreeMap<String, String>,
    reporter: &mut dyn ProgressReporter,
    validate: F,
) -> Result<PathBuf, RuntimeError>
where
    F: FnOnce(&Path) -> Result<PathBuf, RuntimeError>,
{
    let tar_bin = resolve_binary("tar", env)
        .ok_or_else(|| RuntimeError::Provision("tar binary not found in PATH".to_string()))?;

    let archive_name = archive_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lower = archive_name.to_ascii_lowercase();
    let tar_flag = if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        "-xzf"
    } else if lower.ends_with(".tar.xz") {
        "-xJf"
    } else {
        return Err(RuntimeError::Provision(format!(
            "unsupported archive format: {archive_name}"
        )));
    };

    let parent = final_dir.parent().ok_or_else(|| {
        RuntimeError::Provision(format!("invalid install path: {}", final_dir.display()))
    })?;
    fs::create_dir_all(parent)?;

    let pid = std::process::id();
    let dir_name = final_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "payload".to_string());
    let staging_dir = parent.join(format!(".staging-{dir_name}-{pid}"));
    let backup_dir = parent.join(format!(".backup-{dir_name}-{pid}"));

    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&staging_dir)?;

    reporter.report(&ProvisionProgress {
        component,
        stage: ProvisionStage::Extracting,
        percent: Some(0),
        downloaded_bytes: 0,
        total_bytes: None,
        message: format!("Extracting {archive_name}"),
    });

    let output = Command::new(tar_bin)
        .arg(tar_flag)
        .arg(archive_path)
        .arg("-C")
        .arg(&staging_dir)
        .arg("--strip-components=1")
        .output()
        .map_err(|err| RuntimeError::Provision(format!("failed to run tar: {err}")))?;

    if !output.status.success() {
        let _ = fs::remove_dir_all(&staging_dir);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(RuntimeError::Provision(format!(
            "tar extraction failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }

    let validated = match validate(&staging_dir) {
        Ok(path) => path,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err);
        }
    };

    if backup_dir.exists() {
        let _ = fs::remove_dir_all(&backup_dir);
    }

    let moved_old = if final_dir.exists() {
        fs::rename(final_dir, &backup_dir)?;
        true
    } else {
        false
    };

    if let Err(err) = fs::rename(&staging_dir, final_dir) {
        if moved_old {
            let _ = fs::rename(&backup_dir, final_dir);
        }
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err.into());
    }

    if moved_old {
        let _ = fs::remove_dir_all(&backup_dir);
    }

    reporter.report(&ProvisionProgress {
        component,
        stage: ProvisionStage::Extracting,
        percent: Some(100),
        downloaded_bytes: 0,
        total_bytes: None,
        message: format!("Extracted {archive_name}"),
    });

    Ok(validated)
}

fn write_release_meta(
    install_dir: &Path,
    tag_name: &str,
    asset_name: &str,
    download_url: &str,
) -> Result<(), RuntimeError> {
    let content = format!(
        "tag_name={tag_name}\nasset_name={asset_name}\ndownload_url={download_url}\n"
    );
    fs::write(install_dir.join(RELEASE_META_FILE), content)?;
    Ok(())
}

fn sanitize_dir_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "runner".to_string()
    } else {
        trimmed.to_string()
    }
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

/// Parses GitHub Releases API JSON (`tag_name` and `assets[]`) without external JSON crates.
pub fn parse_github_release_json(json: &str) -> Option<ReleaseMetadata> {
    let mut parser = JsonCursor::new(json);
    parser.skip_ws();
    if !parser.consume_byte(b'{') {
        return None;
    }

    let mut tag_name: Option<String> = None;
    let mut assets: Vec<ReleaseAsset> = Vec::new();

    loop {
        parser.skip_ws();
        if parser.consume_byte(b'}') {
            break;
        }
        let key = parser.parse_string()?;
        parser.skip_ws();
        if !parser.consume_byte(b':') {
            return None;
        }
        parser.skip_ws();

        match key.as_str() {
            "tag_name" => tag_name = Some(parser.parse_string()?),
            "assets" => assets = parser.parse_assets_array()?,
            _ => parser.skip_value()?,
        }

        parser.skip_ws();
        if parser.consume_byte(b',') {
            continue;
        }
        if parser.consume_byte(b'}') {
            break;
        }
        return None;
    }

    Some(ReleaseMetadata {
        tag_name: tag_name?,
        assets,
    })
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn consume_byte(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        if !self.consume_byte(b'"') {
            return None;
        }
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Some(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = std::str::from_utf8(self.bytes.get(self.pos..self.pos + 4)?).ok()?;
                            let code = u32::from_str_radix(hex, 16).ok()?;
                            self.pos += 4;
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            }
                        }
                        _ => return None,
                    }
                }
                _ => {
                    // Preserve UTF-8 sequences cleanly.
                    let start = self.pos - 1;
                    let ch = std::str::from_utf8(&self.bytes[start..]).ok()?.chars().next()?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        None
    }

    fn parse_u64(&mut self) -> Option<u64> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return None;
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()?
            .parse::<u64>()
            .ok()
    }

    fn parse_assets_array(&mut self) -> Option<Vec<ReleaseAsset>> {
        if !self.consume_byte(b'[') {
            return None;
        }
        let mut assets = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_byte(b']') {
                break;
            }
            if let Some(asset) = self.parse_asset_object()? {
                assets.push(asset);
            }
            self.skip_ws();
            if self.consume_byte(b',') {
                continue;
            }
            if self.consume_byte(b']') {
                break;
            }
            return None;
        }
        Some(assets)
    }

    fn parse_asset_object(&mut self) -> Option<Option<ReleaseAsset>> {
        if !self.consume_byte(b'{') {
            return None;
        }
        let mut name: Option<String> = None;
        let mut download_url: Option<String> = None;
        let mut size: Option<u64> = None;

        loop {
            self.skip_ws();
            if self.consume_byte(b'}') {
                break;
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if !self.consume_byte(b':') {
                return None;
            }
            self.skip_ws();

            match key.as_str() {
                "name" => name = Some(self.parse_string()?),
                "browser_download_url" => download_url = Some(self.parse_string()?),
                "size" => size = self.parse_u64(),
                _ => self.skip_value()?,
            }

            self.skip_ws();
            if self.consume_byte(b',') {
                continue;
            }
            if self.consume_byte(b'}') {
                break;
            }
            return None;
        }

        match (name, download_url) {
            (Some(name), Some(download_url)) => Some(Some(ReleaseAsset {
                name,
                download_url,
                size,
            })),
            _ => Some(None),
        }
    }

    fn skip_value(&mut self) -> Option<()> {
        self.skip_ws();
        match self.peek()? {
            b'"' => {
                let _ = self.parse_string()?;
                Some(())
            }
            b'{' => {
                self.pos += 1;
                loop {
                    self.skip_ws();
                    if self.consume_byte(b'}') {
                        return Some(());
                    }
                    let _ = self.parse_string()?;
                    self.skip_ws();
                    if !self.consume_byte(b':') {
                        return None;
                    }
                    self.skip_value()?;
                    self.skip_ws();
                    if self.consume_byte(b',') {
                        continue;
                    }
                    if self.consume_byte(b'}') {
                        return Some(());
                    }
                    return None;
                }
            }
            b'[' => {
                self.pos += 1;
                loop {
                    self.skip_ws();
                    if self.consume_byte(b']') {
                        return Some(());
                    }
                    self.skip_value()?;
                    self.skip_ws();
                    if self.consume_byte(b',') {
                        continue;
                    }
                    if self.consume_byte(b']') {
                        return Some(());
                    }
                    return None;
                }
            }
            _ => {
                let start = self.pos;
                while let Some(b) = self.peek() {
                    if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                        break;
                    }
                    self.pos += 1;
                }
                if self.pos == start {
                    None
                } else {
                    Some(())
                }
            }
        }
    }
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
        let dir = std::env::temp_dir().join(format!("sro_provision_test_{nanos}_{label}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_github_release_json_ignoring_nested_uploader_name() {
        let sample = r#"{
            "id": 12345,
            "tag_name": "v2.6.1",
            "draft": false,
            "assets": [
                {
                    "id": 1,
                    "uploader": { "login": "bot", "name": "wrong-name" },
                    "name": "dxvk-native-2.6.1-steamrt-sniper.tar.gz",
                    "size": 9999,
                    "browser_download_url": "https://example.invalid/dxvk-native.tar.gz"
                },
                {
                    "id": 2,
                    "uploader": { "login": "doitsujin", "name": "author" },
                    "name": "dxvk-2.6.1.tar.gz",
                    "size": 10485760,
                    "browser_download_url": "https://example.invalid/dxvk-2.6.1.tar.gz"
                }
            ]
        }"#;

        let release = parse_github_release_json(sample).unwrap();
        assert_eq!(release.tag_name, "v2.6.1");
        assert_eq!(release.assets.len(), 2);

        let selected = select_dxvk_asset(&release).unwrap();
        assert_eq!(selected.name, "dxvk-2.6.1.tar.gz");
        assert_eq!(selected.size, Some(10_485_760));
        assert_eq!(
            selected.download_url,
            "https://example.invalid/dxvk-2.6.1.tar.gz"
        );
    }

    #[test]
    fn selects_staging_tkg_amd64_wow64_wine_asset() {
        let release = ReleaseMetadata {
            tag_name: "10.3".to_string(),
            assets: vec![
                ReleaseAsset {
                    name: "wine-10.3-x86.tar.xz".to_string(),
                    download_url: "https://example.invalid/x86.tar.xz".to_string(),
                    size: Some(100),
                },
                ReleaseAsset {
                    name: "wine-10.3-amd64-wow64.tar.xz".to_string(),
                    download_url: "https://example.invalid/amd64-wow64.tar.xz".to_string(),
                    size: Some(200),
                },
                ReleaseAsset {
                    name: "wine-10.3-staging-tkg-amd64-wow64.tar.xz".to_string(),
                    download_url: "https://example.invalid/tkg-wow64.tar.xz".to_string(),
                    size: Some(300),
                },
                ReleaseAsset {
                    name: "wine-10.3-staging-tkg-arm64.tar.xz".to_string(),
                    download_url: "https://example.invalid/arm64.tar.xz".to_string(),
                    size: Some(400),
                },
            ],
        };

        let asset = select_wine_wow64_asset(&release).unwrap();
        assert_eq!(asset.name, "wine-10.3-staging-tkg-amd64-wow64.tar.xz");
    }

    #[cfg(unix)]
    #[test]
    fn resolves_managed_wine_before_system_wine_and_prefers_newer_tag() {
        use std::os::unix::fs::PermissionsExt;

        let root = create_temp_dir("wine_priority");
        let paths = ProvisionPaths::from_data_root(root.join("data"));
        let old_wine = paths.runners_dir().join("wine-9.20/bin/wine");
        let new_wine = paths.runners_dir().join("wine-9.22/bin/wine");
        let sys_dir = root.join("sysbin");
        let sys_wine = sys_dir.join("wine");

        fs::create_dir_all(sys_dir.clone()).unwrap();
        fs::write(&sys_wine, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&sys_wine, fs::Permissions::from_mode(0o755)).unwrap();

        let mut env = BTreeMap::new();
        env.insert("PATH".to_string(), sys_dir.to_string_lossy().into_owned());

        // Without managed runners, falls back to system wine.
        let resolved_sys = resolve_wine_runner(&paths, &env).unwrap();
        assert_eq!(resolved_sys.source, WineSource::System);
        assert_eq!(resolved_sys.binary, sys_wine);

        // Once managed runners exist, managed runner wins over system wine.
        fs::create_dir_all(old_wine.parent().unwrap()).unwrap();
        fs::create_dir_all(new_wine.parent().unwrap()).unwrap();
        fs::write(&old_wine, b"#!/bin/sh\n").unwrap();
        fs::write(&new_wine, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&old_wine, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&new_wine, fs::Permissions::from_mode(0o755)).unwrap();

        let resolved_managed = resolve_wine_runner(&paths, &env).unwrap();
        assert_eq!(resolved_managed.source, WineSource::Managed);
        assert_eq!(resolved_managed.binary, new_wine);

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn extracts_dxvk_tar_gz_atomically_and_reports_progress() {
        let root = create_temp_dir("tar_extract");
        let src_pkg = root.join("dxvk-2.6.1");
        fs::create_dir_all(src_pkg.join("x32")).unwrap();
        fs::create_dir_all(src_pkg.join("x64")).unwrap();
        fs::write(src_pkg.join("x32/d3d9.dll"), b"d3d9-32").unwrap();
        fs::write(src_pkg.join("x64/d3d9.dll"), b"d3d9-64").unwrap();

        let archive = root.join("dxvk-2.6.1.tar.gz");
        let status = Command::new("tar")
            .args(["-czf"])
            .arg(&archive)
            .args(["-C"])
            .arg(&root)
            .arg("dxvk-2.6.1")
            .status()
            .unwrap();
        assert!(status.success());

        let install_dir = root.join("data/dxvk");
        let mut env = BTreeMap::new();
        env.insert(
            "PATH".to_string(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
        );

        let mut events = Vec::new();
        let mut reporter = FnProgressReporter(|ev: &ProvisionProgress| {
            events.push(ev.clone());
        });

        extract_archive_atomically(
            &archive,
            &install_dir,
            ProvisionComponent::Dxvk,
            &env,
            &mut reporter,
            |staging| {
                let d3d9 = staging.join("x32/d3d9.dll");
                if d3d9.is_file() {
                    Ok(d3d9)
                } else {
                    Err(RuntimeError::Provision("missing d3d9.dll".into()))
                }
            },
        )
        .unwrap();

        assert_eq!(
            fs::read(install_dir.join("x32/d3d9.dll")).unwrap(),
            b"d3d9-32"
        );
        assert_eq!(
            fs::read(install_dir.join("x64/d3d9.dll")).unwrap(),
            b"d3d9-64"
        );
        assert!(events
            .iter()
            .any(|e| e.stage == ProvisionStage::Extracting && e.percent == Some(0)));
        assert!(events
            .iter()
            .any(|e| e.stage == ProvisionStage::Extracting && e.percent == Some(100)));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prefers_wine_sro_custom_asset_and_installed_runner() {
        let release = ReleaseMetadata {
            tag_name: "wine-sro-custom".to_string(),
            assets: vec![
                ReleaseAsset {
                    name: "wine-10.0-amd64-wow64.tar.xz".to_string(),
                    download_url: "https://example.invalid/stock.tar.xz".to_string(),
                    size: Some(100),
                },
                ReleaseAsset {
                    name: "wine-sro-custom-x86_64.tar.xz".to_string(),
                    download_url: "https://example.invalid/custom.tar.xz".to_string(),
                    size: Some(200),
                },
            ],
        };
        assert_eq!(
            select_wine_wow64_asset(&release).map(|a| a.name.as_str()),
            Some("wine-sro-custom-x86_64.tar.xz")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let root = create_temp_dir("custom_runner_prio");
            let runners = root.join("runners");
            let newer_lex = runners.join("z-wine-99.0/bin");
            let custom = runners.join("wine-sro-custom/bin");
            fs::create_dir_all(&newer_lex).unwrap();
            fs::create_dir_all(&custom).unwrap();
            for p in [newer_lex.join("wine"), custom.join("wine")] {
                fs::write(&p, b"#!/bin/sh\n").unwrap();
                fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
            }

            let found = discover_managed_wine(&runners).unwrap();
            assert_eq!(found.binary, custom.join("wine"));

            let _ = fs::remove_dir_all(&root);
        }
    }
}
