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
        runtime_dir_in(non_empty_env("XDG_RUNTIME_DIR"))
    }

    fn runtime_dir_in(xdg_runtime_dir: Option<String>) -> Utf8PathBuf {
        match xdg_runtime_dir {
            Some(dir) => Utf8PathBuf::from(dir).join("sable"),
            // $UID is a shell variable that is usually not exported, so it cannot
            // tell users apart here.
            // SAFETY: getuid has no preconditions and cannot fail.
            None => format!("/tmp/sable-{}", unsafe { libc::getuid() }).into(),
        }
    }

    pub fn socket_path() -> Utf8PathBuf {
        non_empty_env("SABLE_SOCKET")
            .map(Utf8PathBuf::from)
            .unwrap_or_else(|| runtime_dir().join("sabled.sock"))
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn fallback_runtime_dir_belongs_to_the_real_user() {
            // SAFETY: getuid has no preconditions and cannot fail.
            let uid = unsafe { libc::getuid() };
            assert_eq!(super::runtime_dir_in(None), format!("/tmp/sable-{uid}"));
            assert_eq!(
                super::runtime_dir_in(Some("/run/user/7".into())),
                "/run/user/7/sable"
            );
        }
    }
}
