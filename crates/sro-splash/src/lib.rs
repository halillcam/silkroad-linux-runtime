use anyhow::Result;
use sro_core::Component;
use thiserror::Error;
use tracing::info;

#[derive(Debug, Error)]
pub enum SplashError {
    #[error("unsupported splash argument: {0}")]
    UnsupportedArgument(String),

    #[error(transparent)]
    Core(#[from] sro_core::CoreError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplashCommand {
    Version,
    NoOp,
}

pub fn parse_args<I, S>(args: I) -> std::result::Result<SplashCommand, SplashError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter();
    match iter.next() {
        None => Ok(SplashCommand::NoOp),
        Some(flag) if matches!(flag.as_ref(), "--version" | "-V") => Ok(SplashCommand::Version),
        Some(other) => Err(SplashError::UnsupportedArgument(other.as_ref().to_string())),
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
        SplashCommand::NoOp => {
            info!(component = Component::Splash.as_str(), "phase 1 scaffold ready");
            Ok(Component::Splash.version_banner())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_flags() {
        assert_eq!(parse_args(["--version"]).unwrap(), SplashCommand::Version);
        assert_eq!(parse_args(["-V"]).unwrap(), SplashCommand::Version);
    }

    #[test]
    fn rejects_unknown_argument() {
        let err = parse_args(["--nope"]).unwrap_err();
        assert_eq!(err.to_string(), "unsupported splash argument: --nope");
    }

    #[test]
    fn run_returns_splash_banner() {
        let output = run(["--version"]).unwrap();
        assert!(output.starts_with("sro-splash "));
    }
}
