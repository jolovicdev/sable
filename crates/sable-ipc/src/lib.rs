//! Wire protocol over `$XDG_RUNTIME_DIR/sable/sabled.sock` and between `sabled` and `sable-shim`.

#[cfg(feature = "client")]
pub mod client;
pub mod frame;
pub mod messages;
pub mod shim;

pub use frame::{FrameError, MAX_FRAME_LEN};
pub use messages::*;

pub mod paths {
    use camino::Utf8PathBuf;

    fn non_empty_env(key: &str) -> Option<String> {
        std::env::var(key).ok().filter(|s| !s.is_empty())
    }

    pub fn runtime_dir() -> Utf8PathBuf {
        match non_empty_env("XDG_RUNTIME_DIR") {
            Some(dir) => Utf8PathBuf::from(dir).join("sable"),
            None => format!(
                "/tmp/sable-{}",
                non_empty_env("UID").unwrap_or_else(|| "user".into())
            )
            .into(),
        }
    }

    pub fn socket_path() -> Utf8PathBuf {
        non_empty_env("SABLE_SOCKET")
            .map(Utf8PathBuf::from)
            .unwrap_or_else(|| runtime_dir().join("sabled.sock"))
    }
}
