#[cfg(all(target_os = "windows", target_arch = "x86"))]
mod win32;

use anyhow::Result;
use sro_core::Component;
use thiserror::Error;
use tracing::info;

pub const DEFAULT_CLIENT_ARGS: &str = "0 /22 0 0";
pub const MUTEX_LAUNCHER: &str = "Silkroad Online Launcher";
pub const MUTEX_READY: &str = "Ready";
pub const INJECT_THREAD_TIMEOUT_MS: u32 = 30_000;

#[derive(Debug, Error)]
pub enum InjectorError {
    #[error("unsupported injector argument: {0}")]
    UnsupportedArgument(String),

    #[error("missing value for argument: {0}")]
    MissingArgumentValue(&'static str),

    #[error("missing required --client <exe_path> argument")]
    MissingClientPath,

    #[error("empty value provided for {0}")]
    EmptyValue(&'static str),

    #[error("value for {0} contains an interior NUL byte")]
    InteriorNul(&'static str),

    #[error("DLL injection requires the i686-pc-windows-gnu build running under Windows or Wine")]
    UnsupportedPlatform,

    #[error("Win32 API {api} failed with error code {code}")]
    Win32 { api: &'static str, code: u32 },

    #[error("{kind} file not found: {path}")]
    FileNotFound { kind: &'static str, path: String },

    #[error("LoadLibraryA failed to load DLL: {dll}")]
    DllLoadFailed { dll: String },

    #[error("timed out waiting {timeout_ms}ms for remote LoadLibraryA: {dll}")]
    InjectTimeout { dll: String, timeout_ms: u32 },

    #[error("incomplete WriteProcessMemory for {dll}: wrote {written} of {expected} bytes")]
    IncompleteWrite {
        dll: String,
        expected: usize,
        written: usize,
    },

    #[error("client process exited with non-zero status: {0}")]
    ChildExitedNonZero(u32),

    #[error(transparent)]
    Core(#[from] sro_core::CoreError),
}

/// Parameters required to spawn a Silkroad client suspended and inject guard DLLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectionSpec {
    pub client: String,
    pub args: String,
    pub dlls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InjectorCommand {
    Version,
    Inject(InjectionSpec),
    NoOp,
}

pub fn parse_args<I, S>(args: I) -> std::result::Result<InjectorCommand, InjectorError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter().map(|s| s.as_ref().to_string());
    let mut client: Option<String> = None;
    let mut client_args: Option<String> = None;
    let mut dlls = Vec::new();
    let mut saw_any = false;

    while let Some(arg) = iter.next() {
        saw_any = true;
        if matches!(arg.as_str(), "--version" | "-V") && client.is_none() && client_args.is_none() && dlls.is_empty() {
            return Ok(InjectorCommand::Version);
        }

        if let Some(value) = arg.strip_prefix("--client=") {
            client = Some(validate_non_empty(value, "--client")?);
        } else if arg == "--client" {
            let value = iter
                .next()
                .ok_or(InjectorError::MissingArgumentValue("--client"))?;
            client = Some(validate_non_empty(&value, "--client")?);
        } else if let Some(value) = arg.strip_prefix("--args=") {
            validate_no_nul(value, "--args")?;
            client_args = Some(value.to_string());
        } else if arg == "--args" {
            let value = iter
                .next()
                .ok_or(InjectorError::MissingArgumentValue("--args"))?;
            validate_no_nul(&value, "--args")?;
            client_args = Some(value);
        } else if let Some(value) = arg.strip_prefix("--dll=") {
            dlls.push(validate_non_empty(value, "--dll")?);
        } else if arg == "--dll" {
            let value = iter
                .next()
                .ok_or(InjectorError::MissingArgumentValue("--dll"))?;
            dlls.push(validate_non_empty(&value, "--dll")?);
        } else {
            return Err(InjectorError::UnsupportedArgument(arg));
        }
    }

    if !saw_any {
        return Ok(InjectorCommand::NoOp);
    }

    let client = client.ok_or(InjectorError::MissingClientPath)?;
    let spec = InjectionSpec {
        client,
        args: client_args.unwrap_or_else(|| DEFAULT_CLIENT_ARGS.to_string()),
        dlls,
    };
    validate_spec(&spec)?;
    Ok(InjectorCommand::Inject(spec))
}

fn validate_non_empty(value: &str, flag: &'static str) -> Result<String, InjectorError> {
    if value.trim().is_empty() {
        return Err(InjectorError::EmptyValue(flag));
    }
    validate_no_nul(value, flag)?;
    Ok(value.to_string())
}

fn validate_no_nul(value: &str, flag: &'static str) -> Result<(), InjectorError> {
    if value.contains('\0') {
        return Err(InjectorError::InteriorNul(flag));
    }
    Ok(())
}

pub fn validate_spec(spec: &InjectionSpec) -> Result<(), InjectorError> {
    validate_non_empty(&spec.client, "--client")?;
    validate_no_nul(&spec.args, "--args")?;
    for dll in &spec.dlls {
        validate_non_empty(dll, "--dll")?;
    }
    Ok(())
}

/// Builds a `CreateProcessA` command line string with safe quoting for the client path.
pub fn build_command_line(client_path: &str, client_args: &str) -> String {
    let quoted_client = quote_exe_path(client_path);
    let trimmed_args = client_args.trim();
    if trimmed_args.is_empty() {
        quoted_client
    } else {
        format!("{quoted_client} {trimmed_args}")
    }
}

fn quote_exe_path(path: &str) -> String {
    if path.starts_with('"') && path.ends_with('"') && path.len() >= 2 {
        return path.to_string();
    }
    let mut out = String::with_capacity(path.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in path.chars() {
        if ch == '\\' {
            backslashes += 1;
            out.push(ch);
        } else if ch == '"' {
            for _ in 0..backslashes {
                out.push('\\');
            }
            out.push('\\');
            out.push('"');
            backslashes = 0;
        } else {
            backslashes = 0;
            out.push(ch);
        }
    }
    // Double trailing backslashes so the closing quote is not escaped.
    for _ in 0..backslashes {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Extracts the parent directory from a Windows or POSIX executable path.
pub fn extract_parent_dir(path: &str) -> Option<String> {
    let idx = path.rfind(['\\', '/'])?;
    if idx == 0 {
        return Some(path[..1].to_string());
    }
    let prefix = &path[..idx];
    if prefix.len() == 2 && prefix.as_bytes()[1] == b':' {
        return Some(format!("{prefix}{}", &path[idx..idx + 1]));
    }
    Some(prefix.to_string())
}

pub fn is_windows_32bit_target() -> bool {
    cfg!(all(target_os = "windows", target_arch = "x86"))
}

pub fn run<I, S>(args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let command = parse_args(args)?;
    match command {
        InjectorCommand::Version => {
            let banner = Component::Injector.version_banner();
            info!(
                component = Component::Injector.as_str(),
                win32 = is_windows_32bit_target(),
                "reporting version"
            );
            Ok(banner)
        }
        InjectorCommand::NoOp => {
            info!(
                component = Component::Injector.as_str(),
                win32 = is_windows_32bit_target(),
                "sro-injector ready; pass --client <exe> [--args \"...\"] [--dll <path>...]"
            );
            Ok(Component::Injector.version_banner())
        }
        InjectorCommand::Inject(spec) => {
            #[cfg(all(target_os = "windows", target_arch = "x86"))]
            {
                Ok(win32::inject_and_launch(&spec)?)
            }
            #[cfg(not(all(target_os = "windows", target_arch = "x86")))]
            {
                let _ = spec;
                Err(InjectorError::UnsupportedPlatform.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_and_noop_flags() {
        assert_eq!(parse_args(["--version"]).unwrap(), InjectorCommand::Version);
        assert_eq!(parse_args(["-V"]).unwrap(), InjectorCommand::Version);
        assert_eq!(parse_args([] as [&str; 0]).unwrap(), InjectorCommand::NoOp);
    }

    #[test]
    fn parses_client_with_default_args_and_multiple_dlls() {
        let cmd = parse_args([
            "--client",
            r"Z:\games\Golden Online\GoldenClient.exe",
            "--dll",
            r"Z:\games\Golden Online\MaxiGuard.dll",
            "--dll=Z:\\games\\Golden Online\\CustomGuard.dll",
        ])
        .unwrap();

        assert_eq!(
            cmd,
            InjectorCommand::Inject(InjectionSpec {
                client: r"Z:\games\Golden Online\GoldenClient.exe".to_string(),
                args: DEFAULT_CLIENT_ARGS.to_string(),
                dlls: vec![
                    r"Z:\games\Golden Online\MaxiGuard.dll".to_string(),
                    r"Z:\games\Golden Online\CustomGuard.dll".to_string(),
                ],
            })
        );
    }

    #[test]
    fn parses_custom_args_and_equals_syntax() {
        let cmd = parse_args([
            "--client=C:\\sro\\sro_client.exe",
            "--args",
            "0 /22 1 0",
        ])
        .unwrap();
        assert_eq!(
            cmd,
            InjectorCommand::Inject(InjectionSpec {
                client: r"C:\sro\sro_client.exe".to_string(),
                args: "0 /22 1 0".to_string(),
                dlls: Vec::new(),
            })
        );

        let empty_args = parse_args(["--client", "a.exe", "--args="]).unwrap();
        assert_eq!(
            empty_args,
            InjectorCommand::Inject(InjectionSpec {
                client: "a.exe".to_string(),
                args: String::new(),
                dlls: Vec::new(),
            })
        );
    }

    #[test]
    fn rejects_invalid_arguments_and_missing_values() {
        assert_eq!(
            parse_args(["--unknown"]).unwrap_err().to_string(),
            "unsupported injector argument: --unknown"
        );
        assert!(matches!(
            parse_args(["--dll", "MaxiGuard.dll"]).unwrap_err(),
            InjectorError::MissingClientPath
        ));
        assert!(matches!(
            parse_args(["--client"]).unwrap_err(),
            InjectorError::MissingArgumentValue("--client")
        ));
        assert!(matches!(
            parse_args(["--client", "   "]).unwrap_err(),
            InjectorError::EmptyValue("--client")
        ));
        assert!(matches!(
            parse_args(["--client", "a.exe", "--dll", ""]).unwrap_err(),
            InjectorError::EmptyValue("--dll")
        ));
        assert!(matches!(
            parse_args(["--client", "a\0b.exe"]).unwrap_err(),
            InjectorError::InteriorNul("--client")
        ));
    }

    #[test]
    fn builds_safe_windows_command_line() {
        assert_eq!(
            build_command_line(r"Z:\Golden Online\sro_client.exe", "0 /22 0 0"),
            "\"Z:\\Golden Online\\sro_client.exe\" 0 /22 0 0"
        );
        assert_eq!(
            build_command_line(r"C:\sro\sro_client.exe", "  "),
            "\"C:\\sro\\sro_client.exe\""
        );
        assert_eq!(
            build_command_line("\"C:\\sro\\sro_client.exe\"", "0 /22 0 0"),
            "\"C:\\sro\\sro_client.exe\" 0 /22 0 0"
        );
        assert_eq!(
            build_command_line(r"C:\weird\", "0 /22 0 0"),
            "\"C:\\weird\\\\\" 0 /22 0 0"
        );
    }

    #[test]
    fn extracts_parent_directory_for_windows_and_posix_paths() {
        assert_eq!(
            extract_parent_dir(r"Z:\home\halil\Golden Online\GoldenClient.exe").as_deref(),
            Some(r"Z:\home\halil\Golden Online")
        );
        assert_eq!(
            extract_parent_dir(r"C:\sro_client.exe").as_deref(),
            Some(r"C:\")
        );
        assert_eq!(
            extract_parent_dir("/games/sro/sro_client.exe").as_deref(),
            Some("/games/sro")
        );
        assert_eq!(extract_parent_dir("/sro_client.exe").as_deref(), Some("/"));
        assert_eq!(extract_parent_dir("sro_client.exe"), None);
    }

    #[test]
    fn run_returns_injector_banner_and_guards_non_win32_host() {
        let output = run(["--version"]).unwrap();
        assert!(output.starts_with("sro-injector "));

        #[cfg(not(all(target_os = "windows", target_arch = "x86")))]
        {
            let err = run(["--client", "sro_client.exe"]).unwrap_err();
            assert!(err.to_string().contains("i686-pc-windows-gnu"));
        }
    }

    #[test]
    fn detects_host_vs_win32_target() {
        let expected = cfg!(all(target_os = "windows", target_arch = "x86"));
        assert_eq!(is_windows_32bit_target(), expected);
    }
}
