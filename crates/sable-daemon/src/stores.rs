//! Store accounts, library sync, store installs and GOG cloud saves.

use std::collections::BTreeMap;
use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::records::{GameSource, SnapshotTrigger};
use sable_core::time::unix_now;
use sable_core::{
    Game, GameId, InstallState, LaunchTarget, RunnerKind, SableError, SessionId, SourceId,
};
use sable_db::repo::{games, snapshots as snapshot_repo, sources, targets};
use sable_ipc::Event;
use sable_providers::cli_stores::{self, Legendary, Nile};
use sable_providers::gog::Endpoints;
use sable_providers::gog::api::GogApi;
use sable_providers::gog::auth::GogAuth;
use sable_providers::gog::cloud::{self, CloudClient, SaveLocation, SyncState};
use sable_providers::gog::depot::{Downloader, PauseHandle};
use sable_providers::itch::Itch;
use sable_providers::secrets::{BoxFuture, Keyring, MemoryStore, SecretStore};
use sable_providers::store::{StoreGame, StoreInstall, StoreProvider};
use tokio::sync::OnceCell;

use crate::library::{self, NewGame};
use crate::paths::{env_opt, env_or};
use crate::state::{Daemon, ProgressEmitter, ensure_parent, missing_runtime, task_id, unsupported};

async fn secrets() -> Result<&'static dyn SecretStore, SableError> {
    static STORE: OnceCell<Box<dyn SecretStore>> = OnceCell::const_new();
    let store = STORE
        .get_or_try_init(|| async {
            if env_opt("SABLE_SECRET_STORE").as_deref() == Some("memory") {
                return Ok::<Box<dyn SecretStore>, SableError>(Box::new(MemoryStore::default()));
            }
            Ok(Box::new(Keyring::open().await?))
        })
        .await?;
    Ok(store.as_ref())
}

struct Ctx {
    client: reqwest::Client,
    endpoints: Endpoints,
    secrets: &'static dyn SecretStore,
    tools: Utf8PathBuf,
    home: Utf8PathBuf,
}

impl Ctx {
    async fn new(daemon: &Daemon) -> Result<Self, SableError> {
        Ok(Self {
            client: sable_wine::download::http_client()?,
            endpoints: env_opt("SABLE_GOG_API")
                .map_or_else(Endpoints::default, |b| Endpoints::all(&b)),
            secrets: secrets().await?,
            tools: daemon.paths.data.join("tools"),
            home: daemon.paths.home.clone(),
        })
    }

    fn gog_auth(&self) -> GogAuth<'_> {
        GogAuth {
            endpoints: &self.endpoints,
            client: &self.client,
            secrets: self.secrets,
        }
    }

    async fn gog_api(&self) -> Result<GogApi<'_>, SableError> {
        let token = self.gog_auth().credentials().await?.access_token;
        Ok(GogApi {
            endpoints: &self.endpoints,
            client: &self.client,
            token,
        })
    }

    fn provider(&self, store: &str) -> Result<Box<dyn StoreProvider + '_>, SableError> {
        let tool =
            |n: &str| cli_stores::find_tool(n, &self.tools).ok_or_else(|| missing_runtime(n));
        Ok(match store {
            "gog" => Box::new(Gog(self)),
            "itch" => Box::new(Itch {
                api: env_or("SABLE_ITCH_API", "https://api.itch.io"),
                client: &self.client,
                secrets: self.secrets,
            }),
            "epic" => Box::new(Legendary {
                program: tool("legendary")?,
            }),
            "amazon" => Box::new(Nile {
                program: tool("nile")?,
                config_dir: self.home.join(".config/nile"),
            }),
            other => return Err(SableError::not_found("store", other)),
        })
    }
}

struct Gog<'a>(&'a Ctx);

impl StoreProvider for Gog<'_> {
    fn id(&self) -> &'static str {
        "gog"
    }
    fn auth_url(&self) -> Option<String> {
        Some(sable_providers::gog::auth::login_url(&self.0.endpoints))
    }

    fn exchange_code<'a>(&'a self, code: &'a str) -> BoxFuture<'a, Result<(), SableError>> {
        Box::pin(async move {
            let code = sable_providers::gog::auth::code_from_redirect(code);
            self.0.gog_auth().exchange_code(&code).await.map(drop)
        })
    }

    fn sync_library(&self) -> BoxFuture<'_, Result<Vec<StoreGame>, SableError>> {
        Box::pin(async move {
            Ok(self
                .0
                .gog_api()
                .await?
                .library()
                .await?
                .into_iter()
                .map(|g| StoreGame {
                    provider: "gog",
                    external_id: g.id,
                    title: g.title,
                    cover_url: g.cover_url,
                    windows: g.windows,
                    linux: g.linux,
                })
                .collect())
        })
    }

    fn plan_install<'a>(
        &'a self,
        external_id: &'a str,
        _target: &'a Utf8Path,
    ) -> BoxFuture<'a, Result<StoreInstall, SableError>> {
        Box::pin(async move {
            Ok(StoreInstall::GogBuild {
                product: external_id.to_string(),
                build_id: String::new(),
            })
        })
    }
}

pub async fn login_url(daemon: &Daemon, store: &str) -> Result<Option<String>, SableError> {
    Ok(Ctx::new(daemon).await?.provider(store)?.auth_url())
}

pub async fn secret(service: &str) -> Result<Option<String>, SableError> {
    secrets().await?.get(service, "api-key").await
}

pub async fn login(daemon: &Daemon, store: &str, code: &str) -> Result<(), SableError> {
    if store == crate::media::STEAMGRIDDB_SERVICE {
        return secrets().await?.set(store, "api-key", code.trim()).await;
    }
    Ctx::new(daemon)
        .await?
        .provider(store)?
        .exchange_code(code)
        .await
}

pub async fn sync(daemon: &Daemon, store: &str) -> Result<sable_ipc::ImportSummary, SableError> {
    let owned = Ctx::new(daemon)
        .await?
        .provider(store)?
        .sync_library()
        .await?;
    let mut summary = sable_ipc::ImportSummary::default();
    for game in owned {
        let (provider, external) = (game.provider.to_string(), game.external_id.clone());
        if daemon
            .db
            .read(move |c| sources::find(c, &provider, &external))
            .await?
            .is_some()
        {
            summary.unchanged += 1;
            continue;
        }
        let runner = match (game.provider, game.linux) {
            ("gog" | "itch", true) => RunnerKind::LinuxNative,
            _ => RunnerKind::ProtonUmu,
        };
        let row = Game::new(
            &game.title,
            runner.clone(),
            library::default_platform(&runner),
            unix_now(),
        );
        let title = row.title.clone();
        let mut entry = NewGame::new(row);
        entry.source = Some(GameSource {
            id: SourceId::new(),
            game_id: entry.game.id,
            provider: game.provider.to_string(),
            external_id: game.external_id,
            metadata: serde_json::json!({ "cover_url": game.cover_url, "windows": game.windows, "linux": game.linux }),
        });
        library::register_game(daemon, entry, false).await?;
        summary.added.push(title);
    }
    daemon.emit(Event::LibraryChanged { game: None });
    Ok(summary)
}

async fn install_gog(
    daemon: &Arc<Daemon>,
    emitter: &ProgressEmitter,
    game: &Game,
    product: &str,
) -> Result<(Utf8PathBuf, Option<String>), SableError> {
    let ctx = Ctx::new(daemon).await?;
    let api = ctx.gog_api().await?;
    let os = library::default_platform(&game.runner_kind);
    let build = api
        .builds(product, os)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| SableError::not_found("GOG build", product))?;
    let manifest = api.manifest(product, &build, "en-US").await?;
    let library = daemon.paths.library();
    let target = library.join(&game.slug);
    if target.exists() {
        return Err(SableError::AlreadyExists {
            kind: "install directory".into(),
            id: target.to_string(),
        });
    }
    let staging = sable_installer::staging::Staging::create(&library, sable_core::TxId::new())?;
    let label = format!("Downloading {}", game.title);
    let downloader = Downloader {
        client: &ctx.client,
        cdn_base: &manifest.cdn_base,
        concurrency: 8,
    };
    let result = downloader
        .run(
            &manifest.files,
            &staging.game_dir,
            &PauseHandle::default(),
            &|s| {
                emitter.throttled(
                    || label.clone(),
                    s.bytes_done,
                    Some(s.bytes_total),
                    Some(s.bytes_per_second),
                );
            },
        )
        .await
        .and_then(|()| sable_installer::staging::rename_noreplace(&staging.game_dir, &target));
    let _ = staging.remove();
    result?;
    let exe = if os == "linux" {
        ["start.sh", "game/start.sh"]
            .iter()
            .map(|p| target.join(p))
            .find(|p| p.is_file())
            .map(|p| p.to_string())
    } else {
        gog_play_task(&target, product)
    };
    if let (Some(id), Some(secret)) = (&manifest.client_id, &manifest.client_secret) {
        let meta = serde_json::json!({ "client_id": id, "client_secret": secret, "build_id": build.build_id });
        let (gid, prod) = (game.id, product.to_string());
        daemon
            .db
            .write(move |tx| {
                if let Some(mut src) = sources::find(tx, "gog", &prod)? {
                    if let (Some(obj), Some(new)) = (src.metadata.as_object_mut(), meta.as_object())
                    {
                        obj.extend(new.clone());
                    }
                    src.game_id = gid;
                    sources::upsert(tx, &src)?;
                }
                Ok(())
            })
            .await?;
    }
    Ok((target, exe))
}

fn gog_play_task(install: &Utf8Path, product: &str) -> Option<String> {
    let bytes = std::fs::read(install.join(format!("goggame-{product}.info"))).ok()?;
    let info: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let tasks = info["playTasks"].as_array()?;
    let task = tasks
        .iter()
        .find(|t| t["isPrimary"].as_bool() == Some(true))
        .or_else(|| tasks.first())?;
    Some(task["path"].as_str()?.replace('\\', "/"))
}

async fn run_store_install(
    daemon: Arc<Daemon>,
    id: String,
    game: Game,
    target: Utf8PathBuf,
    plan: StoreInstall,
) {
    let label = format!("Installing {}", game.title);
    let emitter = ProgressEmitter::new(daemon.clone(), id.clone());
    emitter.emit(&label, 0, None, Some(0));
    let result: Result<(), SableError> = async {
        let (dir, exe) = match plan {
            StoreInstall::GogBuild { product, .. } => {
                install_gog(&daemon, &emitter, &game, &product).await?
            }
            StoreInstall::External { program, args } => {
                let status = tokio::process::Command::new(&program)
                    .args(&args)
                    .stdin(std::process::Stdio::null())
                    .status()
                    .await?;
                if !status.success() {
                    return Err(unsupported(format!("{program} exited with {status}")));
                }
                (target, None)
            }
            StoreInstall::Plan(_) => {
                return Err(SableError::internal("store plans are started above"));
            }
        };
        let target_row = exe.map(|exe| LaunchTarget::new(game.id, "Primary", exe));
        let (now, gid) = (unix_now(), game.id);
        daemon
            .db
            .write(move |tx| {
                let mut row =
                    games::get(tx, gid)?.ok_or_else(|| SableError::not_found("game", gid))?;
                row.install_state = InstallState::Installed;
                row.install_dir = Some(dir);
                row.install_dir_managed = true;
                row.installed_at = Some(now);
                row.updated_at = now;
                if let Some(t) = &target_row {
                    targets::insert(tx, t)?;
                    row.default_target_id = Some(t.id);
                }
                games::update(tx, &row)?;
                Ok(())
            })
            .await?;
        Ok(())
    }
    .await;
    let error = result.as_ref().err().map(ToString::to_string);
    if result.is_ok() {
        daemon.emit(Event::LibraryChanged {
            game: Some(game.id),
        });
    }
    emitter.finish(&label, error.clone());
    daemon.emit(Event::InstallDone {
        task_id: id,
        game: result.is_ok().then_some(game.slug),
        error,
    });
}

pub async fn install(daemon: Arc<Daemon>, game_ref: &str) -> Result<String, SableError> {
    let game = daemon.find_game(game_ref).await?;
    let source = daemon
        .game_sources(game.id)
        .await?
        .into_iter()
        .find(|s| matches!(s.provider.as_str(), "gog" | "itch" | "epic" | "amazon"))
        .ok_or_else(|| {
            SableError::invalid(format!("{} is not from a supported store", game.title))
        })?;
    let target = daemon.paths.library().join(&game.slug);
    // The install directory is recorded as Sable-managed and deleted on uninstall,
    // so a folder that is already there is never adopted.
    if target.exists() {
        return Err(SableError::AlreadyExists {
            kind: "install directory".into(),
            id: target.to_string(),
        });
    }
    let plan = Ctx::new(&daemon)
        .await?
        .provider(&source.provider)?
        .plan_install(&source.external_id, &target)
        .await?;
    if let StoreInstall::Plan(plan) = plan {
        let request = sable_ipc::InstallRequest {
            source: sable_ipc::InstallSource::Lutris(String::new()),
            version: None,
            target_dir: Some(target),
            inputs: BTreeMap::new(),
            files: BTreeMap::new(),
        };
        return crate::install::start_with_plan(
            daemon,
            *plan,
            source.provider,
            source.external_id,
            request,
        )
        .await;
    }
    let id = task_id("store");
    tokio::spawn(run_store_install(daemon, id.clone(), game, target, plan));
    Ok(id)
}

/// Notifies CLI store tools (`legendary`, `nile`) that a game's files were removed.
pub async fn notify_uninstall(daemon: &Daemon, game_sources: &[GameSource]) {
    let external: Vec<&GameSource> = game_sources
        .iter()
        .filter(|s| matches!(s.provider.as_str(), "epic" | "amazon"))
        .collect();
    if external.is_empty() {
        return;
    }
    let Ok(ctx) = Ctx::new(daemon).await else {
        return;
    };
    for src in external {
        match ctx.provider(&src.provider) {
            Ok(p) => {
                if let Err(err) = p.uninstall(&src.external_id).await {
                    tracing::warn!(%err, store = %src.provider, id = %src.external_id, "store uninstall notification failed");
                }
            }
            Err(err) => {
                tracing::warn!(%err, store = %src.provider, "store tool unavailable on uninstall")
            }
        }
    }
}

fn cloud_state_path(daemon: &Daemon, game: GameId) -> Utf8PathBuf {
    daemon.paths.data.join("cloud").join(format!("{game}.json"))
}

/// Forgets what was last synced for `game`, so the next sync treats both sides as new
/// and cannot read missing local files as deletions.
pub fn forget_cloud_state(daemon: &Daemon, game: GameId) {
    let path = cloud_state_path(daemon, game);
    if let Err(err) = std::fs::remove_file(&path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%err, %path, "cannot remove cloud sync state");
    }
}

pub async fn cloud_sync(
    daemon: &Daemon,
    game: &Game,
    session: SessionId,
    prefix: Option<&Utf8Path>,
    trigger: SnapshotTrigger,
) -> Result<Vec<String>, SableError> {
    let Some(source) = daemon
        .game_sources(game.id)
        .await?
        .into_iter()
        .find(|s| s.provider == "gog")
    else {
        return Ok(Vec::new());
    };
    let (Some(client_id), Some(client_secret), Some(install_dir)) = (
        source.metadata["client_id"].as_str(),
        source.metadata["client_secret"].as_str(),
        game.install_dir.as_deref(),
    ) else {
        return Ok(Vec::new());
    };
    let ctx = Ctx::new(daemon).await?;
    let auth = ctx.gog_auth();
    let creds = auth.credentials().await?;
    let token = auth.game_token(client_id, client_secret).await?;
    let cloud_client = CloudClient {
        endpoints: &ctx.endpoints,
        client: &ctx.client,
        user_id: &creds.user_id,
        client_id,
        token: &token,
    };
    let platform = if game.runner_kind == RunnerKind::LinuxNative {
        "Linux"
    } else {
        "Windows"
    };
    let locations: Vec<SaveLocation> = cloud_client
        .locations(platform)
        .await?
        .into_iter()
        .filter_map(|(name, tpl)| {
            Some(SaveLocation {
                path: cloud::resolve_location(&tpl, install_dir, prefix)?,
                name,
            })
        })
        .collect();
    if locations.is_empty() {
        return Ok(Vec::new());
    }
    let state_path = cloud_state_path(daemon, game.id);
    let mut state: SyncState = std::fs::read(&state_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    state.forget_missing_locations(&locations);
    let plan = cloud::plan(
        &cloud::scan_local(&locations)?,
        &cloud_client.list().await?,
        &state,
    )?;
    if plan.is_empty() {
        return Ok(Vec::new());
    }
    let snapshot_dir = daemon.paths.snapshots().join(&game.slug);
    let paths: Vec<Utf8PathBuf> = locations.iter().map(|l| l.path.clone()).collect();
    let mut pending = None;
    let unresolved = cloud::apply(
        &cloud_client,
        &locations,
        &plan,
        &BTreeMap::new(),
        &mut state,
        &mut || {
            pending =
                crate::snapshots::create(&snapshot_dir, game.id, Some(session), trigger, &paths)?;
            Ok(())
        },
    )
    .await?;
    let conflict = (!unresolved.is_empty())
        .then(|| {
            crate::snapshots::create(
                &snapshot_dir,
                game.id,
                Some(session),
                SnapshotTrigger::CloudConflict,
                &paths,
            )
        })
        .transpose()?
        .flatten();
    for snapshot in [pending, conflict].into_iter().flatten() {
        daemon
            .db
            .write(move |tx| snapshot_repo::insert(tx, &snapshot))
            .await?;
    }
    ensure_parent(&state_path)?;
    std::fs::write(
        &state_path,
        serde_json::to_vec(&state).map_err(SableError::internal)?,
    )?;
    Ok(unresolved)
}
