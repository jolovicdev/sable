//! The shim binary driven over its control socket, the way `sabled` drives it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use camino::{Utf8Path, Utf8PathBuf};
use sable_ipc::frame;
use sable_ipc::shim::{DaemonToShim, ShimCommand, ShimExit, ShimLaunch, ShimPhase, ShimToDaemon};

struct Shim {
    _dir: tempfile::TempDir,
    root: Utf8PathBuf,
    child: Child,
    stream: UnixStream,
    phases: Vec<ShimPhase>,
    primary: Option<i32>,
}

fn connect(control: &Utf8Path) -> UnixStream {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(stream) = UnixStream::connect(control) {
            stream
                .set_read_timeout(Some(Duration::from_millis(50)))
                .unwrap();
            return stream;
        }
        assert!(Instant::now() < deadline, "shim never listened");
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Shim {
    fn spawn() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let control = root.join("c.sock");
        let child = Command::new(env!("CARGO_BIN_EXE_sable-shim"))
            .args(["--session", "test", "--control", control.as_str()])
            .args(["--log", root.join("s.log").as_str()])
            .args(["--result", root.join("s.result").as_str()])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let stream = connect(&control);
        Self {
            _dir: dir,
            root,
            child,
            stream,
            phases: Vec::new(),
            primary: None,
        }
    }

    fn send(&mut self, msg: &DaemonToShim) {
        std::io::Write::write_all(&mut self.stream, &frame::encode(msg).unwrap()).unwrap();
    }

    fn start(&mut self, script: &str, shared_prefix: bool) {
        let launch = self.launch(script, shared_prefix);
        self.send(&DaemonToShim::Start(Box::new(launch)));
    }

    fn launch(&self, script: &str, shared_prefix: bool) -> ShimLaunch {
        ShimLaunch {
            command: ShimCommand {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                env: BTreeMap::new(),
            },
            working_dir: self.root.clone(),
            graceful_drain_ms: 500,
            include_process_names: vec![],
            exclude_process_names: vec![],
            drain_kill: None,
            cgroup_dir: None,
            shared_prefix,
        }
    }

    /// Reads messages for up to `wait`; acknowledges and returns the exit if it arrives.
    fn pump(&mut self, wait: Duration) -> Option<ShimExit> {
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            match frame::read_message::<ShimToDaemon>(&mut self.stream) {
                Ok(Some(ShimToDaemon::Phase { phase, .. })) => self.phases.push(phase),
                Ok(Some(ShimToDaemon::Spawned { primary_pid, .. })) => {
                    self.primary = Some(primary_pid);
                }
                Ok(Some(ShimToDaemon::Exited(exit))) => {
                    self.send(&DaemonToShim::AckExit);
                    return Some(exit);
                }
                Ok(Some(_)) | Err(_) => {}
                Ok(None) => return None,
            }
        }
        None
    }
}

impl Drop for Shim {
    fn drop(&mut self) {
        if let Some(pid) = self.primary {
            // SAFETY: kills the simulated game this test started.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn alive(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
        s.rsplit_once(')')
            .is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z'))
    })
}

#[test]
fn stop_kills_a_game_that_ignores_sigterm() {
    for shared_prefix in [false, true] {
        let mut shim = Shim::spawn();
        shim.start("trap '' TERM; exec sleep 30", shared_prefix);
        shim.pump(Duration::from_millis(500));
        let pid = shim.primary.expect("no Spawned message");
        shim.send(&DaemonToShim::Stop { grace_ms: 500 });
        let exit = shim.pump(Duration::from_secs(5));
        assert!(
            !alive(pid),
            "shared_prefix={shared_prefix}: the game survived the stop; phases {:?}",
            shim.phases
        );
        assert!(exit.is_some_and(|e| e.stopped_by_request));
    }
}

#[test]
fn stop_before_start_never_launches_the_game() {
    let mut shim = Shim::spawn();
    let marker = shim.root.join("launched");
    // Both frames go out in one write, so the shim reads Stop with Start already queued.
    let mut early = frame::encode(&DaemonToShim::Stop { grace_ms: 100 }).unwrap();
    early.extend(
        frame::encode(&DaemonToShim::Start(Box::new(
            shim.launch(&format!("touch {marker}"), false),
        )))
        .unwrap(),
    );
    std::io::Write::write_all(&mut shim.stream, &early).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while shim.child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "the shim kept waiting after Stop"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(!marker.exists(), "the game started after a Stop");
}

/// A daemon that stops reading for longer than the shim's write timeout loses that
/// connection, and can reconnect and follow the session to its end.
#[test]
fn a_stalled_daemon_can_reconnect() {
    let mut shim = Shim::spawn();
    shim.start("yes 'a log line' | head -n 3000000; sleep 30", false);
    std::thread::sleep(Duration::from_secs(7));
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        assert!(
            Instant::now() < deadline,
            "the stalled connection was never closed"
        );
        match frame::read_message::<ShimToDaemon>(&mut shim.stream) {
            Ok(Some(_)) => {}
            Err(sable_ipc::FrameError::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Ok(None) | Err(_) => break,
        }
    }
    shim.stream = connect(&shim.root.join("c.sock"));
    shim.send(&DaemonToShim::Stop { grace_ms: 500 });
    let exit = shim.pump(Duration::from_secs(10));
    assert!(exit.is_some_and(|e| e.stopped_by_request));
}

#[test]
fn games_start_with_default_signal_dispositions() {
    let mut shim = Shim::spawn();
    let out = shim.root.join("sigign");
    shim.start(&format!("grep SigIgn /proc/self/status > {out}"), false);
    shim.pump(Duration::from_secs(5));
    let text = std::fs::read_to_string(&out).unwrap();
    let mask = u64::from_str_radix(text.split_whitespace().nth(1).unwrap(), 16).unwrap();
    assert_eq!(mask & (1 << (libc::SIGHUP - 1)), 0, "{text}");
}

fn rss_kib(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

#[test]
fn output_without_newlines_keeps_memory_bounded() {
    let mut shim = Shim::spawn();
    let pid = shim.child.id();
    let baseline = rss_kib(pid);
    shim.start("head -c 200000000 /dev/zero | tr '\\0' a", false);
    let (mut peak, deadline) = (baseline, Instant::now() + Duration::from_secs(30));
    while Instant::now() < deadline {
        peak = peak.max(rss_kib(pid));
        if shim.pump(Duration::from_millis(50)).is_some() {
            break;
        }
    }
    assert!(
        peak < baseline + 32 * 1024,
        "RSS grew from {baseline} KiB to {peak} KiB"
    );
    let log = std::fs::read_to_string(shim.root.join("s.log")).unwrap();
    assert!(
        log.lines()
            .any(|l| l.len() == 4096 && l.bytes().all(|b| b == b'a'))
    );
}

#[test]
fn reap_mode_waits_for_orphaned_descendants() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("orphan-done");
    let script = format!("(sleep 0.25; touch '{}') & exit 7", marker.display());
    let status = Command::new(env!("CARGO_BIN_EXE_sable-shim"))
        .args(["--reap", "--", "/bin/sh", "-c", &script])
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(7));
    assert!(
        marker.exists(),
        "--reap exited before orphaned child finished"
    );
}
