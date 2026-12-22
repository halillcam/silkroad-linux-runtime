use anyhow::Result;
use sro_core::Component;
use thiserror::Error;
use tracing::info;

#[derive(Debug, Error)]
pub enum InjectorError {
    #[error("unsupported injector argument: {0}")]
    UnsupportedArgument(String),

    #[error(transparent)]
    Core(#[from] sro_core::CoreError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InjectorCommand {
    Version,
    NoOp,
}

pub fn parse_args<I, S>(args: I) -> std::result::Result<InjectorCommand, InjectorError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter();
    match iter.next() {
        None => Ok(InjectorCommand::NoOp),
        Some(flag) if matches!(flag.as_ref(), "--version" | "-V") => Ok(InjectorCommand::Version),
        Some(other) => Err(InjectorError::UnsupportedArgument(other.as_ref().to_string())),
    }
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
                "phase 1 scaffold ready"
            );
            Ok(Component::Injector.version_banner())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_flags() {
        assert_eq!(parse_args(["--version"]).unwrap(), InjectorCommand::Version);
        assert_eq!(parse_args(["-V"]).unwrap(), InjectorCommand::Version);
    }

    #[test]
    fn rejects_unknown_argument() {
        let err = parse_args(["--unknown"]).unwrap_err();
        assert_eq!(err.to_string(), "unsupported injector argument: --unknown");
    }

    #[test]
    fn run_returns_injector_banner() {
        let output = run(["--version"]).unwrap();
        assert!(output.starts_with("sro-injector "));
    }

    #[test]
    fn detects_host_vs_win32_target() {
        let expected = cfg!(all(target_os = "windows", target_arch = "x86"));
        assert_eq!(is_windows_32bit_target(), expected);
    }
}
