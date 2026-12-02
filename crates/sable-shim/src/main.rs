//! `sable-shim`: per-session subreaper supervisor spawned by `sabled`.

mod logs;
mod tree;

use std::cell::Cell;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use camino::{Utf8Path, Utf8PathBuf};
use sable_ipc::shim::{
    DaemonToShim, INFRASTRUCTURE_PROCESSES, ShimCommand, ShimExit, ShimLaunch, ShimPhase,
    ShimToDaemon,
};
use sable_ipc::{LogStream, frame};

use crate::logs::{LogFile, LogPipeline};
use crate::tree::{Class, Classifier};

const START_TIMEOUT: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_millis(50);
const DRAIN_KILL_TIMEOUT: Duration = Duration::from_secs(3);
const ACK_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

static TERMINATE: AtomicBool = AtomicBool::new(false);

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[derive(Default)]
pub(crate) struct Outbox {
    stream: Mutex<Option<UnixStream>>,
}

impl Outbox {
    fn attach(&self, stream: UnixStream) {
        let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
        if let Ok(mut slot) = self.stream.lock() {
            *slot = Some(stream);
        }
    }

    fn detach(&self) {
        if let Ok(mut slot) = self.stream.lock() {
            *slot = None;
        }
    }

    pub(crate) fn send(&self, msg: &ShimToDaemon) -> bool {
        let (Ok(bytes), Ok(mut slot)) = (frame::encode(msg), self.stream.lock()) else {
            return false;
        };
        let Some(stream) = slot.as_mut() else {
            return false;
        };
        let ok = std::io::Write::write_all(stream, &bytes).is_ok();
        if !ok {
            // A timed-out write may have left half a frame on the wire. Closing the
            // connection, rather than only forgetting it, lets the daemon see the end
            // of the stream and reconnect for a fresh Hello.
            let _ = stream.shutdown(std::net::Shutdown::Both);
            *slot = None;
        }
        ok
    }
}

struct Args {
    session: String,
    control: Utf8PathBuf,
    log: Utf8PathBuf,
    result: Utf8PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let (mut session, mut control, mut log, mut result) = (None, None, None, None);
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let val = it
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--session" => session = Some(val),
            "--control" => control = Some(Utf8PathBuf::from(val)),
            "--log" => log = Some(Utf8PathBuf::from(val)),
            "--result" => result = Some(Utf8PathBuf::from(val)),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Args {
        session: session.ok_or("--session is required")?,
        control: control.ok_or("--control is required")?,
        log: log.ok_or("--log is required")?,
        result: result.ok_or("--result is required")?,
    })
}

extern "C" fn on_terminate(_: libc::c_int) {
    TERMINATE.store(true, Ordering::SeqCst);
}

fn install_process_settings() {
    // SAFETY: plain libc calls; signal handler only stores to an atomic.
    unsafe {
        libc::setsid();
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
        let handler = on_terminate as *const () as libc::sighandler_t;
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }
}

#[derive(Clone, Copy)]
struct Snapshot {
    phase: ShimPhase,
    primary_pid: Option<i32>,
    started_at_ms: Option<i64>,
}

struct Control {
    outbox: Arc<Outbox>,
    snapshot: Mutex<Snapshot>,
    session: String,
}

impl Control {
    fn set(&self, f: impl FnOnce(&mut Snapshot)) {
        if let Ok(mut snap) = self.snapshot.lock() {
            f(&mut snap);
        }
    }

    fn phase(&self, phase: ShimPhase) {
        self.set(|s| s.phase = phase);
        self.outbox.send(&ShimToDaemon::Phase {
            phase,
            at_ms: now_ms(),
        });
    }
}

fn accept_loop(listener: UnixListener, control: Arc<Control>, inbox: Sender<DaemonToShim>) {
    for stream in listener.incoming().flatten() {
        let Ok(writer) = stream.try_clone() else {
            continue;
        };
        control.outbox.attach(writer);
        if let Ok(snap) = control.snapshot.lock().map(|s| *s) {
            control.outbox.send(&ShimToDaemon::Hello {
                session_id: control.session.clone(),
                shim_pid: std::process::id(),
                phase: snap.phase,
                primary_pid: snap.primary_pid,
                started_at_ms: snap.started_at_ms,
            });
        }
        let (inbox, control) = (inbox.clone(), control.clone());
        let _ = std::thread::Builder::new()
            .name("control-read".into())
            .spawn(move || {
                let mut stream = stream;
                while let Ok(Some(msg)) = frame::read_message::<DaemonToShim>(&mut stream) {
                    if inbox.send(msg).is_err() {
                        break;
                    }
                }
                control.outbox.detach();
            });
    }
}

fn wait_for<T>(
    inbox: &Receiver<DaemonToShim>,
    timeout: Duration,
    mut accept: impl FnMut(DaemonToShim) -> Option<T>,
) -> Option<T> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if TERMINATE.load(Ordering::SeqCst) {
            return None;
        }
        match inbox.recv_timeout(Duration::from_millis(100)) {
            Ok(msg) => {
                if let Some(val) = accept(msg) {
                    return Some(val);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
    None
}

fn build_command(cmd: &ShimCommand, working_dir: Option<&Utf8Path>) -> Command {
    use std::os::unix::process::CommandExt;

    let mut command = Command::new(&cmd.program);
    command.args(&cmd.args);
    // Ignored signals stay ignored across exec; the shim ignores SIGHUP, its children must not.
    // SAFETY: signal() is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            Ok(())
        });
    }
    if let Some(dir) = working_dir {
        command.current_dir(dir);
    }
    for (key, value) in &cmd.env {
        match value {
            Some(v) => command.env(key, v),
            None => command.env_remove(key),
        };
    }
    command
}

fn signal_all(pids: &[i32], signal: libc::c_int) {
    for &pid in pids {
        // SAFETY: sending a signal to a pid has no memory-safety implications.
        unsafe { libc::kill(pid, signal) };
    }
}

fn reap(primary: i32) -> Option<libc::c_int> {
    let mut primary_status = None;
    loop {
        let mut status: libc::c_int = 0;
        // SAFETY: `status` is a valid out pointer for the duration of the call.
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if pid <= 0 {
            break;
        }
        if pid == primary {
            primary_status = Some(status);
        }
    }
    primary_status
}

fn write_result(path: &Utf8Path, exit: &ShimExit) {
    let Ok(bytes) = frame::encode(exit) else {
        return;
    };
    let tmp = Utf8PathBuf::from(format!("{path}.tmp"));
    if std::fs::write(&tmp, &bytes[4..]).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn session_members(cgroup_dir: Option<&Utf8Path>, shim_pid: i32) -> Vec<i32> {
    let pids = match cgroup_dir {
        Some(dir) => {
            let mut pids = tree::cgroup_members(dir, shim_pid);
            for pid in tree::descendants(shim_pid) {
                if !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
            pids
        }
        None => tree::descendants(shim_pid),
    };
    pids.into_iter().filter(|&pid| tree::is_live(pid)).collect()
}

fn is_wrapper_process(info: &tree::ProcInfo) -> bool {
    let matches_wrapper =
        |name: &str| matches!(name, "bwrap" | "pv-bwrap" | "srt-bwrap" | "sable-shim");
    matches_wrapper(&info.argv0) || info.exe.as_deref().is_some_and(matches_wrapper)
}

fn has_wrapper_process(members: &[i32]) -> bool {
    members
        .iter()
        .any(|&pid| tree::inspect(pid).is_some_and(|info| is_wrapper_process(&info)))
}

fn filter_graceful_stop_targets(
    members: &[i32],
    mut inspect: impl FnMut(i32) -> Option<tree::ProcInfo>,
) -> Vec<i32> {
    members
        .iter()
        .copied()
        .filter(|&pid| !inspect(pid).is_some_and(|info| is_wrapper_process(&info)))
        .collect()
}

fn graceful_stop_targets(members: &[i32]) -> Vec<i32> {
    filter_graceful_stop_targets(members, tree::inspect)
}

struct Supervisor<'a> {
    launch: &'a ShimLaunch,
    control: &'a Control,
    logs: &'a LogPipeline,
    classifier: Classifier,
    shim_pid: i32,
    shared_prefix: Cell<bool>,
    left_infrastructure: Cell<bool>,
}

impl Supervisor<'_> {
    fn members(&self) -> Vec<i32> {
        session_members(self.launch.cgroup_dir.as_deref(), self.shim_pid)
    }

    fn foreground(&self, pids: &[i32]) -> Vec<i32> {
        pids.iter()
            .filter_map(|&pid| tree::inspect(pid))
            .filter(|info| self.classifier.classify(info) == Class::Foreground)
            .map(|info| info.pid)
            .collect()
    }

    fn run_drain_kill(&self) {
        let Some(cmd) = &self.launch.drain_kill else {
            return;
        };
        self.logs.note(&format!(
            "running {} to stop leftover processes",
            cmd.program
        ));
        let Ok(mut child) = build_command(cmd, Some(&self.launch.working_dir))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        let deadline = Instant::now() + DRAIN_KILL_TIMEOUT;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(TICK);
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    fn run(&self, primary: i32, started_at_ms: i64, inbox: &Receiver<DaemonToShim>) -> ShimExit {
        let (mut phase, mut primary_status) = (ShimPhase::Bootstrapping, None);
        let (mut drain_deadline, mut drain_timed_out) = (None, false);
        let (mut stopping, mut forced) = (false, false);
        let (mut saw_foreground, mut graceful_sent) = (false, false);
        let drain = Duration::from_millis(self.launch.graceful_drain_ms);

        loop {
            if let Some(status) = reap(primary) {
                primary_status = Some(status);
            }
            while let Ok(msg) = inbox.try_recv() {
                match msg {
                    DaemonToShim::Stop { grace_ms } => {
                        self.begin_stop(
                            &mut stopping,
                            &mut graceful_sent,
                            &mut phase,
                            &mut drain_deadline,
                            grace_ms,
                        );
                    }
                    DaemonToShim::SharedPrefix(shared) => self.shared_prefix.set(shared),
                    _ => {}
                }
            }
            if TERMINATE.swap(false, Ordering::SeqCst) {
                self.begin_stop(
                    &mut stopping,
                    &mut graceful_sent,
                    &mut phase,
                    &mut drain_deadline,
                    3000,
                );
            }

            let members = self.members();
            if members.is_empty() && primary_status.is_some() {
                if phase != ShimPhase::Draining {
                    self.control.phase(ShimPhase::Draining);
                }
                break;
            }
            if stopping && !forced && !graceful_sent {
                let candidates = if self.shared_prefix.get() {
                    self.foreground(&members)
                } else {
                    members.clone()
                };
                let targets = graceful_stop_targets(&candidates);
                if !targets.is_empty() {
                    signal_all(&targets, libc::SIGTERM);
                    graceful_sent = true;
                }
            }
            let shared = self.shared_prefix.get();
            let foreground = if stopping && !shared {
                0
            } else {
                self.foreground(&members).len()
            };
            if shared && foreground == 0 && (primary_status.is_some() || stopping) {
                if phase != ShimPhase::Draining {
                    self.control.phase(ShimPhase::Draining);
                }
                if !members.is_empty() {
                    self.logs
                        .note("leaving the Wine prefix running for the other session using it");
                    self.left_infrastructure.set(true);
                }
                break;
            }

            match phase {
                // A stop keeps draining toward its deadline while the game dies.
                ShimPhase::Bootstrapping | ShimPhase::Draining if foreground > 0 && !stopping => {
                    if phase == ShimPhase::Draining {
                        self.logs
                            .note("foreground process appeared again, resuming");
                    }
                    saw_foreground = true;
                    phase = ShimPhase::Running;
                    drain_deadline = None;
                    self.control.phase(phase);
                }
                ShimPhase::Bootstrapping if foreground == 0 => {
                    // Do not start draining while a bwrap/reaper wrapper is still launching the game.
                    if primary_status.is_some() || saw_foreground || !has_wrapper_process(&members)
                    {
                        phase = ShimPhase::Draining;
                        drain_deadline = Some(Instant::now() + drain);
                        self.control.phase(phase);
                    }
                }
                ShimPhase::Running if foreground == 0 => {
                    phase = ShimPhase::Draining;
                    drain_deadline = Some(Instant::now() + drain);
                    self.control.phase(phase);
                }
                _ => {}
            }

            if phase == ShimPhase::Draining
                && drain_deadline.is_some_and(|d| Instant::now() >= d)
                && !forced
            {
                forced = true;
                if !stopping {
                    drain_timed_out = true;
                    self.logs.note(&format!(
                        "{} process(es) still running after the {} ms drain period",
                        members.len(),
                        drain.as_millis()
                    ));
                }
                if shared {
                    signal_all(&self.foreground(&self.members()), libc::SIGKILL);
                } else {
                    self.run_drain_kill();
                    if let Some(dir) = &self.launch.cgroup_dir {
                        let _ = std::fs::write(dir.join("cgroup.kill"), "1");
                    }
                    signal_all(&self.members(), libc::SIGKILL);
                }
            }
            std::thread::sleep(TICK);
        }

        let (exit_code, signal) = match primary_status {
            Some(s) if libc::WIFEXITED(s) => (Some(libc::WEXITSTATUS(s)), None),
            Some(s) if libc::WIFSIGNALED(s) => (None, Some(libc::WTERMSIG(s))),
            _ => (None, None),
        };
        ShimExit {
            exit_code,
            signal,
            started_at_ms,
            ended_at_ms: now_ms(),
            drain_timed_out,
            stopped_by_request: stopping,
        }
    }

    fn begin_stop(
        &self,
        stopping: &mut bool,
        graceful_sent: &mut bool,
        phase: &mut ShimPhase,
        deadline: &mut Option<Instant>,
        grace_ms: u64,
    ) {
        if *stopping {
            return;
        }
        *stopping = true;
        self.logs.note("stop requested, sending SIGTERM");
        let members = self.members();
        let candidates = if self.shared_prefix.get() {
            self.foreground(&members)
        } else {
            members
        };
        let targets = graceful_stop_targets(&candidates);
        if !targets.is_empty() {
            signal_all(&targets, libc::SIGTERM);
            *graceful_sent = true;
        }
        *deadline = Some(Instant::now() + Duration::from_millis(grace_ms));
        if *phase != ShimPhase::Draining {
            *phase = ShimPhase::Draining;
            self.control.phase(*phase);
        }
    }
}

/// Minimal in-sandbox subreaper (`sable-shim --reap -- <prog> [args...]`).
///
/// Bubblewrap's PID 1 exits (killing the whole PID namespace) as soon as its direct
/// child exits. Running as PID 2 with `PR_SET_CHILD_SUBREAPER` keeps Wine's `wineserver`
/// and double-forked game launchers alive until every descendant exits cleanly.
fn run_reaper(mut args: impl Iterator<Item = String>) -> ExitCode {
    let first = match args.next() {
        Some(a) if a == "--" => args.next(),
        other => other,
    };
    let Some(program) = first else {
        eprintln!("sable-shim: --reap requires a command");
        return ExitCode::from(2);
    };
    // SAFETY: plain prctl syscall with no memory safety preconditions.
    unsafe {
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
    }
    let child = match Command::new(&program).args(args).spawn() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("sable-shim: cannot start {program}: {err}");
            return ExitCode::from(127);
        }
    };
    let primary = i32::try_from(child.id()).unwrap_or(i32::MAX);
    drop(child);

    let mut primary_status: Option<libc::c_int> = None;
    loop {
        let mut status: libc::c_int = 0;
        // SAFETY: `status` is a valid out pointer for the duration of the call.
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if pid == primary {
            primary_status = Some(status);
        }
    }

    match primary_status {
        Some(s) if libc::WIFEXITED(s) => {
            ExitCode::from(u8::try_from(libc::WEXITSTATUS(s)).unwrap_or(1))
        }
        Some(s) if libc::WIFSIGNALED(s) => {
            ExitCode::from(u8::try_from(128 + libc::WTERMSIG(s)).unwrap_or(1))
        }
        _ => ExitCode::SUCCESS,
    }
}

fn main() -> ExitCode {
    let mut raw_args = std::env::args().skip(1).peekable();
    if raw_args.peek().map(String::as_str) == Some("--reap") {
        let _ = raw_args.next();
        return run_reaper(raw_args);
    }
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("sable-shim: {err}");
            return ExitCode::from(2);
        }
    };
    install_process_settings();

    let _ = std::fs::remove_file(&args.control);
    if let Some(parent) = args.control.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let listener = match UnixListener::bind(&args.control) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("sable-shim: cannot bind {}: {err}", args.control);
            return ExitCode::from(1);
        }
    };

    let control = Arc::new(Control {
        outbox: Arc::new(Outbox::default()),
        snapshot: Mutex::new(Snapshot {
            phase: ShimPhase::WaitingForStart,
            primary_pid: None,
            started_at_ms: None,
        }),
        session: args.session.clone(),
    });
    let (inbox_tx, inbox) = mpsc::channel();
    let c = control.clone();
    let _ = std::thread::Builder::new()
        .name("control-accept".into())
        .spawn(move || accept_loop(listener, c, inbox_tx));

    let start = wait_for(&inbox, START_TIMEOUT, |m| match m {
        DaemonToShim::Start(l) => Some(Some(*l)),
        DaemonToShim::Stop { .. } => Some(None),
        _ => None,
    });
    let Some(Some(launch)) = start else {
        let _ = std::fs::remove_file(&args.control);
        // Stopped before Start: the game is never launched.
        return if start.is_some() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        };
    };

    let log_file = match LogFile::open(&args.log) {
        Ok(file) => file,
        Err(err) => {
            control.outbox.send(&ShimToDaemon::SpawnFailed {
                message: format!("cannot open log file {}: {err}", args.log),
            });
            let _ = std::fs::remove_file(&args.control);
            return ExitCode::from(1);
        }
    };
    let mut logs = LogPipeline::new(log_file, control.outbox.clone());

    let started_at_ms = now_ms();
    let mut child = match build_command(&launch.command, Some(&launch.working_dir))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            let message = format!("cannot start {}: {err}", launch.command.program);
            logs.note(&message);
            control.outbox.send(&ShimToDaemon::SpawnFailed { message });
            write_result(
                &args.result,
                &ShimExit {
                    exit_code: Some(127),
                    signal: None,
                    started_at_ms,
                    ended_at_ms: now_ms(),
                    drain_timed_out: false,
                    stopped_by_request: false,
                },
            );
            logs.finish(Duration::from_secs(1));
            let _ = std::fs::remove_file(&args.control);
            return ExitCode::from(1);
        }
    };
    let primary = i32::try_from(child.id()).unwrap_or(i32::MAX);
    if let Some(out) = child.stdout.take() {
        logs.capture(LogStream::Stdout, out);
    }
    if let Some(err) = child.stderr.take() {
        logs.capture(LogStream::Stderr, err);
    }
    drop(child);

    control.set(|s| {
        s.phase = ShimPhase::Bootstrapping;
        s.primary_pid = Some(primary);
        s.started_at_ms = Some(started_at_ms);
    });
    control.outbox.send(&ShimToDaemon::Spawned {
        primary_pid: primary,
        started_at_ms,
    });
    logs.note(&format!("started pid {primary}"));

    let supervisor = Supervisor {
        launch: &launch,
        control: &control,
        logs: &logs,
        classifier: Classifier::new(
            INFRASTRUCTURE_PROCESSES,
            &launch.include_process_names,
            &launch.exclude_process_names,
        ),
        shim_pid: i32::try_from(std::process::id()).unwrap_or(i32::MAX),
        shared_prefix: Cell::new(launch.shared_prefix),
        left_infrastructure: Cell::new(false),
    };
    let exit = supervisor.run(primary, started_at_ms, &inbox);

    logs.note(&match (exit.exit_code, exit.signal) {
        (Some(code), _) => format!("session ended, exit code {code}"),
        (None, Some(sig)) => format!("session ended, killed by signal {sig}"),
        _ => "session ended".to_string(),
    });
    let lingering = supervisor.left_infrastructure.get();
    let shim_pid = supervisor.shim_pid;
    let mut logs = Some(logs);
    if !lingering && let Some(logs) = logs.take() {
        logs.finish(Duration::from_secs(2));
    }
    control.set(|s| s.phase = ShimPhase::Exited);
    write_result(&args.result, &exit);

    if control.outbox.send(&ShimToDaemon::Exited(exit)) {
        let _ = wait_for(&inbox, ACK_TIMEOUT, |m| {
            matches!(m, DaemonToShim::AckExit).then_some(())
        });
    }
    let _ = std::fs::remove_file(&args.control);
    if lingering {
        while !session_members(launch.cgroup_dir.as_deref(), shim_pid).is_empty() {
            let _ = reap(0);
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    if let Some(logs) = logs {
        logs.finish(Duration::from_secs(2));
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::ProcInfo;

    #[test]
    fn graceful_stop_excludes_bwrap_and_pv_bwrap() {
        let procs = [
            (
                10,
                Some(ProcInfo {
                    pid: 10,
                    argv0: "bwrap".into(),
                    exe: Some("bwrap".into()),
                }),
            ),
            (
                11,
                Some(ProcInfo {
                    pid: 11,
                    argv0: "srt-bwrap".into(),
                    exe: Some("srt-bwrap".into()),
                }),
            ),
            (
                12,
                Some(ProcInfo {
                    pid: 12,
                    argv0: "pv-bwrap".into(),
                    exe: None,
                }),
            ),
            (
                13,
                Some(ProcInfo {
                    pid: 13,
                    argv0: "sable-shim".into(),
                    exe: Some("sable-shim".into()),
                }),
            ),
            (
                14,
                Some(ProcInfo {
                    pid: 14,
                    argv0: "game.x86_64".into(),
                    exe: Some("game.x86_64".into()),
                }),
            ),
            (
                15,
                Some(ProcInfo {
                    pid: 15,
                    argv0: "wineserver".into(),
                    exe: Some("wineserver".into()),
                }),
            ),
            (16, None),
        ];
        let pids: Vec<i32> = procs.iter().map(|(pid, _)| *pid).collect();
        let targets = filter_graceful_stop_targets(&pids, |pid| {
            procs
                .iter()
                .find(|(p, _)| *p == pid)
                .and_then(|(_, i)| i.clone())
        });
        assert_eq!(targets, vec![14, 15, 16]);
    }
}
