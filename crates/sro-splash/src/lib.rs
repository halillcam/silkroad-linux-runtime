pub mod theme;
#[cfg(unix)]
pub mod x11_backend;

use std::io::{self, BufRead};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use sro_core::{Component, SplashMessage};
use thiserror::Error;
use tracing::{info, warn};

use crate::theme::{LayoutMetrics, SplashState};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const DONE_HOLD_DURATION: Duration = Duration::from_millis(180);
const ERROR_HOLD_DURATION: Duration = Duration::from_millis(1800);

#[derive(Debug, Error)]
pub enum SplashError {
    #[error("unsupported splash argument: {0}")]
    UnsupportedArgument(String),

    #[error("missing value for argument: {0}")]
    MissingArgumentValue(&'static str),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Core(#[from] sro_core::CoreError),
}

/// Parsed command-line operation for `sro-splash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplashCommand {
    Version,
    Run {
        title: Option<String>,
        server: Option<String>,
        demo: bool,
        headless: bool,
    },
}

/// Summary of a completed splash session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplashSummary {
    pub messages_processed: usize,
    pub saw_done: bool,
    pub saw_error: bool,
    pub last_message: String,
}

pub fn parse_args<I, S>(args: I) -> std::result::Result<SplashCommand, SplashError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter();
    let mut title = None;
    let mut server = None;
    let mut demo = false;
    let mut headless = false;

    while let Some(arg) = iter.next() {
        match arg.as_ref() {
            "--version" | "-V" => return Ok(SplashCommand::Version),
            "--demo" => demo = true,
            "--headless" => headless = true,
            "--title" => {
                let value = iter
                    .next()
                    .ok_or(SplashError::MissingArgumentValue("--title"))?;
                title = Some(value.as_ref().to_string());
            }
            "--server" => {
                let value = iter
                    .next()
                    .ok_or(SplashError::MissingArgumentValue("--server"))?;
                server = Some(value.as_ref().to_string());
            }
            other => return Err(SplashError::UnsupportedArgument(other.to_string())),
        }
    }

    Ok(SplashCommand::Run {
        title,
        server,
        demo,
        headless,
    })
}

/// Built-in sequence used by `sro-splash --demo` to preview the Silkroad launch UI.
pub fn demo_sequence(title: &str, server: &str) -> Vec<(SplashMessage, u64)> {
    vec![
        (
            SplashMessage::Init {
                title: title.to_string(),
                subtitle: Some("Linux Runtime".to_string()),
                server: Some(server.to_string()),
            },
            250,
        ),
        (
            SplashMessage::Progress {
                stage: "gpu".to_string(),
                percent: Some(12),
                message: "Selecting optimal Vulkan GPU...".to_string(),
                detail: Some("NVIDIA GeForce GTX 1650 · FSYNC".to_string()),
            },
            500,
        ),
        (
            SplashMessage::Progress {
                stage: "wine".to_string(),
                percent: Some(28),
                message: "Checking portable Wine runner...".to_string(),
                detail: Some("wine-10.x-amd64-wow64".to_string()),
            },
            500,
        ),
        (
            SplashMessage::Progress {
                stage: "dxvk-download".to_string(),
                percent: Some(46),
                message: "Downloading DXVK v2.6.1...".to_string(),
                detail: Some("9.4 MiB / 20.4 MiB".to_string()),
            },
            450,
        ),
        (
            SplashMessage::Progress {
                stage: "dxvk-download".to_string(),
                percent: Some(72),
                message: "Downloading DXVK v2.6.1...".to_string(),
                detail: Some("14.7 MiB / 20.4 MiB".to_string()),
            },
            450,
        ),
        (
            SplashMessage::Progress {
                stage: "prefix".to_string(),
                percent: Some(86),
                message: "Preparing shared base prefix & dxvk.conf...".to_string(),
                detail: Some("d3d9=n,b · GPL enabled".to_string()),
            },
            550,
        ),
        (
            SplashMessage::Progress {
                stage: "launch".to_string(),
                percent: Some(96),
                message: "Launching Silkroad.exe...".to_string(),
                detail: Some("Handing over to Wine".to_string()),
            },
            450,
        ),
        (
            SplashMessage::Done {
                message: Some("Game launched".to_string()),
            },
            0,
        ),
    ]
}

/// Processes splash events without opening a window (used for headless fallback and tests).
pub fn run_headless_receiver(
    rx: &Receiver<SplashMessage>,
    title: Option<String>,
    server: Option<String>,
) -> SplashSummary {
    let mut state = SplashState::new(title, server);
    let mut messages_processed = 0usize;
    let mut saw_done = false;
    let mut saw_error = false;

    while let Ok(msg) = rx.recv() {
        messages_processed += 1;
        match &msg {
            SplashMessage::Init { title, server, .. } => {
                info!(title = %title, server = ?server, "splash init");
            }
            SplashMessage::Progress {
                stage,
                percent,
                message,
                detail,
            } => {
                info!(
                    stage = %stage,
                    percent = ?percent,
                    detail = ?detail,
                    "{message}"
                );
            }
            SplashMessage::Error { message } => {
                saw_error = true;
                warn!(stage = "error", "{message}");
            }
            SplashMessage::Done { message } => {
                saw_done = true;
                info!(stage = "ready", "{}", message.as_deref().unwrap_or("Done"));
            }
        }
        state.apply(msg);
        if saw_done || saw_error {
            break;
        }
    }

    SplashSummary {
        messages_processed,
        saw_done,
        saw_error,
        last_message: state.message,
    }
}

/// Reads line-delimited JSON messages from any `BufRead` source and forwards valid ones.
pub fn read_ipc_lines<R: BufRead>(reader: R, tx: &mpsc::Sender<SplashMessage>) -> usize {
    let mut count = 0usize;
    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        match SplashMessage::parse_json_line(&line) {
            Ok(msg) => {
                let stop = matches!(msg, SplashMessage::Done { .. });
                if tx.send(msg).is_err() {
                    break;
                }
                count += 1;
                if stop {
                    break;
                }
            }
            Err(err) => {
                warn!(error = %err, "ignoring invalid splash IPC line");
            }
        }
    }
    count
}

fn spawn_stdin_reader() -> Receiver<SplashMessage> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let stdin = io::stdin();
        read_ipc_lines(stdin.lock(), &tx);
    });
    rx
}

fn spawn_demo_sender(title: String, server: String) -> Receiver<SplashMessage> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for (msg, delay_ms) in demo_sequence(&title, &server) {
            if tx.send(msg).is_err() {
                break;
            }
            if delay_ms > 0 {
                thread::sleep(Duration::from_millis(delay_ms));
            }
        }
    });
    rx
}

#[cfg(unix)]
fn run_gui_loop(
    mut window: x11_backend::X11SplashWindow,
    rx: &Receiver<SplashMessage>,
    title: Option<String>,
    server: Option<String>,
) -> SplashSummary {
    let mut state = SplashState::new(title, server);
    let mut messages_processed = 0usize;
    let mut saw_done = false;
    let mut saw_error = false;
    let mut exit_at: Option<Instant> = None;

    window.draw_frame(&state);

    loop {
        let frame_start = Instant::now();
        let mut closed_by_user = false;
        for ev in window.poll_events() {
            if matches!(ev, x11_backend::WindowEvent::CloseRequested) {
                closed_by_user = true;
            }
        }
        if closed_by_user {
            break;
        }

        loop {
            match rx.try_recv() {
                Ok(msg) => {
                    messages_processed += 1;
                    match &msg {
                        SplashMessage::Done { .. } => {
                            saw_done = true;
                            exit_at = Some(Instant::now() + DONE_HOLD_DURATION);
                        }
                        SplashMessage::Error { .. } => {
                            saw_error = true;
                            exit_at = Some(Instant::now() + ERROR_HOLD_DURATION);
                        }
                        _ => {}
                    }
                    state.apply(msg);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if exit_at.is_none() {
                        exit_at = Some(Instant::now());
                    }
                    break;
                }
            }
        }

        state.step_animation();
        window.draw_frame(&state);

        if let Some(deadline) = exit_at {
            if Instant::now() >= deadline {
                break;
            }
        }

        let elapsed = frame_start.elapsed();
        if let Some(remaining) = FRAME_INTERVAL.checked_sub(elapsed) {
            thread::sleep(remaining);
        }
    }

    SplashSummary {
        messages_processed,
        saw_done,
        saw_error,
        last_message: state.message,
    }
}

pub fn run<I, S>(args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let command = parse_args(args)?;
    match command {
        SplashCommand::Version => {
            let banner = Component::Splash.version_banner();
            info!(component = Component::Splash.as_str(), "reporting version");
            Ok(banner)
        }
        SplashCommand::Run {
            title,
            server,
            demo,
            headless,
        } => {
            let effective_title = title.clone().unwrap_or_else(|| "Silkroad Online".to_string());
            let effective_server = server.clone().unwrap_or_else(|| "Golden Online".to_string());
            let rx = if demo {
                spawn_demo_sender(effective_title, effective_server)
            } else {
                spawn_stdin_reader()
            };

            let summary = run_splash_loop(rx, title, server, headless);
            Ok(format!(
                "sro-splash finished: messages={} done={} error={} last=\"{}\"",
                summary.messages_processed,
                summary.saw_done,
                summary.saw_error,
                summary.last_message
            ))
        }
    }
}

fn run_splash_loop(
    rx: Receiver<SplashMessage>,
    title: Option<String>,
    server: Option<String>,
    force_headless: bool,
) -> SplashSummary {
    #[cfg(unix)]
    if !force_headless {
        match x11_backend::X11SplashWindow::open(LayoutMetrics::default()) {
            Ok(window) => return run_gui_loop(window, &rx, title, server),
            Err(reason) => {
                warn!(reason = %reason, "X11 splash unavailable; continuing headless");
            }
        }
    }

    let _ = force_headless;
    run_headless_receiver(&rx, title, server)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn parses_version_demo_headless_and_metadata_flags() {
        assert_eq!(parse_args(["--version"]).unwrap(), SplashCommand::Version);
        assert_eq!(parse_args(["-V"]).unwrap(), SplashCommand::Version);
        assert_eq!(
            parse_args(["--demo", "--headless", "--title", "SRO", "--server", "Troy"]).unwrap(),
            SplashCommand::Run {
                title: Some("SRO".to_string()),
                server: Some("Troy".to_string()),
                demo: true,
                headless: true,
            }
        );
        assert_eq!(
            parse_args([] as [&str; 0]).unwrap(),
            SplashCommand::Run {
                title: None,
                server: None,
                demo: false,
                headless: false,
            }
        );
    }

    #[test]
    fn rejects_unknown_argument_and_missing_value() {
        let err = parse_args(["--nope"]).unwrap_err();
        assert_eq!(err.to_string(), "unsupported splash argument: --nope");
        assert!(matches!(
            parse_args(["--server"]).unwrap_err(),
            SplashError::MissingArgumentValue("--server")
        ));
    }

    #[test]
    fn run_returns_splash_banner() {
        let output = run(["--version"]).unwrap();
        assert!(output.starts_with("sro-splash "));
    }

    #[test]
    fn read_ipc_lines_skips_invalid_lines_and_stops_at_done() {
        let payload = concat!(
            "\n",
            "not-json\n",
            r#"{"type":"init","title":"Silkroad Online","server":"Golden"}"#, "\n",
            r#"{"type":"progress","stage":"gpu","percent":15,"message":"GPU ready"}"#, "\n",
            r#"{"type":"done","message":"Launched"}"#, "\n",
            r#"{"type":"progress","stage":"after","percent":99,"message":"ignored"}"#, "\n",
        );

        let (tx, rx) = mpsc::channel();
        let read = read_ipc_lines(Cursor::new(payload), &tx);
        drop(tx);
        assert_eq!(read, 3);

        let summary = run_headless_receiver(&rx, None, None);
        assert_eq!(summary.messages_processed, 3);
        assert!(summary.saw_done);
        assert!(!summary.saw_error);
        assert_eq!(summary.last_message, "Launched");
    }

    #[test]
    fn demo_sequence_ends_with_done_and_valid_json() {
        let seq = demo_sequence("Silkroad Online", "Test Server");
        assert!(seq.len() >= 5);
        for (msg, _) in &seq {
            let encoded = msg.to_json_line();
            assert_eq!(SplashMessage::parse_json_line(&encoded).unwrap(), *msg);
        }
        assert!(matches!(seq.last().unwrap().0, SplashMessage::Done { .. }));
    }

    #[test]
    fn headless_error_terminates_cleanly() {
        let (tx, rx) = mpsc::channel();
        tx.send(SplashMessage::Error {
            message: "Wine missing".to_string(),
        })
        .unwrap();
        drop(tx);

        let summary = run_headless_receiver(&rx, None, None);
        assert_eq!(summary.messages_processed, 1);
        assert!(!summary.saw_done);
        assert!(summary.saw_error);
        assert_eq!(summary.last_message, "Wine missing");
    }
}
