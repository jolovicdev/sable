//! Shared helpers for the simulator binaries.

use std::time::Duration;

/// Parses the `index`-th argument as milliseconds, or returns `default`.
pub fn millis_arg(index: usize, default: u64) -> Duration {
    Duration::from_millis(
        std::env::args()
            .nth(index)
            .and_then(|a| a.parse().ok())
            .unwrap_or(default),
    )
}
