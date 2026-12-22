use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::Duration;

use sro_core::{should_enable_splash, write_splash_message, SplashMessage};
use tracing::warn;

use crate::prefix::{resolve_binary, wait_child_with_timeout};
use crate::provisioner::{ProgressReporter, ProvisionProgress, ProvisionStage, TracingProgressReporter};

const SPLASH_REAP_TIMEOUT: Duration = Duration::from_secs(2);

struct SplashProcess {
    child: Child,
    stdin: Option<ChildStdin>,
}

/// Optional IPC client managing a short-lived `sro-splash` child process over `stdin`.
pub struct SplashClient {
    process: Option<SplashProcess>,
}

impl Default for SplashClient {
    fn default() -> Self {
        Self::disabled()
    }
}

impl SplashClient {
    pub const fn disabled() -> Self {
        Self { process: None }
    }

    pub fn is_active(&self) -> bool {
        self.process.is_some()
    }

    /// Spawns `sro-splash` only when `--no-splash` is absent and a display server is available.
    pub fn maybe_spawn(
        env: &BTreeMap<String, String>,
        no_splash: bool,
        title: &str,
        server: Option<&str>,
    ) -> Self {
        if !should_enable_splash(env, no_splash) {
            return Self::disabled();
        }

        let Some(binary) = resolve_splash_binary(env) else {
            warn!("sro-splash binary not found beside sro-runtime or in PATH; continuing without splash");
            return Self::disabled();
        };

        let mut client = Self::spawn_binary(&binary);
        if client.is_active() {
            client.send(&SplashMessage::Init {
                title: title.to_string(),
                subtitle: Some("Linux Runtime".to_string()),
                server: server.map(str::to_string),
            });
        }
        client
    }

    /// Spawns a specific splash executable (also used by integration tests).
    pub fn spawn_binary(binary: &Path) -> Self {
        match Command::new(binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                let stdin = child.stdin.take();
                Self {
                    process: Some(SplashProcess { child, stdin }),
                }
            }
            Err(err) => {
                warn!(binary = %binary.display(), error = %err, "failed to launch sro-splash; continuing headless");
                Self::disabled()
            }
        }
    }

    pub fn send(&mut self, msg: &SplashMessage) {
        let Some(proc) = self.process.as_mut() else {
            return;
        };
        let Some(stdin) = proc.stdin.as_mut() else {
            return;
        };
        if let Err(err) = write_splash_message(stdin, msg) {
            warn!(error = %err, "lost IPC pipe to sro-splash; closing splash handle");
            self.reap();
        }
    }

    pub fn progress(
        &mut self,
        stage: &str,
        percent: Option<u8>,
        message: impl Into<String>,
        detail: Option<String>,
    ) {
        self.send(&SplashMessage::Progress {
            stage: stage.to_string(),
            percent,
            message: message.into(),
            detail,
        });
    }

    /// Signals completion and waits for `sro-splash` to exit so zero memory remains allocated.
    pub fn finish(&mut self, message: Option<String>) {
        if self.process.is_some() {
            self.send(&SplashMessage::Done { message });
            self.reap();
        }
    }

    /// Signals failure and reaps `sro-splash`.
    pub fn fail(&mut self, message: impl Into<String>) {
        if self.process.is_some() {
            self.send(&SplashMessage::Error {
                message: message.into(),
            });
            self.reap();
        }
    }

    fn reap(&mut self) {
        if let Some(mut proc) = self.process.take() {
            drop(proc.stdin.take());
            if let Ok(None) = wait_child_with_timeout(proc.child, SPLASH_REAP_TIMEOUT) {
                warn!("sro-splash did not exit within 2s and was terminated");
            }
        }
    }
}

impl Drop for SplashClient {
    fn drop(&mut self) {
        self.reap();
    }
}

/// Forwards `ProvisionProgress` events to both `tracing` logs and `sro-splash` IPC.
pub struct SplashProgressReporter<'a> {
    tracing: TracingProgressReporter,
    splash: &'a mut SplashClient,
}

impl<'a> SplashProgressReporter<'a> {
    pub fn new(splash: &'a mut SplashClient) -> Self {
        Self {
            tracing: TracingProgressReporter::default(),
            splash,
        }
    }
}

impl ProgressReporter for SplashProgressReporter<'_> {
    fn report(&mut self, event: &ProvisionProgress) {
        self.tracing.report(event);
        if self.splash.is_active() {
            self.splash.send(&provision_event_to_splash(event));
        }
    }
}

/// Converts a `ProvisionProgress` update into a `SplashMessage::Progress` IPC payload.
pub fn provision_event_to_splash(event: &ProvisionProgress) -> SplashMessage {
    let stage = format!("{}-{}", event.component.as_str(), event.stage.as_str());
    let detail = if matches!(event.stage, ProvisionStage::Downloading) && event.downloaded_bytes > 0
    {
        Some(match event.total_bytes.filter(|&t| t > 0) {
            Some(total) => format!(
                "{:.1} MiB / {:.1} MiB",
                event.downloaded_bytes as f64 / (1024.0 * 1024.0),
                total as f64 / (1024.0 * 1024.0)
            ),
            None => format!(
                "{:.1} MiB downloaded",
                event.downloaded_bytes as f64 / (1024.0 * 1024.0)
            ),
        })
    } else {
        None
    };

    SplashMessage::Progress {
        stage,
        percent: event.percent,
        message: event.message.clone(),
        detail,
    }
}

/// Resolves `sro-splash` beside the current executable first, then via `PATH`.
pub fn resolve_splash_binary(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("sro-splash");
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    resolve_binary("sro-splash", env)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provisioner::ProvisionComponent;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn maps_provision_download_event_with_mib_detail() {
        let ev = ProvisionProgress {
            component: ProvisionComponent::Dxvk,
            stage: ProvisionStage::Downloading,
            percent: Some(50),
            downloaded_bytes: 5 * 1024 * 1024,
            total_bytes: Some(10 * 1024 * 1024),
            message: "Downloading dxvk.tar.gz (50%)".to_string(),
        };
        assert_eq!(
            provision_event_to_splash(&ev),
            SplashMessage::Progress {
                stage: "dxvk-downloading".to_string(),
                percent: Some(50),
                message: "Downloading dxvk.tar.gz (50%)".to_string(),
                detail: Some("5.0 MiB / 10.0 MiB".to_string()),
            }
        );
    }

    #[test]
    fn maybe_spawn_skips_process_when_headless_or_disabled() {
        let empty = BTreeMap::new();
        assert!(!SplashClient::maybe_spawn(&empty, false, "SRO", None).is_active());

        let mut gui = BTreeMap::new();
        gui.insert("DISPLAY".to_string(), ":0".to_string());
        assert!(!SplashClient::maybe_spawn(&gui, true, "SRO", None).is_active());
    }

    #[cfg(unix)]
    #[test]
    fn streams_json_lines_over_stdin_pipe_and_reaps_cleanly() {
        use std::os::unix::fs::PermissionsExt;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sro_splash_pipe_test_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let log_file = dir.join("received.jsonl");
        let fake_bin = dir.join("fake-splash.sh");
        fs::write(
            &fake_bin,
            format!("#!/bin/sh\ncat > \"{}\"\n", log_file.display()),
        )
        .unwrap();
        fs::set_permissions(&fake_bin, fs::Permissions::from_mode(0o755)).unwrap();

        let mut client = SplashClient::spawn_binary(&fake_bin);
        assert!(client.is_active());
        client.progress("gpu", Some(10), "GPU selected", Some("NVIDIA".into()));
        let mut reporter = SplashProgressReporter::new(&mut client);
        reporter.report(&ProvisionProgress {
            component: ProvisionComponent::WineRunner,
            stage: ProvisionStage::Completed,
            percent: Some(100),
            downloaded_bytes: 0,
            total_bytes: None,
            message: "Wine ready".to_string(),
        });
        client.finish(Some("Game launched".to_string()));
        assert!(!client.is_active());

        let lines: Vec<SplashMessage> = fs::read_to_string(&log_file)
            .unwrap()
            .lines()
            .map(|l| SplashMessage::parse_json_line(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert!(matches!(&lines[0], SplashMessage::Progress { stage, .. } if stage == "gpu"));
        assert!(matches!(&lines[1], SplashMessage::Progress { stage, .. } if stage == "wine-runner-completed"));
        assert!(matches!(&lines[2], SplashMessage::Done { message: Some(m) } if m == "Game launched"));

        let _ = fs::remove_dir_all(&dir);
    }
}
