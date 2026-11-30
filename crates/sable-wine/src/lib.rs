//! Wine and Proton support for Sable.

pub mod download;
pub mod engine;
pub mod lnk;
pub mod pe;
pub mod prefix_lock;
pub mod reg;
pub mod runtime;
pub mod umu;

use camino::{Utf8Path, Utf8PathBuf};

/// Finds an executable on `PATH`.
pub fn which(name: &str) -> Option<Utf8PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var("PATH").ok()?;
    path.split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Utf8Path::new(dir).join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        })
}
