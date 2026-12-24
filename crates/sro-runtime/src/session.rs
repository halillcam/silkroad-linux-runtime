use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sro_core::TargetKind;
use tracing::{info, warn};

use crate::dxvk::DxvkConfig;
use crate::gpu::WineSyncMode;
use crate::prefix::{resolve_binary, wait_child_with_timeout};
use crate::RuntimeError;

pub const SESSIONS_SUBDIR: &str = "sessions";
pub const SESSION_SCHEMA_VERSION: &str = "1";
pub const CLIENTLESS_FRAME_RATE: &str = "15";
pub const MULTICLIENT_FRAME_RATE: &str = "30";
pub const DEFAULT_VIRTUAL_DESKTOP: &str = "640x480";
pub const WINESERVER_GRACEFUL_WAIT_TIMEOUT: Duration = Duration::from_millis(250);
pub const WINESERVER_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(1200);

const LOCK_FILE_NAME: &str = ".sessions.lock";
const LOCK_RETRY_ATTEMPTS: usize = 50;
const LOCK_RETRY_DELAY_MS: u64 = 10;

/// Persisted metadata describing an active Silkroad client or bot Wine session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub version: String,
    pub pid: u32,
    pub child_pid: Option<u32>,
    pub kind: TargetKind,
    pub server_id: String,
    pub target: PathBuf,
    pub target_dir: PathBuf,
    pub wineprefix: PathBuf,
    pub wineserver: Option<PathBuf>,
    pub wine_bin: Option<PathBuf>,
    pub sync_mode: WineSyncMode,
    pub winentsync: bool,
    pub winefsync: bool,
    pub wineesync: bool,
    pub clientless: bool,
    pub started_at_secs: u64,
}

/// Active sessions and stale-entry cleanup counts from the session directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub sessions_dir: PathBuf,
    pub active: Vec<SessionRecord>,
    pub pruned_count: usize,
}

/// Bridge decision determining whether a launch reuses an existing `WINEPREFIX`/`wineserver`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBridgeDecision {
    pub attached_session: Option<SessionRecord>,
    pub active_client_count: usize,
    pub multi_session: bool,
    pub sync_inherited: bool,
}

/// RAII handle that deletes its session file when the game or bot process finishes.
#[derive(Debug)]
pub struct SessionGuard {
    path: PathBuf,
    active: bool,
}

impl SessionGuard {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn cleanup(&mut self) {
        if self.active {
            let _ = fs::remove_file(&self.path);
            self.active = false;
        }
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

struct DirLock {
    path: PathBuf,
}

impl Drop for DirLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn sessions_dir_from_data_root(data_root: &Path) -> PathBuf {
    data_root.join(SESSIONS_SUBDIR)
}

pub fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn parse_bool_env(env: &BTreeMap<String, String>, key: &str) -> bool {
    env.get(key).is_some_and(|val| {
        matches!(
            val.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Resolves the `wineserver` binary matching `wine_bin`, falling back to `PATH`.
pub fn resolve_wineserver_binary(
    wine_bin: Option<&Path>,
    env: &BTreeMap<String, String>,
) -> Option<PathBuf> {
    if let Some(wine) = wine_bin {
        if let Some(parent) = wine.parent() {
            let sibling = parent.join("wineserver");
            if is_executable(&sibling) {
                return Some(sibling);
            }
        }
    }
    resolve_binary("wineserver", env)
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Checks whether a Linux PID exists and is not a zombie process via `/proc/<pid>/stat`.
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
    match fs::read_to_string(&stat_path) {
        Ok(contents) => parse_proc_stat_is_alive(&contents),
        Err(_) => false,
    }
}

/// Parses Linux `/proc/<pid>/stat`, treating zombies (`Z`) and dead (`X`) entries as inactive.
pub fn parse_proc_stat_is_alive(stat: &str) -> bool {
    let Some(close_paren) = stat.rfind(')') else {
        return false;
    };
    let Some(state) = stat[close_paren + 1..].trim_start().chars().next() else {
        return false;
    };
    !matches!(state, 'Z' | 'X' | 'x')
}

pub fn is_session_alive(record: &SessionRecord) -> bool {
    is_pid_alive(record.pid) || record.child_pid.is_some_and(is_pid_alive)
}

/// Serializes a session record in simple line-based `key=value` format.
pub fn render_session_record(record: &SessionRecord) -> String {
    let mut lines = vec![
        format!("version={}", record.version),
        format!("pid={}", record.pid),
        format!("kind={}", record.kind.as_str()),
        format!("server_id={}", record.server_id),
        format!("target={}", record.target.to_string_lossy()),
        format!("target_dir={}", record.target_dir.to_string_lossy()),
        format!("wineprefix={}", record.wineprefix.to_string_lossy()),
        format!("sync_mode={}", record.sync_mode.as_str()),
        format!("winentsync={}", if record.winentsync { "1" } else { "0" }),
        format!("winefsync={}", if record.winefsync { "1" } else { "0" }),
        format!("wineesync={}", if record.wineesync { "1" } else { "0" }),
        format!(
            "clientless={}",
            if record.clientless { "true" } else { "false" }
        ),
        format!("started_at_secs={}", record.started_at_secs),
    ];

    if let Some(child_pid) = record.child_pid {
        lines.push(format!("child_pid={child_pid}"));
    }
    if let Some(wineserver) = &record.wineserver {
        lines.push(format!("wineserver={}", wineserver.to_string_lossy()));
    }
    if let Some(wine_bin) = &record.wine_bin {
        lines.push(format!("wine_bin={}", wine_bin.to_string_lossy()));
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Parses a `key=value` session file back into a `SessionRecord`.
pub fn parse_session_record(content: &str) -> Option<SessionRecord> {
    let mut fields = BTreeMap::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (k, v) = trimmed.split_once('=')?;
        fields.insert(k.trim(), v.trim());
    }

    let version = fields.get("version")?.to_string();
    let pid = fields.get("pid")?.parse::<u32>().ok()?;
    let child_pid = fields
        .get("child_pid")
        .and_then(|s| s.parse::<u32>().ok());
    let kind = match *fields.get("kind")? {
        "silkroad-client" => TargetKind::SilkroadClient,
        "silkroad-bot" => TargetKind::SilkroadBot,
        _ => return None,
    };
    let server_id = fields.get("server_id")?.to_string();
    let target = PathBuf::from(fields.get("target")?);
    let target_dir = PathBuf::from(fields.get("target_dir")?);
    let wineprefix = PathBuf::from(fields.get("wineprefix")?);
    let wineserver = fields
        .get("wineserver")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let wine_bin = fields
        .get("wine_bin")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let sync_mode = match *fields.get("sync_mode")? {
        "ntsync" => WineSyncMode::Ntsync,
        "fsync" => WineSyncMode::Fsync,
        "esync" => WineSyncMode::Esync,
        "disabled" => WineSyncMode::Disabled,
        _ => return None,
    };
    let winentsync = matches!(fields.get("winentsync").copied(), Some("1" | "true"));
    let winefsync = matches!(fields.get("winefsync").copied(), Some("1" | "true"));
    let wineesync = matches!(fields.get("wineesync").copied(), Some("1" | "true"));
    let clientless = matches!(fields.get("clientless").copied(), Some("1" | "true"));
    let started_at_secs = fields
        .get("started_at_secs")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    Some(SessionRecord {
        version,
        pid,
        child_pid,
        kind,
        server_id,
        target,
        target_dir,
        wineprefix,
        wineserver,
        wine_bin,
        sync_mode,
        winentsync,
        winefsync,
        wineesync,
        clientless,
        started_at_secs,
    })
}

/// Reads active sessions without deleting stale files (safe for read-only `--dry-run`).
pub fn inspect_sessions(sessions_dir: &Path) -> SessionSnapshot {
    scan_sessions(sessions_dir, false)
}

/// Reads active sessions and deletes session files belonging to dead PIDs or corrupt records.
pub fn load_and_prune_sessions(sessions_dir: &Path) -> Result<SessionSnapshot, RuntimeError> {
    if !sessions_dir.exists() {
        return Ok(SessionSnapshot {
            sessions_dir: sessions_dir.to_path_buf(),
            active: Vec::new(),
            pruned_count: 0,
        });
    }
    let _lock = acquire_dir_lock(sessions_dir)?;
    Ok(scan_sessions(sessions_dir, true))
}

fn scan_sessions(sessions_dir: &Path, prune_stale: bool) -> SessionSnapshot {
    let Ok(entries) = fs::read_dir(sessions_dir) else {
        return SessionSnapshot {
            sessions_dir: sessions_dir.to_path_buf(),
            active: Vec::new(),
            pruned_count: 0,
        };
    };

    let mut active = Vec::new();
    let mut pruned_count = 0usize;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("session") {
            continue;
        }

        let record = fs::read_to_string(&path)
            .ok()
            .and_then(|text| parse_session_record(&text));

        match record {
            Some(rec) if is_session_alive(&rec) => active.push(rec),
            _ => {
                pruned_count += 1;
                if prune_stale {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }

    active.sort_by(|a, b| {
        b.started_at_secs
            .cmp(&a.started_at_secs)
            .then_with(|| b.pid.cmp(&a.pid))
    });

    if prune_stale && pruned_count > 0 {
        info!(
            dir = %sessions_dir.display(),
            pruned_count,
            "cleaned up stale session records"
        );
    }

    SessionSnapshot {
        sessions_dir: sessions_dir.to_path_buf(),
        active,
        pruned_count,
    }
}

/// Decides how a client or bot launch attaches to existing active sessions.
pub fn decide_session_bridge(
    kind: TargetKind,
    target_dir: &Path,
    server_id: &str,
    active: &[SessionRecord],
) -> SessionBridgeDecision {
    let active_clients: Vec<&SessionRecord> = active
        .iter()
        .filter(|s| s.kind == TargetKind::SilkroadClient)
        .collect();
    let active_client_count = active_clients.len();

    match kind {
        TargetKind::SilkroadBot => {
            let norm_dir = normalize_dir_for_match(target_dir);
            let same_dir = active_clients
                .iter()
                .find(|s| normalize_dir_for_match(&s.target_dir) == norm_dir)
                .copied();
            let chosen = same_dir.or_else(|| active_clients.first().copied()).cloned();
            let sync_inherited = chosen.is_some();
            SessionBridgeDecision {
                attached_session: chosen,
                active_client_count,
                multi_session: active_client_count > 0,
                sync_inherited,
            }
        }
        TargetKind::SilkroadClient => {
            let same_server = active_clients
                .iter()
                .find(|s| s.server_id == server_id)
                .copied()
                .cloned();
            let sync_inherited = same_server.is_some();
            SessionBridgeDecision {
                attached_session: same_server,
                active_client_count,
                multi_session: active_client_count > 0,
                sync_inherited,
            }
        }
        TargetKind::OtherWindowsApp => SessionBridgeDecision {
            attached_session: None,
            active_client_count,
            multi_session: false,
            sync_inherited: false,
        },
    }
}

fn normalize_dir_for_match(dir: &Path) -> PathBuf {
    fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
}

/// Atomically writes a session record under `sessions_dir` and returns an RAII cleanup guard.
pub fn register_session(
    sessions_dir: &Path,
    record: &SessionRecord,
) -> Result<SessionGuard, RuntimeError> {
    fs::create_dir_all(sessions_dir)?;
    let _lock = acquire_dir_lock(sessions_dir)?;

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let final_path = sessions_dir.join(format!("session-{}-{nanos}.session", record.pid));
    write_atomic(&final_path, &render_session_record(record))?;

    info!(
        path = %final_path.display(),
        pid = record.pid,
        kind = record.kind.as_str(),
        wineprefix = %record.wineprefix.display(),
        clientless = record.clientless,
        "registered active Silkroad session"
    );

    Ok(SessionGuard {
        path: final_path,
        active: true,
    })
}

/// Updates the recorded child PID atomically after spawning the Wine process.
pub fn update_session_child_pid(
    guard: &SessionGuard,
    record: &mut SessionRecord,
    child_pid: u32,
) -> Result<(), RuntimeError> {
    record.child_pid = Some(child_pid);
    write_atomic(guard.path(), &render_session_record(record))
}

fn write_atomic(dest: &Path, content: &str) -> Result<(), RuntimeError> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let file_name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "session".to_string());
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));

    {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
    }

    fs::rename(&tmp_path, dest)?;
    Ok(())
}

fn acquire_dir_lock(sessions_dir: &Path) -> Result<DirLock, RuntimeError> {
    fs::create_dir_all(sessions_dir)?;
    let lock_path = sessions_dir.join(LOCK_FILE_NAME);
    let my_pid = std::process::id().to_string();

    for _ in 0..LOCK_RETRY_ATTEMPTS {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut file) => {
                let _ = file.write_all(my_pid.as_bytes());
                return Ok(DirLock { path: lock_path });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let stale = fs::read_to_string(&lock_path)
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .is_some_and(|pid| !is_pid_alive(pid));
                if stale {
                    let _ = fs::remove_file(&lock_path);
                    continue;
                }
                thread::sleep(Duration::from_millis(LOCK_RETRY_DELAY_MS));
            }
            Err(err) => return Err(RuntimeError::Io(err)),
        }
    }

    warn!(
        lock = %lock_path.display(),
        "timed out waiting for session directory lock; proceeding with atomic per-file writes"
    );
    Ok(DirLock { path: lock_path })
}

/// Tunes `DxvkConfig` to curb CPU thread proliferation in clientless or multi-client sessions.
pub fn dxvk_config_for_mode(
    base: &DxvkConfig,
    clientless: bool,
    multi_session: bool,
    kind: TargetKind,
) -> DxvkConfig {
    if clientless || (multi_session && kind == TargetKind::SilkroadClient) {
        let mut tuned = base.clone();
        tuned.num_compiler_threads = 1;
        tuned
    } else {
        base.clone()
    }
}

/// Selects the per-mode `dxvk.conf` path so background launches never clobber the primary client config.
pub fn dxvk_conf_path_for_mode(
    server_prefix: &Path,
    default_path: &Path,
    clientless: bool,
    multi_session: bool,
    kind: TargetKind,
) -> PathBuf {
    if clientless {
        server_prefix.join("dxvk-clientless.conf")
    } else if multi_session && kind == TargetKind::SilkroadClient {
        server_prefix.join("dxvk-multiclient.conf")
    } else {
        default_path.to_path_buf()
    }
}

/// Parameters controlling session continuity and resource throttling env vars.
pub struct SessionEnvContext<'a> {
    pub kind: TargetKind,
    pub attached_session: Option<&'a SessionRecord>,
    pub wineserver: Option<&'a Path>,
    pub clientless: bool,
    pub multi_session: bool,
    pub dxvk_conf_target_path: &'a Path,
}

/// Enforces `WINEPREFIX`, `WINESERVER`, `WINEFSYNC`/`WINEESYNC` continuity, and FPS/VRAM throttling.
pub fn apply_session_and_resource_env(
    env: &mut BTreeMap<String, String>,
    host_env: &BTreeMap<String, String>,
    ctx: &SessionEnvContext<'_>,
) {
    if let Some(session) = ctx.attached_session {
        env.insert(
            "WINEPREFIX".to_string(),
            session.wineprefix.to_string_lossy().into_owned(),
        );
        if let Some(ws) = &session.wineserver {
            env.insert(
                "WINESERVER".to_string(),
                ws.to_string_lossy().into_owned(),
            );
        }
        // Keep exact sync backend across every client/bot attached to the same wineserver.
        if session.winentsync {
            env.insert("WINENTSYNC".to_string(), "1".to_string());
        } else {
            env.remove("WINENTSYNC");
        }
        env.insert(
            "WINEFSYNC".to_string(),
            if session.winefsync { "1" } else { "0" }.to_string(),
        );
        env.insert(
            "WINEESYNC".to_string(),
            if session.wineesync { "1" } else { "0" }.to_string(),
        );
    } else if let Some(ws) = ctx.wineserver {
        if !host_env.contains_key("WINESERVER") {
            env.insert(
                "WINESERVER".to_string(),
                ws.to_string_lossy().into_owned(),
            );
        }
    }

    if !host_env.contains_key("DXVK_CONFIG_FILE") {
        env.insert(
            "DXVK_CONFIG_FILE".to_string(),
            ctx.dxvk_conf_target_path.to_string_lossy().into_owned(),
        );
    }

    if ctx.clientless {
        env.insert("SRO_CLIENTLESS".to_string(), "1".to_string());
        if !host_env.contains_key("DXVK_FRAME_RATE") {
            env.insert("DXVK_FRAME_RATE".to_string(), CLIENTLESS_FRAME_RATE.to_string());
        }
        if !host_env.contains_key("DXVK_LOG_LEVEL") {
            env.insert("DXVK_LOG_LEVEL".to_string(), "none".to_string());
        }
        if !host_env.contains_key("WINEDEBUG") {
            env.insert("WINEDEBUG".to_string(), "-all".to_string());
        }
    } else if ctx.multi_session && ctx.kind == TargetKind::SilkroadClient {
        if !host_env.contains_key("DXVK_FRAME_RATE") {
            env.insert(
                "DXVK_FRAME_RATE".to_string(),
                MULTICLIENT_FRAME_RATE.to_string(),
            );
        }
        if !host_env.contains_key("DXVK_LOG_LEVEL") {
            env.insert("DXVK_LOG_LEVEL".to_string(), "none".to_string());
        }
        if !host_env.contains_key("WINEDEBUG") {
            env.insert("WINEDEBUG".to_string(), "-all".to_string());
        }
    }
}

/// Returns `true` if any active session in `sessions_dir` still uses `wineprefix`.
pub fn has_active_sessions_for_prefix(sessions_dir: &Path, wineprefix: &Path) -> bool {
    let snap = load_and_prune_sessions(sessions_dir).unwrap_or_else(|_| inspect_sessions(sessions_dir));
    let target = normalize_dir_for_match(wineprefix);
    snap.active
        .iter()
        .any(|rec| normalize_dir_for_match(&rec.wineprefix) == target)
}

/// Gracefully waits for `wineserver` (`wineserver -w`, 500ms) so DXVK/X11 windows unmap cleanly
/// without leaving a white screen, then escalates to `wineserver -k` (2s timeout) if lingering
/// guard threads keep the server alive. Never interrupts a prefix shared with another active session.
pub fn shutdown_wineserver_if_last_session(
    sessions_dir: &Path,
    wineprefix: &Path,
    wineserver: Option<&Path>,
    env: &BTreeMap<String, String>,
) -> bool {
    if has_active_sessions_for_prefix(sessions_dir, wineprefix) {
        info!(
            wineprefix = %wineprefix.display(),
            "other active sessions still share prefix; keeping wineserver alive"
        );
        return false;
    }

    let Some(ws_bin) = wineserver else {
        return false;
    };

    // Stage 1: brief graceful wait so X11 window teardown and swapchain release complete cleanly.
    if let Ok(child) = build_wineserver_cmd(ws_bin, "-w", wineprefix, env).spawn() {
        if let Ok(Some(status)) = wait_child_with_timeout(child, WINESERVER_GRACEFUL_WAIT_TIMEOUT) {
            if status.success() {
                info!(
                    wineserver = %ws_bin.display(),
                    wineprefix = %wineprefix.display(),
                    "wineserver exited gracefully"
                );
                return true;
            }
        }
    }

    // Stage 2: force-terminate lingering wineserver/guard threads so Exit never hangs.
    info!(
        wineserver = %ws_bin.display(),
        wineprefix = %wineprefix.display(),
        timeout_secs = WINESERVER_SHUTDOWN_TIMEOUT.as_secs(),
        "wineserver still active after graceful window; running wineserver -k"
    );

    match build_wineserver_cmd(ws_bin, "-k", wineprefix, env).spawn() {
        Ok(child) => {
            if let Ok(None) = wait_child_with_timeout(child, WINESERVER_SHUTDOWN_TIMEOUT) {
                warn!(
                    wineserver = %ws_bin.display(),
                    "wineserver -k exceeded 2s timeout and was terminated"
                );
            }
            true
        }
        Err(err) => {
            warn!(
                wineserver = %ws_bin.display(),
                error = %err,
                "failed to spawn wineserver -k"
            );
            false
        }
    }
}

fn build_wineserver_cmd(
    ws_bin: &Path,
    flag: &str,
    wineprefix: &Path,
    env: &BTreeMap<String, String>,
) -> Command {
    let mut cmd = Command::new(ws_bin);
    cmd.arg(flag)
        .env("WINEPREFIX", wineprefix)
        .env("WINEDEBUG", "-all");
    for key in ["WINENTSYNC", "WINEFSYNC", "WINEESYNC"] {
        if let Some(val) = env.get(key) {
            cmd.env(key, val);
        }
    }
    cmd
}

/// Validates and normalizes a virtual desktop resolution string such as `640x480`.
pub fn normalize_virtual_desktop(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let (w, h) = trimmed.split_once(['x', 'X'])?;
    let width = w.parse::<u32>().ok()?;
    let height = h.parse::<u32>().ok()?;
    if width >= 320 && height >= 240 {
        Some(format!("{width}x{height}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sro_session_test_{nanos}_{label}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_record(pid: u32, kind: TargetKind, server_id: &str, dir: &str) -> SessionRecord {
        SessionRecord {
            version: SESSION_SCHEMA_VERSION.to_string(),
            pid,
            child_pid: None,
            kind,
            server_id: server_id.to_string(),
            target: PathBuf::from(format!("{dir}/Silkroad.exe")),
            target_dir: PathBuf::from(dir),
            wineprefix: PathBuf::from(format!("/data/prefixes/{server_id}")),
            wineserver: Some(PathBuf::from("/usr/bin/wineserver")),
            wine_bin: Some(PathBuf::from("/usr/bin/wine")),
            sync_mode: WineSyncMode::Esync,
            winentsync: false,
            winefsync: false,
            wineesync: true,
            clientless: false,
            started_at_secs: 100,
        }
    }

    #[test]
    fn round_trips_session_record_format() {
        let rec = sample_record(12345, TargetKind::SilkroadClient, "golden-1234", "/games/Golden Online");
        let rendered = render_session_record(&rec);
        let parsed = parse_session_record(&rendered).unwrap();
        assert_eq!(parsed, rec);
    }

    #[test]
    fn parses_proc_stat_states_including_spaced_comm() {
        assert!(parse_proc_stat_is_alive("42 (Silkroad (v1)) S 1 42 42 0"));
        assert!(!parse_proc_stat_is_alive("42 (wine64-preloader) Z 1 42 42 0"));
        assert!(!parse_proc_stat_is_alive("42 (dead) X 1 42 42 0"));
        assert!(!parse_proc_stat_is_alive("corrupt"));
    }

    #[test]
    fn registers_prunes_stale_pids_and_cleans_up_on_drop() {
        let dir = create_temp_dir("lifecycle");
        let live_pid = std::process::id();

        let stale_path = dir.join("session-999999999-1.session");
        let stale = sample_record(999_999_999, TargetKind::SilkroadClient, "old-0001", "/games/Old");
        fs::write(&stale_path, render_session_record(&stale)).unwrap();
        let corrupt_path = dir.join("session-corrupt.session");
        fs::write(&corrupt_path, "not valid").unwrap();

        let mut live = sample_record(live_pid, TargetKind::SilkroadClient, "golden-abcd", "/games/Golden Online");
        let mut guard = register_session(&dir, &live).unwrap();
        update_session_child_pid(&guard, &mut live, live_pid).unwrap();

        let snap = load_and_prune_sessions(&dir).unwrap();
        assert_eq!(snap.pruned_count, 2);
        assert_eq!(snap.active.len(), 1);
        assert_eq!(snap.active[0].pid, live_pid);
        assert_eq!(snap.active[0].child_pid, Some(live_pid));
        assert!(!stale_path.exists());
        assert!(!corrupt_path.exists());

        guard.cleanup();
        let after = load_and_prune_sessions(&dir).unwrap();
        assert!(after.active.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bot_attaches_to_matching_or_latest_active_client_session() {
        let mut old = sample_record(100, TargetKind::SilkroadClient, "srv-a", "/games/ServerA");
        old.started_at_secs = 200;
        let mut newest = sample_record(101, TargetKind::SilkroadClient, "srv-b", "/games/ServerB");
        newest.started_at_secs = 300;
        let active = vec![newest.clone(), old.clone()];

        let matched = decide_session_bridge(
            TargetKind::SilkroadBot,
            Path::new("/games/ServerA"),
            "bot-dir",
            &active,
        );
        assert_eq!(matched.attached_session, Some(old));
        assert!(matched.sync_inherited);
        assert!(matched.multi_session);

        let fallback = decide_session_bridge(
            TargetKind::SilkroadBot,
            Path::new("/home/user/Bots/mBot"),
            "mbot-dir",
            &active,
        );
        assert_eq!(fallback.attached_session, Some(newest));
        assert!(fallback.sync_inherited);
    }

    #[test]
    fn applies_sync_continuity_and_clientless_or_multiclient_limits() {
        let attached = sample_record(100, TargetKind::SilkroadClient, "golden-1", "/games/Golden");
        let mut env = BTreeMap::new();
        env.insert("WINEFSYNC".to_string(), "1".to_string());
        env.insert("WINEESYNC".to_string(), "0".to_string());
        let host_env = BTreeMap::new();
        let conf_path = Path::new("/data/prefixes/golden-1/dxvk-clientless.conf");

        apply_session_and_resource_env(
            &mut env,
            &host_env,
            &SessionEnvContext {
                kind: TargetKind::SilkroadClient,
                attached_session: Some(&attached),
                wineserver: Some(Path::new("/opt/wine/bin/wineserver")),
                clientless: true,
                multi_session: true,
                dxvk_conf_target_path: conf_path,
            },
        );

        assert_eq!(env.get("WINEPREFIX").map(String::as_str), Some("/data/prefixes/golden-1"));
        assert_eq!(env.get("WINESERVER").map(String::as_str), Some("/usr/bin/wineserver"));
        assert_eq!(env.get("WINEFSYNC").map(String::as_str), Some("0"));
        assert_eq!(env.get("WINEESYNC").map(String::as_str), Some("1"));
        assert_eq!(env.get("DXVK_FRAME_RATE").map(String::as_str), Some("15"));
        assert_eq!(env.get("DXVK_LOG_LEVEL").map(String::as_str), Some("none"));
        assert_eq!(env.get("WINEDEBUG").map(String::as_str), Some("-all"));
        assert_eq!(env.get("SRO_CLIENTLESS").map(String::as_str), Some("1"));
        assert_eq!(
            env.get("DXVK_CONFIG_FILE").map(String::as_str),
            Some("/data/prefixes/golden-1/dxvk-clientless.conf")
        );

        let tuned = dxvk_config_for_mode(&DxvkConfig::for_cpu_cores(8), true, true, TargetKind::SilkroadClient);
        assert_eq!(tuned.num_compiler_threads, 1);

        // User-specified DXVK_FRAME_RATE must remain respected.
        let mut user_env = BTreeMap::new();
        user_env.insert("DXVK_FRAME_RATE".to_string(), "20".to_string());
        let mut env2 = BTreeMap::new();
        env2.insert("DXVK_FRAME_RATE".to_string(), "20".to_string());
        apply_session_and_resource_env(
            &mut env2,
            &user_env,
            &SessionEnvContext {
                kind: TargetKind::SilkroadClient,
                attached_session: None,
                wineserver: Some(Path::new("/usr/bin/wineserver")),
                clientless: true,
                multi_session: false,
                dxvk_conf_target_path: conf_path,
            },
        );
        assert_eq!(env2.get("DXVK_FRAME_RATE").map(String::as_str), Some("20"));
        assert_eq!(env2.get("WINESERVER").map(String::as_str), Some("/usr/bin/wineserver"));
    }

    #[test]
    fn normalizes_virtual_desktop_dimensions() {
        assert_eq!(normalize_virtual_desktop("640x480").as_deref(), Some("640x480"));
        assert_eq!(normalize_virtual_desktop("800X600").as_deref(), Some("800x600"));
        assert_eq!(normalize_virtual_desktop("100x100"), None);
        assert_eq!(normalize_virtual_desktop("bad"), None);
    }

    #[test]
    fn shuts_down_wineserver_only_when_no_other_session_uses_prefix() {
        let dir = create_temp_dir("wineserver_shutdown");
        let sessions_dir = dir.join("sessions");
        let prefix = dir.join("prefix");
        let marker = dir.join("killed.txt");
        let fake_ws = dir.join("fake-wineserver.sh");
        fs::create_dir_all(&prefix).unwrap();
        // Fake wineserver that hangs on -w (simulating stuck guard threads) and records -k.
        fs::write(
            &fake_ws,
            format!(
                "#!/bin/sh\necho \"$1|$WINEPREFIX\" >> \"{}\"\nif [ \"$1\" = \"-w\" ]; then sleep 5; fi\n",
                marker.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&fake_ws).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&fake_ws, perms).unwrap();
        }

        // With another active session on the same prefix, wineserver must stay alive.
        let mut active = sample_record(
            std::process::id(),
            TargetKind::SilkroadBot,
            "golden-1",
            "/games/Golden",
        );
        active.wineprefix = prefix.clone();
        let mut guard = register_session(&sessions_dir, &active).unwrap();

        let env = BTreeMap::new();
        assert!(!shutdown_wineserver_if_last_session(
            &sessions_dir,
            &prefix,
            Some(&fake_ws),
            &env,
        ));
        assert!(!marker.exists());

        // Once that session ends, graceful -w times out and escalates to -k cleanly.
        guard.cleanup();
        assert!(shutdown_wineserver_if_last_session(
            &sessions_dir,
            &prefix,
            Some(&fake_ws),
            &env,
        ));
        let recorded = fs::read_to_string(&marker).unwrap();
        assert!(recorded.contains("-w|"));
        assert!(recorded.contains("-k|"));
        assert!(recorded.contains(&prefix.to_string_lossy().into_owned()));

        // When -w exits cleanly within grace window, -k is not invoked.
        let fast_marker = dir.join("fast.txt");
        let fast_ws = dir.join("fast-wineserver.sh");
        fs::write(
            &fast_ws,
            format!("#!/bin/sh\necho \"$1\" >> \"{}\"\n", fast_marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&fast_ws).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&fast_ws, perms).unwrap();
        }
        assert!(shutdown_wineserver_if_last_session(
            &sessions_dir,
            &prefix,
            Some(&fast_ws),
            &env,
        ));
        let fast_log = fs::read_to_string(&fast_marker).unwrap();
        assert_eq!(fast_log.trim(), "-w");

        let _ = fs::remove_dir_all(&dir);
    }
}
