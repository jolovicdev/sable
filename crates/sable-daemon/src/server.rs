//! Unix socket RPC server.

use std::sync::Arc;

use sable_core::{SableError, SessionId};
use sable_db::repo::{config_layers, games, sessions, targets};
use sable_ipc::frame::async_io;
use sable_ipc::{
    ClientMessage, ConfigScopeRef, Event, LogLine, LogStream, Request, Response, ServerMessage,
    StatusReport, Subscription,
};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc};

use crate::state::Daemon;
use crate::{
    achievements, bundle, doctor, importer, inspect, install, library, media, metadata, runners,
    snapshots, stores, supervisor, uninstall,
};

pub async fn serve(daemon: Arc<Daemon>, listener: UnixListener) {
    let mut shutdown = daemon.shutdown.subscribe();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => { tokio::spawn(connection(daemon.clone(), stream)); }
                Err(err) => tracing::warn!(%err, "accept failed"),
            },
            _ = shutdown.changed() => break,
        }
    }
}

async fn connection(daemon: Arc<Daemon>, stream: UnixStream) {
    let (mut reader, mut writer) = stream.into_split();
    let (tx, mut rx) = mpsc::channel::<ServerMessage>(1024);
    let (log_tx, mut log_rx) = mpsc::channel::<ServerMessage>(256);
    let writer_task = tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                biased;
                msg = rx.recv() => msg,
                Some(msg) = log_rx.recv() => Some(msg),
            };
            let Some(msg) = msg else { break };
            if async_io::write_message(&mut writer, &msg).await.is_err() {
                break;
            }
        }
    });

    let mut forwarder: Option<tokio::task::JoinHandle<()>> = None;
    while let Ok(Some(ClientMessage { id, request })) =
        async_io::read_message::<ClientMessage, _>(&mut reader).await
    {
        if let Request::Subscribe(sub) = request {
            if let Some(old) = forwarder.take() {
                old.abort();
            }
            forwarder = Some(tokio::spawn(forward_events(
                daemon.events.subscribe(),
                sub,
                tx.clone(),
                log_tx.clone(),
            )));
            let _ = tx
                .send(ServerMessage::Reply {
                    id,
                    result: Ok(Response::Ack),
                })
                .await;
            continue;
        }
        let (daemon, tx) = (daemon.clone(), tx.clone());
        tokio::spawn(async move {
            let result = handle(&daemon, request).await;
            let _ = tx.send(ServerMessage::Reply { id, result }).await;
        });
    }
    if let Some(f) = forwarder {
        f.abort();
    }
    drop((tx, log_tx));
    let _ = writer_task.await;
}

async fn forward_events(
    mut events: broadcast::Receiver<Event>,
    sub: Subscription,
    tx: mpsc::Sender<ServerMessage>,
    log_tx: mpsc::Sender<ServerMessage>,
) {
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        };
        let is_log = match &event {
            Event::Log { session, .. } | Event::LogDropped { session, .. } => {
                if !sub.logs.matches(*session) {
                    continue;
                }
                true
            }
            _ => false,
        };
        if is_log {
            if matches!(
                log_tx.try_send(ServerMessage::Event(event)),
                Err(mpsc::error::TrySendError::Closed(_))
            ) {
                break;
            }
        } else if tx.send(ServerMessage::Event(event)).await.is_err() {
            break;
        }
    }
}

async fn resolve_scope(
    daemon: &Daemon,
    scope: &ConfigScopeRef,
) -> Result<config_layers::ConfigScope, SableError> {
    Ok(match scope {
        ConfigScopeRef::Global => config_layers::ConfigScope::Global,
        ConfigScopeRef::Runner(key) => config_layers::ConfigScope::Runner(key.clone()),
        ConfigScopeRef::Game(g) => config_layers::ConfigScope::Game(daemon.find_game(g).await?.id),
    })
}

pub fn tail_file(path: &camino::Utf8Path, tail: usize) -> Vec<LogLine> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let skip = lines.len().saturating_sub(tail);
    lines[skip..]
        .iter()
        .enumerate()
        .map(|(i, line)| LogLine {
            seq: (skip + i) as u64,
            ts_ms: 0,
            stream: if line.starts_with("[sable] ") {
                LogStream::Sable
            } else {
                LogStream::Stdout
            },
            text: (*line).to_string(),
        })
        .collect()
}

async fn logs(
    daemon: &Daemon,
    game: &str,
    session: Option<SessionId>,
    tail: u32,
) -> Result<Vec<LogLine>, SableError> {
    let tail = tail.min(10_000) as usize;
    let game = daemon.find_game(game).await?;
    let gid = game.id;
    let record = match session {
        Some(id) => daemon.db.read(move |c| sessions::get(c, id)).await?,
        None => {
            daemon
                .db
                .read(move |c| sessions::latest_for_game(c, gid))
                .await?
        }
    }
    .filter(|s| s.game_id == gid)
    .ok_or_else(|| SableError::not_found("session", game.slug))?;
    if let Some(live) = daemon.live_session(record.id) {
        return Ok(live.recent_logs(tail));
    }
    let path = record.log_path;
    tokio::task::spawn_blocking(move || tail_file(&path, tail))
        .await
        .map_err(SableError::internal)
}

async fn handle(daemon: &Arc<Daemon>, request: Request) -> Result<Response, SableError> {
    Ok(match request {
        Request::Ping => Response::Pong,
        Request::Subscribe(_) => Response::Ack,
        Request::Shutdown => {
            daemon.shutdown.send_replace(true);
            Response::Ack
        }
        Request::Status => Response::Status(StatusReport {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            uptime_seconds: daemon.started.elapsed().as_secs(),
            supervisor_backend: daemon.backend.name().to_string(),
            game_count: daemon.db.read(games::count).await?,
            sessions: daemon.live_sessions().iter().map(|s| s.info()).collect(),
        }),
        Request::ListGames => Response::Games(library::summaries(daemon).await?),
        Request::GetGame { game } => {
            let game = daemon.find_game(&game).await?;
            Response::Game(Box::new(library::detail(daemon, game).await?))
        }
        Request::AddLocalGame(spec) => {
            let detail = library::add_local(daemon, spec).await?;
            media::spawn_refresh(daemon.clone(), Some(detail.game.id));
            metadata::spawn_refresh(daemon.clone(), Some(detail.game.id.to_string()));
            Response::Game(Box::new(detail))
        }
        Request::RemoveGame {
            game,
            delete_files,
            keep_in_library,
        } => {
            let game = daemon.find_game(&game).await?;
            Response::UninstallPlan(
                uninstall::remove(daemon, &game, delete_files, keep_in_library).await?,
            )
        }
        Request::InspectUninstall { game } => {
            let game = daemon.find_game(&game).await?;
            Response::UninstallPlan(uninstall::plan(daemon, &game).await?)
        }
        Request::SetFavorite { game, favorite } => {
            let id = daemon.find_game(&game).await?.id;
            let now = sable_core::time::unix_now();
            daemon
                .db
                .write(move |tx| games::set_favorite(tx, id, favorite, now))
                .await?;
            daemon.emit(Event::LibraryChanged { game: Some(id) });
            Response::Ack
        }
        Request::Launch { game, target } => {
            Response::Session(supervisor::launch(daemon, &game, target.as_deref()).await?)
        }
        Request::Stop { game } => {
            let game = daemon.find_game(&game).await?;
            supervisor::stop(daemon, &game).await?;
            Response::Ack
        }
        Request::RunWineTool { game, tool } => {
            Response::Session(supervisor::launch_tool(daemon, &game, &tool).await?)
        }
        Request::StopSession { session } => {
            supervisor::stop_session(daemon, session).await?;
            Response::Ack
        }
        Request::KillWineServer { game, force } => {
            let game = daemon.find_game(&game).await?;
            runners::kill_wineserver(daemon, &game, force).await?;
            Response::Ack
        }
        Request::Logs {
            game,
            session,
            tail,
        } => Response::Logs(logs(daemon, &game, session, tail).await?),
        Request::GetConfig { scope } => {
            let scope = resolve_scope(daemon, &scope).await?;
            Response::Config(
                daemon
                    .db
                    .read(move |c| config_layers::get(c, &scope))
                    .await?,
            )
        }
        Request::SetConfig { scope, patch } => {
            let scope = resolve_scope(daemon, &scope).await?;
            let now = sable_core::time::unix_now();
            daemon
                .db
                .write(move |tx| config_layers::put(tx, &scope, &patch, now))
                .await?;
            daemon.emit(Event::LibraryChanged { game: None });
            Response::Ack
        }
        Request::PatchConfig {
            scope,
            set,
            clear,
            sandbox,
            mangohud_enabled,
        } => {
            let scope = resolve_scope(daemon, &scope).await?;
            let now = sable_core::time::unix_now();
            let updated = daemon
                .db
                .write(move |tx| {
                    let mut current = config_layers::get(tx, &scope)?.unwrap_or_default();
                    for field in &clear {
                        current.clear(field);
                    }
                    current.merge_from(&set);
                    if let Some(sb_patch) = &sandbox {
                        current
                            .sandbox
                            .get_or_insert_with(Default::default)
                            .apply_patch(sb_patch);
                    }
                    if let Some(enabled) = mangohud_enabled {
                        current
                            .mangohud
                            .get_or_insert_with(Default::default)
                            .enabled = enabled;
                    }
                    config_layers::put(tx, &scope, &current, now)?;
                    Ok((!current.is_empty()).then_some(current))
                })
                .await?;
            daemon.emit(Event::LibraryChanged { game: None });
            Response::Config(updated)
        }
        Request::ResolveConfig { game, target } => {
            let game = daemon.find_game(&game).await?;
            let gid = game.id;
            let all = daemon
                .db
                .read(move |c| targets::list_for_game(c, gid))
                .await?;
            let picked = if target.is_some() || !all.is_empty() {
                Some(supervisor::pick_target(&all, &game, target.as_deref())?)
            } else {
                None
            };
            Response::ResolvedConfig(Box::new(
                daemon.resolve_config(&game, picked.as_ref()).await?,
            ))
        }
        Request::Doctor => Response::Doctor(doctor::run(daemon).await),
        Request::ListRuntimes => Response::Runtimes(runners::runtime_summaries(daemon)),
        Request::InstallRuntime(what) => {
            Response::Task(runners::install_runtime(daemon.clone(), what))
        }
        Request::ListGpus => Response::Gpus(runners::gpu_summaries(daemon)),
        Request::ListEmulators => Response::Emulators(runners::emulator_summaries(daemon)),
        Request::Import(sources) => {
            let summary = importer::run(daemon, sources).await?;
            media::spawn_refresh(daemon.clone(), None);
            metadata::spawn_refresh(daemon.clone(), None);
            Response::Imported(summary)
        }
        Request::InspectExecutable { path } => {
            Response::Executable(inspect::inspect(&daemon.paths.cache, &path)?)
        }
        Request::RestoreSnapshot { snapshot } => {
            snapshots::restore(daemon, snapshot).await?;
            Response::Ack
        }
        Request::DiagnosticReport { game } => Response::Text(inspect::report(daemon, &game).await?),
        Request::Export {
            game,
            dest,
            include_files,
        } => Response::Text(
            bundle::export(daemon, &game, &dest, include_files)
                .await?
                .to_string(),
        ),
        Request::ImportArchive { path, install_dir } => {
            let game = bundle::import(daemon, &path, install_dir).await?;
            media::spawn_refresh(daemon.clone(), Some(game.id));
            Response::Game(Box::new(library::detail(daemon, game).await?))
        }
        Request::RefreshMedia { game } => {
            let id = match game {
                Some(g) => Some(daemon.find_game(&g).await?.id),
                None => None,
            };
            media::spawn_refresh(daemon.clone(), id);
            Response::Ack
        }
        Request::SearchArtwork {
            query,
            kind,
            steam_appid,
        } => Response::ArtworkCandidates(
            media::search_artwork(daemon, query, kind, steam_appid).await?,
        ),
        Request::SetMedia { game, kind, input } => {
            media::set_media(daemon, &game, kind, input).await?;
            Response::Ack
        }
        Request::RefreshMetadata { game } => {
            metadata::refresh(daemon, game.as_deref()).await?;
            Response::Ack
        }
        Request::SyncAchievements { game } => {
            achievements::sync(daemon, game.as_deref()).await?;
            Response::Ack
        }
        Request::ListServices => Response::Services(stores::list_services(daemon).await?),
        Request::ServiceLogout { service } => {
            stores::logout(daemon, &service).await?;
            Response::Ack
        }
        Request::Install(req) => Response::Task(install::start(daemon.clone(), req).await?),
        Request::AnswerPrompt {
            task_id,
            prompt_id,
            answer,
        } => {
            install::answer(&task_id, &prompt_id, answer)?;
            Response::Ack
        }
        Request::CancelTask { task_id } => {
            install::cancel(&task_id)?;
            Response::Ack
        }
        Request::StoreLoginUrl { store } => {
            Response::LoginUrl(stores::login_url(daemon, &store).await?)
        }
        Request::StoreLogin { store, code } => {
            stores::login(daemon, &store, &code).await?;
            Response::Ack
        }
        Request::StoreSync { store } => {
            let summary = stores::sync(daemon, &store).await?;
            media::spawn_refresh(daemon.clone(), None);
            metadata::spawn_refresh(daemon.clone(), None);
            Response::Imported(summary)
        }
        Request::StoreInstall { game } => {
            Response::Task(stores::install(daemon.clone(), &game).await?)
        }
    })
}
