use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::records::GameSource;
use sable_core::{
    ConfigPatch, Game, GameId, LaunchTarget, ResolvedConfig, RunnerKind, SableError, SessionId,
    TxId, resolve_config,
};
use sable_db::Db;
use sable_db::repo::config_layers::{self, ConfigScope};
use sable_db::repo::{games, sources};
use sable_ipc::{Event, Progress};
use tokio::sync::broadcast;

use crate::paths::Paths;
use crate::runners::RunnerHost;
use crate::supervisor::LiveSession;
use crate::supervisor::backend::Backend;

pub struct Daemon {
    pub db: Db,
    pub paths: Paths,
    pub backend: Backend,
    pub runners: RunnerHost,
    pub shim_bin: Utf8PathBuf,
    pub boot_id: String,
    pub events: broadcast::Sender<Event>,
    pub sessions: Mutex<HashMap<SessionId, Arc<LiveSession>>>,
    pub started: Instant,
    pub shutdown: tokio::sync::watch::Sender<bool>,
}

impl Daemon {
    pub fn new(
        db: Db,
        paths: Paths,
        backend: Backend,
        runners: RunnerHost,
        shim_bin: Utf8PathBuf,
    ) -> Arc<Self> {
        let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        Arc::new(Self {
            db,
            paths,
            backend,
            runners,
            shim_bin,
            boot_id,
            events: broadcast::channel(4096).0,
            sessions: Mutex::default(),
            started: Instant::now(),
            shutdown: tokio::sync::watch::Sender::new(false),
        })
    }

    pub fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }
    pub fn live_sessions(&self) -> Vec<Arc<LiveSession>> {
        lock(&self.sessions).values().cloned().collect()
    }
    pub fn live_session(&self, id: SessionId) -> Option<Arc<LiveSession>> {
        lock(&self.sessions).get(&id).cloned()
    }
    pub fn live_for_game(&self, game: GameId) -> Option<Arc<LiveSession>> {
        self.live_sessions()
            .into_iter()
            .find(|s| s.game.id == game && s.kind.is_game())
    }

    pub async fn game_sources(&self, id: GameId) -> Result<Vec<GameSource>, SableError> {
        Ok(self.db.read(move |c| sources::list_for_game(c, id)).await?)
    }

    pub async fn find_game(&self, reference: &str) -> Result<Game, SableError> {
        let label = reference.to_string();
        let query = label.clone();
        self.db
            .read(move |c| match games::get_by_slug(c, &query)? {
                Some(g) => Ok(Some(g)),
                None => query
                    .parse::<GameId>()
                    .ok()
                    .map_or(Ok(None), |id| games::get(c, id)),
            })
            .await?
            .ok_or_else(|| SableError::not_found("game", label))
    }

    /// Resolves applicable config layers: global, runner, optional game, and optional target.
    pub async fn resolve_layers(
        &self,
        runner: &RunnerKind,
        game_id: Option<GameId>,
        target: Option<&LaunchTarget>,
    ) -> Result<ResolvedConfig, SableError> {
        let runner_key = runner.config_key();
        let (global, runner_layer, game_layer) = self
            .db
            .read(move |c| {
                let g = config_layers::get(c, &ConfigScope::Global)?;
                let r = config_layers::get(c, &ConfigScope::Runner(runner_key))?;
                let gm = game_id
                    .map(|id| config_layers::get(c, &ConfigScope::Game(id)))
                    .transpose()?
                    .flatten();
                Ok((g, r, gm))
            })
            .await?;
        let target_layer = target
            .filter(|t| !t.env_patch.is_empty())
            .map(|t| ConfigPatch {
                env: t.env_patch.clone(),
                ..ConfigPatch::default()
            });
        Ok(resolve_config(
            &ConfigPatch::builtin_defaults(),
            global.as_ref(),
            runner_layer.as_ref(),
            game_layer.as_ref(),
            target_layer.as_ref(),
        ))
    }

    pub async fn resolve_config(
        &self,
        game: &Game,
        target: Option<&LaunchTarget>,
    ) -> Result<ResolvedConfig, SableError> {
        self.resolve_layers(&game.runner_kind, Some(game.id), target)
            .await
    }
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn ensure_parent(path: &Utf8Path) -> std::io::Result<()> {
    path.parent().map_or(Ok(()), std::fs::create_dir_all)
}

pub fn task_id(prefix: &str) -> String {
    task_id_for(prefix, TxId::new())
}
pub fn task_id_for(prefix: &str, tx: TxId) -> String {
    format!("{prefix}-{}", tx.to_string().to_lowercase())
}

pub fn conflict(msg: impl Into<String>) -> SableError {
    SableError::Conflict {
        message: msg.into(),
    }
}
pub fn unsupported(msg: impl Into<String>) -> SableError {
    SableError::Unsupported {
        message: msg.into(),
    }
}
pub fn missing_runtime(rt: impl Into<String>) -> SableError {
    SableError::RuntimeMissing { runtime: rt.into() }
}

/// Emits throttled progress events for a long-running background task.
pub struct ProgressEmitter {
    daemon: Arc<Daemon>,
    task_id: String,
    started: Instant,
    last: Mutex<Instant>,
}

impl ProgressEmitter {
    pub fn new(daemon: Arc<Daemon>, task_id: String) -> Self {
        Self {
            daemon,
            task_id,
            started: Instant::now(),
            last: Mutex::new(Instant::now()),
        }
    }

    fn send(
        &self,
        label: String,
        done: u64,
        total: Option<u64>,
        bps: u64,
        finished: bool,
        error: Option<String>,
    ) {
        self.daemon.emit(Event::Progress(Progress {
            task_id: self.task_id.clone(),
            label,
            bytes_done: done,
            bytes_total: total,
            bytes_per_second: bps,
            finished,
            error,
        }));
    }

    pub fn emit(&self, label: impl Into<String>, done: u64, total: Option<u64>, bps: Option<u64>) {
        let secs = self.started.elapsed().as_secs_f64().max(0.001);
        self.send(
            label.into(),
            done,
            total,
            bps.unwrap_or((done as f64 / secs) as u64),
            false,
            None,
        );
    }

    pub fn throttled(
        &self,
        label: impl FnOnce() -> String,
        done: u64,
        total: Option<u64>,
        bps: Option<u64>,
    ) {
        let mut last = lock(&self.last);
        if last.elapsed() >= Duration::from_millis(200) {
            *last = Instant::now();
            drop(last);
            self.emit(label(), done, total, bps);
        }
    }

    pub fn finish(&self, label: impl Into<String>, error: Option<String>) {
        self.send(label.into(), 0, None, 0, true, error);
    }
}
