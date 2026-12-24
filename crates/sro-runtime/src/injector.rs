use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use sro_core::{detect_target, is_pe32_dll, TargetKind};

use crate::RuntimeError;

pub const INJECTOR_BINARY_NAME: &str = "sro-injector.exe";
pub const DEFAULT_CLIENT_ARGS: &str = "0 /22 0 0";

const LAUNCHER_NAMES: &[&str] = &[
    "silkroad.exe",
    "launcher.exe",
    "patcher.exe",
    "updater.exe",
    "replacer.exe",
];

const EXCLUDED_CLIENT_PREFIXES: &[&str] = &[
    "uninstall",
    "crash",
    "report",
    "error",
    "replacer",
    "silkroad",
    "launcher",
    "updater",
    "patcher",
    "vcredist",
    "dxsetup",
];

const EXCLUDED_DLL_PREFIXES: &[&str] = &[
    "d3d",
    "dxgi",
    "vcruntime",
    "msvcp",
    "msvcr",
    "ucrtbase",
    "concrt",
    "vccorlib",
    "api-ms-win-",
    "gfxfilemanager",
    "webview2",
    "for_launcher",
    "for_replacer",
    "srchromium",
    "srwb",
    "discord_game_sdk",
    "dbghelp",
    "fmod",
    "bass",
    "vorbis",
    "zlib",
    "ijl15",
    "libcurl",
    "libeay",
    "ssleay",
    "icu",
    "qt",
];

/// Caller-supplied direct-client injection overrides from CLI flags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectClientRequest {
    pub enabled: bool,
    pub client_override: Option<PathBuf>,
    pub client_args: Option<String>,
    pub dll_overrides: Vec<PathBuf>,
}

/// Resolved plan for launching a Silkroad client via `sro-injector.exe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectionPlan {
    pub injector_binary: Option<PathBuf>,
    pub client_exe: PathBuf,
    pub client_args: String,
    pub guard_dlls: Vec<PathBuf>,
}

/// Builds an `InjectionPlan` when direct-client injection is enabled for a Silkroad client target.
pub fn build_injection_plan(
    kind: TargetKind,
    target: &Path,
    target_dir: &Path,
    data_root: &Path,
    request: &DirectClientRequest,
    host_env: &BTreeMap<String, String>,
) -> Result<Option<InjectionPlan>, RuntimeError> {
    if kind != TargetKind::SilkroadClient {
        return Ok(None);
    }

    let enabled = is_direct_client_enabled(request, host_env);
    if !enabled {
        return Ok(None);
    }

    let env_client = host_env
        .get("SRO_CLIENT_EXE")
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from);
    let client_exe = if let Some(explicit) = request.client_override.clone().or(env_client) {
        if explicit.is_absolute() {
            explicit
        } else {
            target_dir.join(explicit)
        }
    } else {
        discover_client_exe(target, target_dir)
            .ok_or_else(|| RuntimeError::ClientExecutableNotFound(target_dir.to_path_buf()))?
    };

    let client_args = resolve_client_args(request.client_args.as_deref(), host_env);
    let explicit_dlls = resolve_dll_overrides(&request.dll_overrides, host_env);
    let guard_dlls = if explicit_dlls.is_empty() {
        discover_guard_dlls(target_dir)
    } else {
        explicit_dlls
            .into_iter()
            .map(|p| {
                if p.is_absolute() {
                    p
                } else {
                    target_dir.join(p)
                }
            })
            .collect()
    };

    let injector_binary = resolve_injector_binary(data_root, host_env);

    Ok(Some(InjectionPlan {
        injector_binary,
        client_exe,
        client_args,
        guard_dlls,
    }))
}

pub fn is_direct_client_enabled(
    request: &DirectClientRequest,
    host_env: &BTreeMap<String, String>,
) -> bool {
    if request.enabled || request.client_override.is_some() || !request.dll_overrides.is_empty() {
        return true;
    }
    if host_env
        .get("SRO_CLIENT_EXE")
        .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    crate::session::parse_bool_env(host_env, "SRO_DIRECT_CLIENT")
}

pub fn resolve_client_args(cli_args: Option<&str>, host_env: &BTreeMap<String, String>) -> String {
    if let Some(args) = cli_args {
        return args.to_string();
    }
    if let Some(env_args) = host_env.get("SRO_CLIENT_ARGS") {
        return env_args.clone();
    }
    DEFAULT_CLIENT_ARGS.to_string()
}

pub fn resolve_dll_overrides(
    cli_dlls: &[PathBuf],
    host_env: &BTreeMap<String, String>,
) -> Vec<PathBuf> {
    if !cli_dlls.is_empty() {
        return cli_dlls.to_vec();
    }
    let Some(raw) = host_env.get("SRO_GUARD_DLLS") else {
        return Vec::new();
    };
    raw.split([';', ':'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Discovers the real game client executable (`sro_client.exe` or `*Client.exe`) inside `target_dir`.
pub fn discover_client_exe(target: &Path, target_dir: &Path) -> Option<PathBuf> {
    if is_direct_client_candidate(target) {
        return Some(target.to_path_buf());
    }

    let entries = fs::read_dir(target_dir).ok()?;
    let mut sro_client: Option<PathBuf> = None;
    let mut client_named = Vec::new();

    for entry in entries.flatten() {
        let is_file = match entry.file_type() {
            Ok(ft) if ft.is_file() => true,
            Ok(ft) if ft.is_symlink() => entry.path().is_file(),
            _ => false,
        };
        if !is_file {
            continue;
        }

        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".exe") {
            continue;
        }
        let path = entry.path();
        if lower == "sro_client.exe" {
            sro_client = Some(path);
            break;
        }
        if is_direct_client_candidate(&path)
            && Path::new(&lower)
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| stem.ends_with("client"))
            && detect_target(&path).kind != TargetKind::SilkroadBot
        {
            client_named.push((lower, path));
        }
    }

    if sro_client.is_some() {
        return sro_client;
    }
    client_named.sort_by(|a, b| a.0.cmp(&b.0));
    client_named.into_iter().next().map(|(_, p)| p)
}

fn is_direct_client_candidate(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if !lower.ends_with(".exe") || LAUNCHER_NAMES.contains(&lower.as_str()) {
        return false;
    }
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    !EXCLUDED_CLIENT_PREFIXES
        .iter()
        .any(|prefix| stem.starts_with(prefix))
}

/// Discovers native 32-bit server DLLs (e.g. `MaxiGuard.dll`, `GoldenLib.dll`) in `target_dir`,
/// excluding known system/runtime/launcher-only DLLs.
pub fn discover_guard_dlls(target_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(target_dir) else {
        return Vec::new();
    };

    let mut matched = Vec::new();
    for entry in entries.flatten() {
        let is_file = match entry.file_type() {
            Ok(ft) if ft.is_file() => true,
            Ok(ft) if ft.is_symlink() => entry.path().is_file(),
            _ => false,
        };
        if !is_file {
            continue;
        }

        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if is_injectable_dll_name(&name) && is_pe32_dll(&path) {
            matched.push((name.to_ascii_lowercase(), path));
        }
    }

    matched.sort_by(|a, b| a.0.cmp(&b.0));
    matched.into_iter().map(|(_, p)| p).collect()
}

/// Returns `true` if a `.dll` filename is not a known system, runtime, or launcher-only library.
pub fn is_injectable_dll_name(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".dll") else {
        return false;
    };
    !stem.is_empty()
        && !EXCLUDED_DLL_PREFIXES
            .iter()
            .any(|prefix| stem.starts_with(prefix))
}

/// Resolves `sro-injector.exe` using env overrides, executable-relative layouts, XDG dirs, and `PATH`.
pub fn resolve_injector_binary(
    data_root: &Path,
    host_env: &BTreeMap<String, String>,
) -> Option<PathBuf> {
    if let Some(explicit) = host_env
        .get("SRO_INJECTOR_PATH")
        .filter(|v| !v.is_empty())
    {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }

    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.join(INJECTOR_BINARY_NAME));
            candidates.push(exe_dir.join("../share/silkroad-linux-runtime").join(INJECTOR_BINARY_NAME));
            candidates.push(exe_dir.join("../lib/silkroad-linux-runtime").join(INJECTOR_BINARY_NAME));
            // Support running directly from a Cargo workspace build tree.
            candidates.push(
                exe_dir
                    .join("../i686-pc-windows-gnu/release")
                    .join(INJECTOR_BINARY_NAME),
            );
            candidates.push(
                exe_dir
                    .join("../i686-pc-windows-gnu/debug")
                    .join(INJECTOR_BINARY_NAME),
            );
        }
    }

    candidates.push(data_root.join("bin").join(INJECTOR_BINARY_NAME));
    candidates.push(data_root.join(INJECTOR_BINARY_NAME));

    let data_dirs = host_env
        .get("XDG_DATA_DIRS")
        .map(String::as_str)
        .filter(|v| !v.is_empty())
        .unwrap_or("/usr/local/share:/usr/share");
    for dir in std::env::split_paths(data_dirs) {
        candidates.push(dir.join("silkroad-linux-runtime").join(INJECTOR_BINARY_NAME));
    }

    if let Some(path_var) = host_env.get("PATH") {
        for dir in std::env::split_paths(path_var) {
            candidates.push(dir.join(INJECTOR_BINARY_NAME));
        }
    }

    candidates.into_iter().find(|p| p.is_file())
}

/// Converts an absolute Linux path into a Wine `Z:\...` path while preserving Windows paths.
pub fn unix_to_wine_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let bytes = raw.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return raw.replace('/', "\\");
    }
    if raw.starts_with('/') {
        let converted = raw.replace('/', "\\");
        return format!("Z:{converted}");
    }
    raw.replace('/', "\\")
}

/// Formats CLI arguments passed to `sro-injector.exe` under Wine.
pub fn build_injector_args(plan: &InjectionPlan) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("--client"),
        OsString::from(unix_to_wine_path(&plan.client_exe)),
        OsString::from("--args"),
        OsString::from(&plan.client_args),
    ];
    for dll in &plan.guard_dlls {
        args.push(OsString::from("--dll"));
        args.push(OsString::from(unix_to_wine_path(dll)));
    }
    args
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
        let dir = std::env::temp_dir().join(format!("sro_injector_rt_test_{nanos}_{label}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn discovers_sro_client_or_custom_client_and_skips_launchers() {
        let dir = create_temp_dir("discover_client");
        let launcher = dir.join("Silkroad.exe");
        fs::write(&launcher, b"").unwrap();
        fs::write(dir.join("Replacer.exe"), b"").unwrap();
        fs::write(dir.join("Uninstall.exe"), b"").unwrap();
        let golden = dir.join("GoldenClient.exe");
        fs::write(&golden, b"").unwrap();

        assert_eq!(discover_client_exe(&launcher, &dir), Some(golden.clone()));

        let sro_client = dir.join("sro_client.exe");
        fs::write(&sro_client, b"").unwrap();
        assert_eq!(discover_client_exe(&launcher, &dir), Some(sro_client));
        assert_eq!(discover_client_exe(&golden, &dir), Some(golden));

        let _ = fs::remove_dir_all(&dir);
    }

    fn minimal_pe_dll(is_64bit: bool) -> Vec<u8> {
        let mut buf = vec![0u8; 128];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3C..0x40].copy_from_slice(&64u32.to_le_bytes());
        buf[64..68].copy_from_slice(b"PE\0\0");
        let machine: u16 = if is_64bit { 0x8664 } else { 0x014C };
        buf[68..70].copy_from_slice(&machine.to_le_bytes());
        buf[84..86].copy_from_slice(&2u16.to_le_bytes()); // SizeOfOptionalHeader
        buf[86..88].copy_from_slice(&0x2000u16.to_le_bytes()); // IMAGE_FILE_DLL
        let magic: u16 = if is_64bit { 0x020B } else { 0x010B };
        buf[88..90].copy_from_slice(&magic.to_le_bytes());
        buf
    }

    #[test]
    fn discovers_native_32bit_server_dlls_and_ignores_runtime_and_64bit_libraries() {
        let dir = create_temp_dir("discover_dlls");
        let pe32 = minimal_pe_dll(false);
        let pe64 = minimal_pe_dll(true);

        for name in [
            "MaxiGuard.dll",
            "GoldenLib.dll",
            "d3d9.dll",
            "d3dx9_43.dll",
            "GFXFileManager.dll",
            "vcruntime140.dll",
            "msvcp140.dll",
            "WebView2Loader.dll",
            "for_launcher.dll",
            "for_replacer.dll",
            "srchromium.dll",
            "discord_game_sdk.dll",
            "fmod.dll",
        ] {
            fs::write(dir.join(name), &pe32).unwrap();
        }
        fs::write(dir.join("Native64Only.dll"), &pe64).unwrap();
        fs::write(dir.join("Corrupt.dll"), b"not a pe").unwrap();

        let dlls = discover_guard_dlls(&dir);
        let names: Vec<String> = dlls
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["GoldenLib.dll", "MaxiGuard.dll"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn converts_unix_paths_to_wine_drive_paths() {
        assert_eq!(
            unix_to_wine_path(Path::new("/home/halil/Games/Golden Online/sro_client.exe")),
            r"Z:\home\halil\Games\Golden Online\sro_client.exe"
        );
        assert_eq!(
            unix_to_wine_path(Path::new(r"C:\Silkroad\sro_client.exe")),
            r"C:\Silkroad\sro_client.exe"
        );
        assert_eq!(
            unix_to_wine_path(Path::new("sub/MaxiGuard.dll")),
            r"sub\MaxiGuard.dll"
        );
    }

    #[test]
    fn builds_injection_plan_only_for_silkroad_client_when_enabled() {
        let dir = create_temp_dir("plan");
        let launcher = dir.join("Silkroad.exe");
        let client = dir.join("GoldenClient.exe");
        let guard = dir.join("MaxiGuard.dll");
        let fake_injector = dir.join("sro-injector.exe");
        fs::write(&launcher, b"").unwrap();
        fs::write(&client, b"").unwrap();
        fs::write(&guard, minimal_pe_dll(false)).unwrap();
        fs::write(&fake_injector, b"").unwrap();

        let mut env = BTreeMap::new();
        env.insert(
            "SRO_INJECTOR_PATH".to_string(),
            fake_injector.to_string_lossy().into_owned(),
        );

        let disabled = build_injection_plan(
            TargetKind::SilkroadClient,
            &launcher,
            &dir,
            &dir,
            &DirectClientRequest::default(),
            &env,
        )
        .unwrap();
        assert!(disabled.is_none());

        let bot_plan = build_injection_plan(
            TargetKind::SilkroadBot,
            &launcher,
            &dir,
            &dir,
            &DirectClientRequest {
                enabled: true,
                ..Default::default()
            },
            &env,
        )
        .unwrap();
        assert!(bot_plan.is_none());

        let enabled = build_injection_plan(
            TargetKind::SilkroadClient,
            &launcher,
            &dir,
            &dir,
            &DirectClientRequest {
                enabled: true,
                ..Default::default()
            },
            &env,
        )
        .unwrap()
        .unwrap();
        assert_eq!(enabled.client_exe, client);
        assert_eq!(enabled.client_args, DEFAULT_CLIENT_ARGS);
        assert_eq!(enabled.guard_dlls, vec![guard.clone()]);
        assert_eq!(enabled.injector_binary, Some(fake_injector));

        let args = build_injector_args(&enabled);
        assert_eq!(
            args,
            vec![
                OsString::from("--client"),
                OsString::from(unix_to_wine_path(&enabled.client_exe)),
                OsString::from("--args"),
                OsString::from(DEFAULT_CLIENT_ARGS),
                OsString::from("--dll"),
                OsString::from(unix_to_wine_path(&guard)),
            ]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_dll_overrides_from_env_and_cli() {
        let mut env = BTreeMap::new();
        env.insert(
            "SRO_GUARD_DLLS".to_string(),
            "MaxiGuard.dll;Custom.dll:Extra.dll".to_string(),
        );
        assert_eq!(
            resolve_dll_overrides(&[], &env),
            vec![
                PathBuf::from("MaxiGuard.dll"),
                PathBuf::from("Custom.dll"),
                PathBuf::from("Extra.dll"),
            ]
        );
        assert_eq!(
            resolve_dll_overrides(&[PathBuf::from("Cli.dll")], &env),
            vec![PathBuf::from("Cli.dll")]
        );
    }
}
