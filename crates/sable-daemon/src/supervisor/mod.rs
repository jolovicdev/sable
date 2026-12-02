//! Session lifecycle: preparation, shim supervision, re-attachment and post-exit work.

pub mod backend;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::config::HookCommand;
use sable_core::records::{Session, SessionKind, SnapshotTrigger};
use sable_core::time::unix_now;
use sable_core::{
    Game, LaunchTarget, ResolvedConfig, SableError, SessionId, SessionState, WineTool,
};
use sable_db::repo::{games, sessions, snapshots as snapshot_repo, targets};
use sable_ipc::frame::async_io;
use sable_ipc::shim::{DaemonToShim, ShimCommand, ShimExit, ShimLaunch, ShimPhase, ShimToDaemon};
use sable_ipc::{Event, LogLine, LogStream, SessionInfo};
use sable_runners::PreparedLaunch;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use self::backend::{ShimSpawn, SpawnedShim, watch_cgroup_empty};
use crate::runners::Launchable;
use crate::state::{Daemon, conflict, ensure_parent, lock};
use crate::{leases, snapshots};

struct SessionRuntime {
    info: SessionInfo,
    shim: Option<SpawnedShim>,
    config: Option<ResolvedConfig>,
}

pub struct LiveSession {
    pub id: SessionId,
    pub game: Game,
    pub kind: SessionKind,
    runtime: Mutex<SessionRuntime>,
    logs: Mutex<VecDeque<LogLine>>,
    control: tokio::sync::Mutex<Option<OwnedWriteHalf>>,
    started_at_ms: AtomicI64,
    prefix: Option<Utf8PathBuf>,
    effective_home: Option<Utf8PathBuf>,
    /// Set by a stop that arrives before the shim can take it; `start` checks it
    /// before each step that brings the game closer to running.
    stop_requested: AtomicBool,
}

impl LiveSession {
    fn new(
        session: &Session,
        game: Game,
        prefix: Option<Utf8PathBuf>,
        effective_home: Option<Utf8PathBuf>,
    ) -> Arc<Self> {
        let info = SessionInfo::from_session(session, &game);
        Arc::new(Self {
            id: session.id,
            game,
            kind: session.kind.clone(),
            runtime: Mutex::new(SessionRuntime {
                info,
                shim: None,
                config: None,
            }),
            logs: Mutex::new(VecDeque::with_capacity(256)),
            control: tokio::sync::Mutex::new(None),
            started_at_ms: AtomicI64::new(session.started_at * 1000),
            prefix,
            effective_home,
            stop_requested: AtomicBool::new(false),
        })
    }

    fn check_stop(&self) -> Result<(), SableError> {
        if self.stop_requested.load(Ordering::SeqCst) {
            return Err(SableError::Cancelled);
        }
        Ok(())
    }

    pub fn info(&self) -> SessionInfo {
        lock(&self.runtime).info.clone()
    }

    pub fn recent_logs(&self, tail: usize) -> Vec<LogLine> {
        let ring = lock(&self.logs);
        ring.iter()
            .skip(ring.len().saturating_sub(tail))
            .cloned()
            .collect()
    }

    fn push_logs(&self, lines: &[LogLine]) {
        let mut ring = lock(&self.logs);
        for line in lines {
            if ring.len() == 5000 {
                ring.pop_front();
            }
            ring.push_back(line.clone());
        }
    }

    async fn send(&self, msg: &DaemonToShim) -> bool {
        let mut guard = self.control.lock().await;
        let Some(writer) = guard.as_mut() else {
            return false;
        };
        if async_io::write_message(writer, msg).await.is_ok() {
            return true;
        }
        *guard = None;
        false
    }
}

async fn set_state(daemon: &Daemon, live: &LiveSession, state: SessionState) {
    let id = live.id;
    if let Err(err) = daemon
        .db
        .write(move |tx| sessions::set_state(tx, id, state))
        .await
    {
        tracing::warn!(%err, "cannot persist session state");
    }
    let info = {
        let mut rt = lock(&live.runtime);
        rt.info.state = state;
        rt.info.clone()
    };
    daemon.emit(Event::Session(info));
}

fn note(daemon: &Daemon, live: &LiveSession, text: impl Into<String>) {
    let line = LogLine {
        seq: 0,
        ts_ms: unix_now() * 1000,
        stream: LogStream::Sable,
        text: format!("[sable] {}", text.into()),
    };
    tracing::info!(session = %live.id, "{}", line.text);
    let path = live.info().log_path;
    let _ = ensure_parent(&path);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = std::io::Write::write_all(&mut f, format!("{}\n", line.text).as_bytes());
    }
    live.push_logs(std::slice::from_ref(&line));
    daemon.emit(Event::Log {
        session: live.id,
        lines: vec![line],
    });
}

pub fn pick_target(
    targets: &[LaunchTarget],
    game: &Game,
    requested: Option<&str>,
) -> Result<LaunchTarget, SableError> {
    if let Some(name) = requested {
        return targets
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(name) || t.id.to_string() == name)
            .cloned()
            .ok_or_else(|| SableError::not_found("launch target", name));
    }
    game.default_target_id
        .and_then(|id| targets.iter().find(|t| t.id == id))
        .or_else(|| targets.first())
        .cloned()
        .ok_or_else(|| SableError::invalid(format!("{} has no launch target", game.title)))
}

pub async fn launch(
    daemon: &Arc<Daemon>,
    game_ref: &str,
    target_name: Option<&str>,
) -> Result<SessionInfo, SableError> {
    let game = daemon.find_game(game_ref).await?;
    if daemon.live_for_game(game.id).is_some() {
        return Err(SableError::AlreadyRunning { game: game.title });
    }
    let gid = game.id;
    let all = daemon
        .db
        .read(move |c| targets::list_for_game(c, gid))
        .await?;
    let target = pick_target(&all, &game, target_name)?;
    let config = daemon.resolve_config(&game, Some(&target)).await?;
    let id = SessionId::new();
    let prepared =
        crate::runners::prepare(daemon, id, &game, Launchable::Target(&target), config).await?;
    begin(
        daemon,
        id,
        game,
        SessionKind::Game,
        Some(target.id),
        prepared,
    )
    .await
}

pub async fn launch_tool(
    daemon: &Arc<Daemon>,
    game_ref: &str,
    tool: &WineTool,
) -> Result<SessionInfo, SableError> {
    let game = daemon.find_game(game_ref).await?;
    tool.validate()?;
    let config = daemon.resolve_config(&game, None).await?;
    let id = SessionId::new();
    let prepared =
        crate::runners::prepare(daemon, id, &game, Launchable::Tool(tool), config).await?;
    begin(
        daemon,
        id,
        game,
        SessionKind::Tool(tool.name().to_string()),
        None,
        prepared,
    )
    .await
}

async fn begin(
    daemon: &Arc<Daemon>,
    id: SessionId,
    game: Game,
    kind: SessionKind,
    target_id: Option<sable_core::TargetId>,
    prepared: PreparedLaunch,
) -> Result<SessionInfo, SableError> {
    let log_path = match &kind {
        SessionKind::Game => daemon.paths.session_log(&game.slug, id),
        SessionKind::Tool(name) => daemon
            .paths
            .session_log(&format!("{}-{name}", game.slug), id),
    };
    let session = Session {
        id,
        game_id: game.id,
        kind,
        target_id,
        state: SessionState::Preparing,
        cgroup_unit: None,
        shim_pid: None,
        boot_id: daemon.boot_id.clone(),
        started_at: unix_now(),
        ended_at: None,
        duration_seconds: 0,
        exit_code: None,
        failure_reason: None,
        log_path,
    };
    let effective_home = Some(
        prepared
            .effective_home
            .clone()
            .unwrap_or_else(|| daemon.paths.home.clone()),
    );
    let live = LiveSession::new(
        &session,
        game.clone(),
        prepared.prefix.clone(),
        effective_home,
    );
    lock(&live.runtime).config = Some(prepared.config.clone());
    {
        let mut map = lock(&daemon.sessions);
        if session.kind.is_game()
            && map
                .values()
                .any(|s| s.game.id == game.id && s.kind.is_game())
        {
            drop(map);
            crate::runners::release(daemon, id);
            return Err(SableError::AlreadyRunning { game: game.title });
        }
        map.insert(id, live.clone());
    }
    let row = session.clone();
    if let Err(err) = daemon.db.write(move |tx| sessions::insert(tx, &row)).await {
        lock(&daemon.sessions).remove(&id);
        crate::runners::release(daemon, id);
        return Err(err.into());
    }
    let info = live.info();
    daemon.emit(Event::Session(info.clone()));
    let d = daemon.clone();
    tokio::spawn(async move {
        let outcome = match start(&d, &live, prepared).await {
            Ok((reader, shim)) => supervise(&d, &live, reader, &shim).await,
            Err(SableError::Cancelled) => Outcome::Failed("stopped before the game started".into()),
            Err(err) => Outcome::Failed(err.to_string()),
        };
        finalize(&d, &live, outcome).await;
    });
    Ok(info)
}

enum Outcome {
    Exit(ShimExit),
    Failed(String),
    Unsupervised { ended_at: i64, reason: String },
}

async fn run_hook(cmd: &HookCommand, working_dir: &Utf8Path) -> Result<(), String> {
    let mut c = tokio::process::Command::new(&cmd.program);
    c.args(&cmd.args)
        .current_dir(cmd.working_dir.as_deref().unwrap_or(working_dir))
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let timeout = cmd
        .timeout_ms
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(60));
    match tokio::time::timeout(timeout, c.status()).await {
        Ok(Ok(s)) if s.success() => Ok(()),
        Ok(Ok(s)) => Err(format!("{} exited with {s}", cmd.program)),
        Ok(Err(e)) => Err(format!("cannot run {}: {e}", cmd.program)),
        Err(_) => Err(format!(
            "{} timed out after {} ms",
            cmd.program,
            timeout.as_millis()
        )),
    }
}

async fn take_snapshot(
    daemon: &Daemon,
    live: &LiveSession,
    config: &ResolvedConfig,
    trigger: SnapshotTrigger,
) {
    let Some(templates) = config.save_paths.value.clone() else {
        return;
    };
    let effective_home = if let Some(home) = &live.effective_home {
        home.clone()
    } else {
        let program = sable_runners::launch::effective_sandbox_program(
            &live.game.runner_kind,
            &daemon.runners.emulators,
            &daemon.paths.home,
        );
        let sandbox_mode = match &config.sandbox.value {
            Some(sb) => sable_runners::sandbox::check_compatibility(
                &live.game.runner_kind,
                program,
                sb,
                config.sandbox.source,
            )
            .unwrap_or(sable_runners::sandbox::SandboxMode::Disabled),
            None => sable_runners::sandbox::SandboxMode::Disabled,
        };
        match sandbox_mode {
            sable_runners::sandbox::SandboxMode::Bwrap
                if config
                    .sandbox
                    .value
                    .as_ref()
                    .is_some_and(|s| s.isolate_home) =>
            {
                sable_runners::launch::resolve_sandbox_home(
                    config,
                    &daemon.paths.data,
                    &live.game.slug,
                )
            }
            sable_runners::sandbox::SandboxMode::Bwrap => daemon.paths.home.clone(),
            sable_runners::sandbox::SandboxMode::HomeOnly => {
                sable_runners::launch::resolve_sandbox_home(
                    config,
                    &daemon.paths.data,
                    &live.game.slug,
                )
            }
            sable_runners::sandbox::SandboxMode::Disabled
            | sable_runners::sandbox::SandboxMode::Bypass => {
                if config.sandbox_home.source >= sable_core::config::ConfigSource::Game
                    && let Some(home) = &config.sandbox_home.value
                {
                    home.clone()
                } else {
                    daemon.paths.home.clone()
                }
            }
        }
    };
    let paths = snapshots::expand_paths(
        &templates,
        live.game.install_dir.as_deref(),
        live.prefix.as_deref(),
        &effective_home,
    );
    let (dir, gid, sid) = (
        daemon.paths.snapshots().join(&live.game.slug),
        live.game.id,
        live.id,
    );
    match tokio::task::spawn_blocking(move || {
        snapshots::create(&dir, gid, Some(sid), trigger, &paths)
    })
    .await
    {
        Ok(Ok(Some(snap))) => {
            let size = snap.byte_size;
            if let Err(err) = daemon
                .db
                .write(move |tx| snapshot_repo::insert(tx, &snap))
                .await
            {
                tracing::warn!(%err, "cannot record snapshot");
            } else {
                note(
                    daemon,
                    live,
                    format!("saved {} snapshot ({size} bytes)", trigger.as_str()),
                );
            }
        }
        Ok(Ok(None)) => {}
        Ok(Err(err)) => note(daemon, live, format!("save snapshot failed: {err}")),
        Err(err) => tracing::warn!(%err, "snapshot task failed"),
    }
}

async fn sync_cloud(daemon: &Daemon, live: &LiveSession, trigger: SnapshotTrigger) {
    match crate::stores::cloud_sync(daemon, &live.game, live.id, live.prefix.as_deref(), trigger)
        .await
    {
        Ok(c) if c.is_empty() => {}
        Ok(c) => note(
            daemon,
            live,
            format!(
                "cloud saves differ from local saves ({}); kept the local copies and saved a snapshot",
                c.join(", ")
            ),
        ),
        Err(SableError::Keyring { .. }) => {}
        Err(err) => note(daemon, live, format!("cloud save sync failed: {err}")),
    }
}

async fn connect_control(path: &Utf8Path) -> Result<UnixStream, SableError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match UnixStream::connect(path).await {
            Ok(s) => return Ok(s),
            Err(err) if tokio::time::Instant::now() >= deadline => {
                return Err(SableError::internal(format!(
                    "cannot reach session supervisor at {path}: {err}"
                )));
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
}

async fn start(
    daemon: &Arc<Daemon>,
    live: &Arc<LiveSession>,
    prepared: PreparedLaunch,
) -> Result<(OwnedReadHalf, SpawnedShim), SableError> {
    crate::runners::record_claim(daemon, live.id).await?;
    if live.kind.is_game() {
        take_snapshot(daemon, live, &prepared.config, SnapshotTrigger::PreLaunch).await;
        sync_cloud(daemon, live, SnapshotTrigger::PreLaunch).await;
    }
    live.check_stop()?;
    for (path, contents) in &prepared.temp_files {
        leases::temp_file(&daemon.db, live.id, path, contents).await?;
    }
    if live.kind.is_game() {
        leases::acquire(daemon, live.id, &prepared.config);
        if let Some(hook) = &prepared.config.pre_launch_cmd.value {
            note(
                daemon,
                live,
                format!("running pre-launch command {}", hook.program),
            );
            run_hook(hook, &prepared.spec.working_dir)
                .await
                .map_err(|m| conflict(format!("pre-launch command failed: {m}")))?;
        }
    }

    live.check_stop()?;
    let control = daemon.paths.session_control(live.id);
    let shim = daemon
        .backend
        .spawn(ShimSpawn {
            session_id: live.id,
            shim_bin: daemon.shim_bin.clone(),
            control: control.clone(),
            log: live.info().log_path,
            result: daemon.paths.session_result(live.id),
        })
        .await?;
    {
        let mut rt = lock(&live.runtime);
        rt.shim = Some(shim.clone());
        rt.info.pid = Some(shim.pid);
        rt.info.cgroup_unit = shim.cgroup_unit.clone();
    }
    let (id, unit, pid) = (live.id, shim.cgroup_unit.clone(), shim.pid);
    daemon
        .db
        .write(move |tx| sessions::set_supervision(tx, id, unit.as_deref(), Some(pid)))
        .await?;

    let (reader, mut writer) = connect_control(&control).await?.into_split();
    let partners = crate::runners::prefix_partners(daemon, live.id);
    let display = prepared.spec.display_command();
    let launch = ShimLaunch {
        command: ShimCommand {
            program: prepared.spec.program,
            args: prepared.spec.args,
            env: prepared.spec.env,
        },
        working_dir: prepared.spec.working_dir,
        graceful_drain_ms: prepared.config.graceful_drain_ms(),
        include_process_names: prepared
            .config
            .include_process_names
            .value
            .unwrap_or_default(),
        exclude_process_names: prepared
            .config
            .exclude_process_names
            .value
            .unwrap_or_default(),
        drain_kill: prepared.drain_kill.map(|k| ShimCommand {
            program: k.program,
            args: k.args,
            env: k.env,
        }),
        cgroup_dir: shim.cgroup_dir.clone(),
        shared_prefix: !partners.is_empty(),
    };
    {
        // The writer is published only after Start is written, and the stop check
        // runs under the same lock, so a Stop can never reach the shim ahead of Start.
        let mut slot = live.control.lock().await;
        if let Err(err) = live.check_stop() {
            drop(slot);
            daemon.backend.kill(&shim).await;
            return Err(err);
        }
        note(daemon, live, format!("launching {display}"));
        let start = DaemonToShim::Start(Box::new(launch));
        if async_io::write_message(&mut writer, &start).await.is_err() {
            drop(slot);
            daemon.backend.kill(&shim).await;
            return Err(SableError::internal(
                "session supervisor closed its control socket",
            ));
        }
        *slot = Some(writer);
    }
    set_state(daemon, live, SessionState::Bootstrapping).await;
    for partner in partners {
        if let Some(other) = daemon.live_session(partner) {
            other.send(&DaemonToShim::SharedPrefix(true)).await;
        }
    }
    Ok((reader, shim))
}

async fn pump(daemon: &Daemon, live: &LiveSession, mut reader: OwnedReadHalf) -> Option<ShimExit> {
    while let Ok(Some(msg)) = async_io::read_message::<ShimToDaemon, _>(&mut reader).await {
        match msg {
            ShimToDaemon::Hello {
                phase,
                started_at_ms,
                ..
            } => {
                if let Some(ms) = started_at_ms {
                    live.started_at_ms.store(ms, Ordering::Relaxed);
                }
                apply_phase(daemon, live, phase).await;
            }
            ShimToDaemon::Spawned {
                started_at_ms,
                primary_pid,
            } => {
                live.started_at_ms.store(started_at_ms, Ordering::Relaxed);
                let cfg = lock(&live.runtime).config.clone();
                if live.kind.is_game()
                    && let Some(cfg) = cfg
                {
                    leases::register_gamemode(daemon, live.id, &cfg, primary_pid).await;
                }
            }
            ShimToDaemon::SpawnFailed { message } => note(daemon, live, message),
            ShimToDaemon::Phase { phase, .. } => apply_phase(daemon, live, phase).await,
            ShimToDaemon::Logs { lines } => {
                live.push_logs(&lines);
                daemon.emit(Event::Log {
                    session: live.id,
                    lines,
                });
            }
            ShimToDaemon::LogsDropped { count } => daemon.emit(Event::LogDropped {
                session: live.id,
                count,
            }),
            ShimToDaemon::Exited(exit) => {
                live.send(&DaemonToShim::AckExit).await;
                return Some(exit);
            }
        }
    }
    None
}

async fn apply_phase(daemon: &Daemon, live: &LiveSession, phase: ShimPhase) {
    let state = match phase {
        ShimPhase::WaitingForStart | ShimPhase::Bootstrapping => SessionState::Bootstrapping,
        ShimPhase::Running => SessionState::Running,
        ShimPhase::Draining => SessionState::Draining,
        ShimPhase::Exited => return,
    };
    if live.info().state != state {
        set_state(daemon, live, state).await;
    }
}

fn read_result(path: &Utf8Path) -> Option<ShimExit> {
    sable_ipc::frame::decode(&std::fs::read(path).ok()?).ok()
}

fn shim_alive(pid: i32, session: SessionId) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|cmd| {
            let text = String::from_utf8_lossy(&cmd);
            text.contains("sable-shim") && text.contains(&session.to_string())
        })
        .unwrap_or(false)
}

async fn supervise(
    daemon: &Arc<Daemon>,
    live: &Arc<LiveSession>,
    reader: OwnedReadHalf,
    shim: &SpawnedShim,
) -> Outcome {
    let mut reader = Some(reader);
    let emptied = shim.cgroup_dir.clone().map(watch_cgroup_empty);
    let (result_path, control_path) = (
        daemon.paths.session_result(live.id),
        daemon.paths.session_control(live.id),
    );
    loop {
        if let Some(r) = reader.take()
            && let Some(exit) = pump(daemon, live, r).await
        {
            return Outcome::Exit(exit);
        }
        *live.control.lock().await = None;
        loop {
            if let Some(exit) = read_result(&result_path) {
                return Outcome::Exit(exit);
            }
            if !shim_alive(shim.pid, live.id) {
                tokio::time::sleep(Duration::from_millis(100)).await;
                return read_result(&result_path).map_or_else(
                    || Outcome::Failed("session supervisor exited unexpectedly".into()),
                    Outcome::Exit,
                );
            }
            if let Ok(stream) = UnixStream::connect(&control_path).await {
                let (r, w) = stream.into_split();
                *live.control.lock().await = Some(w);
                reader = Some(r);
                break;
            }
            match &emptied {
                Some(n) => {
                    let _ = tokio::time::timeout(Duration::from_millis(100), n.notified()).await;
                }
                None => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }
}

async fn finalize(daemon: &Arc<Daemon>, live: &Arc<LiveSession>, outcome: Outcome) {
    set_state(daemon, live, SessionState::PostExit).await;
    let config = lock(&live.runtime).config.clone();
    let ran = matches!(outcome, Outcome::Exit(_) | Outcome::Unsupervised { .. });
    if ran
        && live.kind.is_game()
        && let Some(cfg) = &config
    {
        if let Some(hook) = &cfg.post_exit_cmd.value {
            let dir = live.game.install_dir.clone().unwrap_or_else(|| "/".into());
            if let Err(err) = run_hook(hook, &dir).await {
                note(daemon, live, format!("post-exit command failed: {err}"));
            }
        }
        take_snapshot(daemon, live, cfg, SnapshotTrigger::PostExit).await;
        sync_cloud(daemon, live, SnapshotTrigger::PostExit).await;
    }
    leases::release(live.id).await;
    let drain_ms = config
        .as_ref()
        .map_or(5000, ResolvedConfig::graceful_drain_ms);
    if let [remaining] = crate::runners::release_and_drain(daemon, live.id, drain_ms).await[..]
        && let Some(other) = daemon.live_session(remaining)
    {
        other.send(&DaemonToShim::SharedPrefix(false)).await;
    }
    leases::rollback_session(&daemon.db, live.id).await;

    let started_ms = live.started_at_ms.load(Ordering::Relaxed);
    let completion = match &outcome {
        Outcome::Exit(exit) => sessions::Completion {
            state: SessionState::Exited,
            ended_at: exit.ended_at_ms / 1000,
            duration_seconds: ((exit.ended_at_ms - exit.started_at_ms).max(0) + 500) / 1000,
            exit_code: exit.exit_code,
            failure_reason: exit.signal.map(|s| format!("terminated by signal {s}")),
        },
        Outcome::Unsupervised { ended_at, reason } => sessions::Completion {
            state: SessionState::Exited,
            ended_at: *ended_at,
            duration_seconds: (ended_at * 1000 - started_ms).max(0) / 1000,
            exit_code: None,
            failure_reason: Some(reason.clone()),
        },
        Outcome::Failed(reason) => sessions::Completion {
            state: SessionState::Failed,
            ended_at: unix_now(),
            duration_seconds: 0,
            exit_code: None,
            failure_reason: Some(reason.clone()),
        },
    };
    let mut info = live.info();
    info.state = completion.state;
    info.ended_at = Some(completion.ended_at);
    info.duration_seconds = completion.duration_seconds;
    info.exit_code = completion.exit_code;
    info.failure_reason = completion.failure_reason.clone();
    let (id, game_id, is_game) = (live.id, live.game.id, live.kind.is_game());
    if let Err(err) = daemon
        .db
        .write(move |tx| {
            sessions::finish(tx, id, &completion)?;
            if completion.state == SessionState::Exited && is_game {
                games::add_playtime(
                    tx,
                    game_id,
                    completion.duration_seconds,
                    completion.ended_at,
                )?;
            }
            Ok(())
        })
        .await
    {
        tracing::error!(%err, session = %live.id, "cannot record session completion");
    }
    match &outcome {
        Outcome::Failed(reason) => note(daemon, live, format!("session failed: {reason}")),
        _ => note(
            daemon,
            live,
            format!("session finished after {} s", info.duration_seconds),
        ),
    }
    let _ = std::fs::remove_file(daemon.paths.session_result(live.id));
    let _ = std::fs::remove_dir_all(daemon.paths.session_temp(live.id));
    lock(&daemon.sessions).remove(&live.id);
    daemon.emit(Event::Session(info));
    daemon.emit(Event::LibraryChanged {
        game: Some(live.game.id),
    });
}

pub async fn stop(daemon: &Daemon, game: &Game) -> Result<(), SableError> {
    let live = daemon
        .live_for_game(game.id)
        .ok_or_else(|| SableError::NotRunning {
            what: game.title.clone(),
        })?;
    stop_live(daemon, &live).await
}

pub async fn stop_session(daemon: &Daemon, id: SessionId) -> Result<(), SableError> {
    let live = daemon
        .live_session(id)
        .ok_or_else(|| SableError::NotRunning {
            what: format!("session {id}"),
        })?;
    stop_live(daemon, &live).await
}

async fn stop_live(daemon: &Daemon, live: &LiveSession) -> Result<(), SableError> {
    live.stop_requested.store(true, Ordering::SeqCst);
    if live.send(&DaemonToShim::Stop { grace_ms: 5000 }).await {
        return Ok(());
    }
    // Until Start is sent, `start` sees the request and cancels the launch itself.
    if live.info().state == SessionState::Preparing {
        return Ok(());
    }
    let shim = lock(&live.runtime).shim.clone();
    if let Some(shim) = shim {
        daemon.backend.kill(&shim).await;
        return Ok(());
    }
    Err(SableError::NotRunning {
        what: live.game.title.clone(),
    })
}

pub async fn reconcile(daemon: &Arc<Daemon>) -> Result<(), SableError> {
    for session in daemon.db.read(sessions::list_unfinished).await? {
        let gid = session.game_id;
        let Some(game) = daemon.db.read(move |c| games::get(c, gid)).await? else {
            continue;
        };
        let sid = session.id;
        let leases = daemon
            .db
            .read(move |c| sable_db::repo::leases::list_for_session(c, sid))
            .await?;
        let prefix = leases
            .iter()
            .filter(|l| l.kind == sable_core::records::LeaseKind::PrefixLock)
            .find_map(|l| l.payload["prefix"].as_str().map(Utf8PathBuf::from));
        let live = LiveSession::new(&session, game, prefix, None);
        lock(&daemon.sessions).insert(session.id, live.clone());
        if let Some(tid) = session.target_id {
            let target = daemon.db.read(move |c| targets::get(c, tid)).await?;
            if let Ok(cfg) = daemon.resolve_config(&live.game, target.as_ref()).await {
                lock(&live.runtime).config = Some(cfg);
            }
        }
        let shim = session.shim_pid.map(|pid| SpawnedShim {
            pid,
            cgroup_unit: session.cgroup_unit.clone(),
            cgroup_dir: session
                .cgroup_unit
                .as_deref()
                .and_then(|u| daemon.backend.cgroup_dir(u)),
        });
        let reattach = match &shim {
            Some(s) if session.boot_id == daemon.boot_id && shim_alive(s.pid, session.id) => {
                UnixStream::connect(daemon.paths.session_control(session.id))
                    .await
                    .ok()
                    .map(|st| (st, s.clone()))
            }
            _ => None,
        };
        if let Some((stream, shim)) = reattach {
            tracing::info!(session = %session.id, "re-attached to running session");
            for lease in &leases {
                if lease.kind == sable_core::records::LeaseKind::PrefixLock {
                    crate::runners::reclaim(daemon, sid, lease);
                }
            }
            lock(&live.runtime).shim = Some(shim.clone());
            let (reader, writer) = stream.into_split();
            *live.control.lock().await = Some(writer);
            note(daemon, &live, "sabled restarted, re-attached to session");
            let d = daemon.clone();
            tokio::spawn(async move {
                let outcome = supervise(&d, &live, reader, &shim).await;
                finalize(&d, &live, outcome).await;
            });
            continue;
        }
        let outcome = match read_result(&daemon.paths.session_result(session.id)) {
            Some(exit) => Outcome::Exit(exit),
            None if session.shim_pid.is_none() => {
                Outcome::Failed("sabled stopped before the session started".into())
            }
            None => Outcome::Unsupervised {
                ended_at: log_mtime(&session.log_path).unwrap_or(session.started_at),
                reason: "sabled was not running when the session ended".into(),
            },
        };
        finalize(daemon, &live, outcome).await;
    }

    let orphans = daemon
        .db
        .read(|c| {
            let mut out = Vec::new();
            for lease in sable_db::repo::leases::list_all(c)? {
                if sessions::get(c, lease.session_id)?.is_none_or(|s| s.state.is_terminal()) {
                    out.push(lease);
                }
            }
            Ok(out)
        })
        .await?;
    for lease in orphans {
        leases::rollback(&daemon.db, &lease).await;
    }
    Ok(())
}

fn log_mtime(path: &Utf8Path) -> Option<i64> {
    let secs = std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    i64::try_from(secs).ok()
}
