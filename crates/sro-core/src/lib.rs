pub mod analyzer;
pub mod config;
pub mod detector;
pub mod error;
pub mod logging;
pub mod pe;
pub mod splash_ipc;

pub use analyzer::{
    analyze_target, detect_installer_signature, inspect_pe_module, match_installer_bytes,
    parse_wine_loaddll_errors, shannon_entropy, AnalysisReport, CompatProfile,
    DiscoveredExecutable, ExeRole, GuardFinding, InstallerKind, MissingComponent, ModuleSummary,
    PackerKind, PeArch,
};
pub use config::{LauncherConfig, LaunchMode, TurkishKeyboardMode, UiLanguage, CONFIG_SUBDIR, LAUNCHER_CONFIG_FILE};
pub use detector::{detect_target, DetectionReason, DetectionResult, TargetKind};
pub use error::{CoreError, CoreResult};
pub use pe::{is_pe32_dll, read_pe_version_info, PeVersionInfo};
pub use splash_ipc::{
    has_display_server, should_enable_splash, write_splash_message, SplashMessage,
    SplashProtocolError, SPLASH_PROTOCOL_VERSION,
};

pub const WORKSPACE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Logical components in the sro-linux-runtime workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Component {
    Core,
    Router,
    Runtime,
    Splash,
    Launcher,
    Injector,
}

impl Component {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "sro-core",
            Self::Router => "sro-router",
            Self::Runtime => "sro-runtime",
            Self::Splash => "sro-splash",
            Self::Launcher => "sro-launcher",
            Self::Injector => "sro-injector",
        }
    }

    pub fn version_banner(self) -> String {
        format!(
            "{} {} ({}-{})",
            self.as_str(),
            WORKSPACE_VERSION,
            std::env::consts::ARCH,
            std::env::consts::OS
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_names_match_crate_names() {
        assert_eq!(Component::Core.as_str(), "sro-core");
        assert_eq!(Component::Router.as_str(), "sro-router");
        assert_eq!(Component::Runtime.as_str(), "sro-runtime");
        assert_eq!(Component::Splash.as_str(), "sro-splash");
        assert_eq!(Component::Launcher.as_str(), "sro-launcher");
        assert_eq!(Component::Injector.as_str(), "sro-injector");
    }

    #[test]
    fn version_banner_includes_name_version_and_target() {
        let banner = Component::Core.version_banner();
        assert!(banner.starts_with("sro-core "));
        assert!(banner.contains(WORKSPACE_VERSION));
        assert!(banner.contains(std::env::consts::ARCH));
        assert!(banner.contains(std::env::consts::OS));
    }

    #[test]
    fn core_error_formats_human_readable_messages() {
        let err = CoreError::InvalidArgument("--unknown".to_string());
        assert_eq!(err.to_string(), "invalid argument: --unknown");

        let cfg_err = CoreError::Config("missing key".to_string());
        assert_eq!(cfg_err.to_string(), "configuration error: missing key");
    }

    #[test]
    fn init_logging_is_idempotent() {
        let _first = logging::init_logging("warn");
        let second = logging::init_logging("warn");
        assert!(!second, "second init_logging call must not panic or re-install");
    }
}
