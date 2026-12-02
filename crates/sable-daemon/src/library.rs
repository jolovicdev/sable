//! Library queries and mutations exposed over IPC.

use std::collections::HashMap;

use sable_core::records::{GameSource, MediaAsset, MediaKind};
use sable_core::time::unix_now;
use sable_core::{
    ConfigPatch, Game, GameId, InstallState, LaunchTarget, RunnerKind, SableError, SourceId,
};
use sable_db::repo::config_layers::{self, ConfigScope};
use sable_db::repo::{
    achievements, categories, games, media, metadata, sessions, snapshots, sources, targets,
};
use sable_ipc::{AddLocalGame, Event, GameDetail, GameSummary, MediaRef, SessionInfo};

use crate::state::Daemon;

pub fn default_platform(runner: &RunnerKind) -> &str {
    if runner.uses_wine() {
        "windows"
    } else if let RunnerKind::Emulator(id) = runner {
        id.as_str()
    } else {
        "linux"
    }
}

pub struct NewGame {
    pub game: Game,
    pub targets: Vec<LaunchTarget>,
    pub source: Option<GameSource>,
    pub config: Option<ConfigPatch>,
    pub categories: Vec<String>,
    pub media: Vec<MediaAsset>,
}

impl NewGame {
    pub fn new(game: Game) -> Self {
        Self {
            game,
            targets: Vec::new(),
            source: None,
            config: None,
            categories: Vec::new(),
            media: Vec::new(),
        }
    }
}

pub async fn register_game(
    daemon: &Daemon,
    mut entry: NewGame,
    reject_dup: bool,
) -> Result<Game, SableError> {
    daemon
        .db
        .write(move |tx| {
            if reject_dup
                && let Some(src) = &entry.source
                && sources::find(tx, &src.provider, &src.external_id)?.is_some()
            {
                return Err(SableError::AlreadyExists {
                    kind: "game".into(),
                    id: src.external_id.clone(),
                }
                .into());
            }
            entry.game.slug = games::unique_slug(tx, &entry.game.slug)?;
            games::insert(tx, &entry.game)?;
            entry
                .targets
                .iter()
                .try_for_each(|t| targets::insert(tx, t))?;
            if let Some(src) = &entry.source {
                sources::upsert(tx, src)?;
            }
            if let Some(patch) = &entry.config {
                config_layers::put(
                    tx,
                    &ConfigScope::Game(entry.game.id),
                    patch,
                    entry.game.updated_at,
                )?;
            }
            for name in &entry.categories {
                let cat = categories::ensure(tx, name)?;
                categories::assign(tx, entry.game.id, cat.id)?;
            }
            entry.media.iter().try_for_each(|a| media::upsert(tx, a))?;
            Ok(entry.game)
        })
        .await
        .map_err(Into::into)
}

pub async fn summaries(daemon: &Daemon) -> Result<Vec<GameSummary>, SableError> {
    let (
        all,
        mut game_cats,
        mut providers,
        mut covers,
        mut tiers,
        mut ach_counts,
        mut sandbox_specs,
    ) = daemon
        .db
        .read(|c| {
            let all = games::list(c)?;
            let cats: HashMap<_, _> = categories::list(c)?
                .into_iter()
                .map(|cat| (cat.id, cat.name))
                .collect();
            let mut game_cats: HashMap<GameId, Vec<String>> = HashMap::new();
            for (game, cat) in categories::memberships(c)? {
                if let Some(name) = cats.get(&cat) {
                    game_cats.entry(game).or_default().push(name.clone());
                }
            }
            let mut providers: HashMap<GameId, Vec<String>> = HashMap::new();
            for s in sources::list_all(c)? {
                providers.entry(s.game_id).or_default().push(s.provider);
            }
            let covers: HashMap<GameId, MediaRef> = media::list_by_kind(c, MediaKind::Cover)?
                .iter()
                .map(|m| (m.game_id, MediaRef::from(m)))
                .collect();
            let tiers = metadata::list_all_tiers(c)?;
            let ach_counts = achievements::counts_by_game(c)?;
            let global_cfg = config_layers::get(c, &ConfigScope::Global)?;
            let mut runner_cfgs: HashMap<String, Option<ConfigPatch>> = HashMap::new();
            let mut sandbox_specs: HashMap<
                GameId,
                (
                    Option<sable_core::config::SandboxSpec>,
                    sable_core::config::ConfigSource,
                ),
            > = HashMap::with_capacity(all.len());
            for g in &all {
                let key = g.runner_kind.config_key();
                if !runner_cfgs.contains_key(&key) {
                    let layer = config_layers::get(c, &ConfigScope::Runner(key.clone()))?;
                    runner_cfgs.insert(key.clone(), layer);
                }
                let game_cfg = config_layers::get(c, &ConfigScope::Game(g.id))?;
                let runner_cfg = runner_cfgs.get(&key).and_then(|o| o.as_ref());
                let resolved = sable_core::resolve_config(
                    &ConfigPatch::builtin_defaults(),
                    global_cfg.as_ref(),
                    runner_cfg,
                    game_cfg.as_ref(),
                    None,
                );
                sandbox_specs.insert(g.id, (resolved.sandbox.value, resolved.sandbox.source));
            }
            Ok((
                all,
                game_cats,
                providers,
                covers,
                tiers,
                ach_counts,
                sandbox_specs,
            ))
        })
        .await?;
    let mut sandboxes: HashMap<GameId, bool> = HashMap::with_capacity(all.len());
    for g in &all {
        let program = sable_runners::launch::effective_sandbox_program(
            &g.runner_kind,
            &daemon.runners.emulators,
            &daemon.paths.home,
        );
        let sandbox_enabled = sandbox_specs.remove(&g.id).is_some_and(|(sb_opt, src)| {
            sb_opt.as_ref().is_some_and(|sb| {
                sable_runners::sandbox::check_compatibility(&g.runner_kind, program, sb, src)
                    .is_ok_and(|m| m == sable_runners::sandbox::SandboxMode::Bwrap)
            })
        });
        sandboxes.insert(g.id, sandbox_enabled);
    }
    let running: HashMap<GameId, _> = daemon
        .live_sessions()
        .iter()
        .filter(|s| s.kind.is_game())
        .map(|s| (s.game.id, s.info().state))
        .collect();
    Ok(all
        .into_iter()
        .map(|g| {
            let (achievements_unlocked, achievements_total) =
                ach_counts.remove(&g.id).unwrap_or((0, 0));
            GameSummary {
                categories: game_cats.remove(&g.id).unwrap_or_default(),
                providers: providers.remove(&g.id).unwrap_or_default(),
                cover: covers.remove(&g.id),
                running: running.get(&g.id).copied(),
                protondb_tier: tiers.remove(&g.id),
                achievements_unlocked,
                achievements_total,
                sandbox_enabled: sandboxes.remove(&g.id).unwrap_or(false),
                id: g.id,
                slug: g.slug,
                title: g.title,
                sort_title: g.sort_title,
                runner_kind: g.runner_kind.as_string(),
                platform: g.platform,
                install_state: g.install_state,
                playtime_seconds: g.playtime_seconds,
                last_played_at: g.last_played_at,
                release_year: g.release_year,
                favorite: g.favorite,
                hidden: g.hidden,
            }
        })
        .collect())
}

pub async fn detail(daemon: &Daemon, game: Game) -> Result<GameDetail, SableError> {
    let id = game.id;
    let (targets, history, categories, snapshots, media, sources, meta, achs) = daemon
        .db
        .read(move |c| {
            Ok((
                targets::list_for_game(c, id)?,
                sessions::list_for_game(c, id, 50)?,
                categories::list_for_game(c, id)?,
                snapshots::list_for_game(c, id)?,
                media::list_for_game(c, id)?,
                sources::list_for_game(c, id)?,
                metadata::get(c, id)?,
                achievements::list_for_game(c, id)?,
            ))
        })
        .await?;
    let live = daemon.live_for_game(id).map(|s| s.info());
    let sessions = history
        .iter()
        .map(|s| match &live {
            Some(info) if info.id == s.id => info.clone(),
            _ => SessionInfo::from_session(s, &game),
        })
        .collect();
    Ok(GameDetail {
        game,
        targets,
        sessions,
        categories,
        snapshots,
        media,
        sources,
        metadata: meta,
        achievements: achs,
    })
}

pub async fn add_local(daemon: &Daemon, spec: AddLocalGame) -> Result<GameDetail, SableError> {
    let title = spec.title.trim().to_string();
    if title.is_empty() {
        return Err(SableError::invalid("title must not be empty"));
    }
    let runner: RunnerKind = spec
        .runner
        .parse()
        .map_err(|e: sable_core::game::UnknownVariant| SableError::invalid(e.to_string()))?;
    if !spec.executable.is_absolute() && spec.install_dir.is_none() {
        return Err(SableError::invalid(
            "executable must be absolute unless an install directory is given",
        ));
    }
    let resolved = match &spec.install_dir {
        Some(dir) if spec.executable.is_relative() => dir.join(&spec.executable),
        _ => spec.executable.clone(),
    };
    if !resolved.exists() {
        return Err(SableError::ExecutableMissing {
            path: resolved.to_string(),
        });
    }
    let platform = spec
        .platform
        .unwrap_or_else(|| default_platform(&runner).to_string());
    let now = unix_now();
    let mut game = Game::new(&title, runner, &platform, now);
    game.install_state = InstallState::Installed;
    game.installed_at = Some(now);
    game.install_dir = spec
        .install_dir
        .or_else(|| resolved.parent().map(|p| p.to_path_buf()));
    let mut target = LaunchTarget::new(game.id, "Primary", spec.executable);
    target.args = spec.args;
    target.working_dir = spec.working_dir;
    game.default_target_id = Some(target.id);
    let mut entry = NewGame::new(game);
    entry.source = Some(GameSource {
        id: SourceId::new(),
        game_id: entry.game.id,
        provider: "local".into(),
        external_id: resolved.to_string(),
        metadata: serde_json::json!({}),
    });
    entry.targets = vec![target];
    let stored = register_game(daemon, entry, true).await?;
    daemon.emit(Event::LibraryChanged {
        game: Some(stored.id),
    });
    detail(daemon, stored).await
}
