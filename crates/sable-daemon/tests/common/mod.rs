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
        // Cargo already builds `sabled` whenever an integration test references
        // `CARGO_BIN_EXE_sabled`. Only the lightweight helper crates need an
        // explicit build, and CI / nextest runs can prebuild them once and set
        // `SABLE_TEST_BINS_PREBUILT=1` to avoid spawning Cargo per test process.
        if std::env::var_os("SABLE_TEST_BINS_PREBUILT").is_none() {
            let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let status = Command::new(env!("CARGO"))
                .args([
                    "build",
                    "--bins",
                    "-p",
                    "sable-shim",
                    "-p",
                    "sable-testbins",
                ])
                .current_dir(&workspace)
                .status()
                .expect("cargo build");
            assert!(status.success(), "building helper binaries failed");
        }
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
        self.configure(&mut cmd);
        self.daemon = Some(cmd.spawn().unwrap());
    }

    /// Starts `sabled` the way systemd socket activation does: the listening socket
    /// arrives as fd 3, announced by LISTEN_PID and LISTEN_FDS. The returned listener
    /// is the activation side's copy and must stay alive.
    pub fn start_daemon_activated(&mut self) -> std::os::unix::net::UnixListener {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;

        std::fs::create_dir_all(self.socket.parent().unwrap()).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&self.socket).unwrap();
        let fd = listener.as_raw_fd();
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "LISTEN_PID=$$ LISTEN_FDS=1 exec \"$0\"",
            bin("sabled").as_str(),
        ]);
        self.configure(&mut cmd);
        // SAFETY: dup2 and fcntl are async-signal-safe.
        unsafe {
            cmd.pre_exec(move || {
                let rc = if fd == 3 {
                    libc::fcntl(3, libc::F_SETFD, 0)
                } else {
                    libc::dup2(fd, 3)
                };
                if rc < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        self.daemon = Some(cmd.spawn().unwrap());
        listener
    }

    pub fn wait_daemon(&mut self) -> std::process::ExitStatus {
        self.daemon.take().unwrap().wait().unwrap()
    }

    fn configure(&self, cmd: &mut Command) {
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
