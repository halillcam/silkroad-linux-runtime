use tracing_subscriber::EnvFilter;

/// Initialize structured `tracing` logging for a workspace binary.
///
/// Uses `RUST_LOG` if set, otherwise falls back to `default_directive` (e.g. `"info"`).
/// Returns `true` if this call installed the global subscriber, or `false` if one was already active.
pub fn init_logging(default_directive: &str) -> bool {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(default_directive));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init()
        .is_ok()
}
