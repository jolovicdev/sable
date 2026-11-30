//! Harness shared by the daemon integration tests: builds the binaries and runs
//! `sabled` against temporary XDG directories.

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use camino::Utf8PathBuf;
use sable_ipc::client::Client;

pub fn bin_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let status = Command::new(env!("CARGO"))
            .args([
                "build",
                "--bins",
                "-p",
                "sable-daemon",
                "-p",
                "sable-shim",
                "-p",
                "sable-testbins",
            ])
            .current_dir(&workspace)
            .status()
            .expect("cargo build");
        assert!(status.success(), "building helper binaries failed");
        Path::new(env!("CARGO_BIN_EXE_sabled"))
            .parent()
            .unwrap()
            .to_path_buf()
    })
}

pub fn bin(name: &str) -> Utf8PathBuf {
    Utf8PathBuf::from_path_buf(bin_dir().join(name)).unwrap()
}

pub struct Env {
    _root: tempfile::TempDir,
    pub root: PathBuf,
    pub socket: Utf8PathBuf,
    daemon: Option<Child>,
    /// Additional environment for the daemon process.
    pub extra_env: Vec<(String, String)>,
}

impl Env {
    pub fn new() -> Self {
        // Unix socket paths are limited to 108 bytes, so keep the root short.
        let root = tempfile::Builder::new()
            .prefix("sbl")
            .tempdir_in("/tmp")
            .unwrap();
        let path = root.path().to_path_buf();
        let socket = Utf8PathBuf::from_path_buf(path.join("run/sable/sabled.sock")).unwrap();
        Self {
            _root: root,
            root: path,
            socket,
            daemon: None,
            extra_env: Vec::new(),
        }
    }

    pub fn start_daemon(&mut self) {
        let mut cmd = Command::new(bin("sabled"));
        for (var, dir) in [
            ("HOME", "home"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_CACHE_HOME", "cache"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_RUNTIME_DIR", "run"),
        ] {
            cmd.env(var, self.root.join(dir));
        }
        cmd.envs(self.extra_env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        cmd.env("SABLE_SUPERVISOR", "subreaper")
            // SABLE_TEST_SHIM runs the suite against a specific shim build (for example the size-optimised one).
            .env(
                "SABLE_SHIM_BIN",
                std::env::var("SABLE_TEST_SHIM")
                    .map(Utf8PathBuf::from)
                    .unwrap_or_else(|_| bin("sable-shim")),
            )
            .env("SABLE_LOG", "warn")
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        self.daemon = Some(cmd.spawn().unwrap());
    }

    pub fn kill_daemon(&mut self) {
        if let Some(mut child) = self.daemon.take() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
    }

    pub fn daemon_pid(&self) -> u32 {
        self.daemon.as_ref().unwrap().id()
    }

    pub async fn client(&self) -> Client {
        for _ in 0..200 {
            if let Ok(client) = Client::connect(&self.socket).await {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("sabled did not come up");
    }

    pub fn db(&self) -> rusqlite_like::Db {
        rusqlite_like::Db(self.root.join("data/sable/library.db"))
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.kill_daemon();
    }
}

/// Minimal read-only access to the daemon database through `sable-db`.
pub mod rusqlite_like {
    use std::path::PathBuf;

    use sable_core::SessionId;
    use sable_core::records::Session;

    pub struct Db(pub PathBuf);

    impl Db {
        pub async fn session(&self, id: SessionId) -> Session {
            let db =
                sable_db::Db::open(camino::Utf8PathBuf::from_path_buf(self.0.clone()).unwrap())
                    .unwrap();
            db.read(move |c| sable_db::repo::sessions::get(c, id))
                .await
                .unwrap()
                .unwrap()
        }
    }
}
