//! Runner integration: runtime catalog, prefix ownership and launch preparation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::records::LeaseKind;
use sable_core::{Game, LaunchTarget, ResolvedConfig, RunnerKind, SableError, SessionId};
use sable_ipc::{
    DoctorCheck, EmulatorOption, EmulatorSummary, GpuSummary, RuntimeInstall, RuntimeSummary,
};
use sable_runners::gpu::{self, GpuInfo};
use sable_runners::manifest::{EmulatorRegistry, Installation, OptionKind};
use sable_runners::wrappers::Tools;
use sable_runners::{PreparedLaunch, RunnerContext};
use sable_wine::prefix_lock::{PrefixClaim, PrefixInode, PrefixLocks, PrefixVerb};
use sable_wine::runtime::{self, RuntimeInfo};
use sable_wine::umu::UmuDatabase;
use serde_json::json;

use crate::paths::{Paths, env_or};
use crate::state::{
    Daemon, ProgressEmitter, conflict, lock, missing_runtime, task_id, unsupported,
};

struct ClaimRecord {
    claim: PrefixClaim,
    wineserver: Utf8PathBuf,
}

pub struct RunnerHost {
    pub emulators: EmulatorRegistry,
    pub tools: Tools,
    gpus: OnceLock<Result<Vec<GpuInfo>, String>>,
    pub umu_db: RwLock<UmuDatabase>,
    pub locks: PrefixLocks,
    claims: Mutex<HashMap<SessionId, ClaimRecord>>,
    /// Prefixes where an earlier session exited while shared, leaving its wineserver behind.
    orphaned: Mutex<HashSet<PrefixInode>>,
    umu_install: tokio::sync::Mutex<()>,
}

impl RunnerHost {
    pub fn new(paths: &Paths) -> Result<Self, SableError> {
        let mut emulators = EmulatorRegistry::builtin()?;
        for (path, err) in emulators.load_dir(&paths.config.join("runners")) {
            tracing::warn!(%path, %err, "ignoring invalid runner manifest");
        }
        let umu_db = UmuDatabase::load(&paths.cache.join("umu-database.csv")).unwrap_or_default();
        Ok(Self {
            emulators,
            tools: Tools::detect(),
            gpus: OnceLock::new(),
            umu_db: RwLock::new(umu_db),
            locks: PrefixLocks::default(),
            claims: Mutex::default(),
            orphaned: Mutex::default(),
            umu_install: tokio::sync::Mutex::default(),
        })
    }

    pub fn gpus(&self) -> &Result<Vec<GpuInfo>, String> {
        self.gpus.get_or_init(probe_gpus)
    }

    pub fn runtimes(&self, paths: &Paths) -> Vec<RuntimeInfo> {
        runtime::discover(&paths.runtimes(), &paths.home)
    }

    pub fn umu_run(&self, paths: &Paths) -> Option<Utf8PathBuf> {
        runtime::find_umu(&paths.runtimes())
    }
}

fn probe_gpus() -> Result<Vec<GpuInfo>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let output = std::process::Command::new(exe)
        .arg("--probe-gpus")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run GPU probe: {e}"))?;
    serde_json::from_slice::<Result<Vec<GpuInfo>, String>>(&output.stdout)
        .map_err(|e| format!("GPU probe failed ({}): {e}", output.status))?
}

pub fn print_gpu_probe() -> std::process::ExitCode {
    match serde_json::to_string(&gpu::enumerate()) {
        Ok(json) => {
            println!("{json}");
            std::process::ExitCode::SUCCESS
        }
        Err(_) => std::process::ExitCode::FAILURE,
    }
}

pub fn spawn_umu_refresh(daemon: Arc<Daemon>) {
    tokio::spawn(async move {
        let path = daemon.paths.cache.join("umu-database.csv");
        let url = env_or("SABLE_UMU_DB_URL", sable_wine::umu::DATABASE_URL);
        let Ok(client) = sable_wine::download::http_client() else {
            return;
        };
        let max_age = Duration::from_secs(7 * 24 * 3600);
        match sable_wine::umu::refresh(&client, &url, &path, max_age).await {
            Ok(()) => {
                if let Ok(db) = UmuDatabase::load(&path)
                    && let Ok(mut slot) = daemon.runners.umu_db.write()
                {
                    *slot = db;
                }
            }
            Err(err) => tracing::debug!(%err, "umu database refresh failed"),
        }
    });
}

struct CtxData {
    host_env: BTreeMap<String, String>,
    runtimes: Vec<RuntimeInfo>,
    umu_run: Option<Utf8PathBuf>,
    umu_db: UmuDatabase,
    gpus: Vec<GpuInfo>,
    prefix_root: Utf8PathBuf,
    session_dir: Utf8PathBuf,
    source: Option<(String, String)>,
    reaper: Option<Utf8PathBuf>,
}

impl CtxData {
    fn build(
        daemon: &Daemon,
        session_dir: Utf8PathBuf,
        with_gpus: bool,
        with_umu: bool,
        source: Option<(String, String)>,
    ) -> Self {
        let host = &daemon.runners;
        let reaper = if daemon.shim_bin.is_absolute() && daemon.shim_bin.is_file() {
            Some(daemon.shim_bin.clone())
        } else {
            sable_wine::which(daemon.shim_bin.as_str()).filter(|p| p.is_file())
        };
        Self {
            host_env: std::env::vars().collect(),
            runtimes: host.runtimes(&daemon.paths),
            umu_run: with_umu.then(|| host.umu_run(&daemon.paths)).flatten(),
            umu_db: with_umu
                .then(|| host.umu_db.read().map(|db| db.clone()).ok())
                .flatten()
                .unwrap_or_default(),
            gpus: with_gpus
                .then(|| host.gpus().clone().ok())
                .flatten()
                .unwrap_or_default(),
            prefix_root: daemon.paths.prefixes(),
            session_dir,
            source,
            reaper,
        }
    }

    fn as_ctx<'a>(&'a self, daemon: &'a Daemon) -> RunnerContext<'a> {
        RunnerContext {
            home: &daemon.paths.home,
            host_env: &self.host_env,
            runtimes: &self.runtimes,
            umu_run: self.umu_run.as_deref(),
            umu_db: &self.umu_db,
            emulators: &daemon.runners.emulators,
            gpus: &self.gpus,
            tools: &daemon.runners.tools,
            prefix_root: &self.prefix_root,
            session_dir: &self.session_dir,
            data_dir: &daemon.paths.data,
            source: self.source.as_ref().map(|(p, e)| (p.as_str(), e.as_str())),
            reaper: self.reaper.as_deref(),
        }
    }
}

pub enum Launchable<'a> {
    Target(&'a LaunchTarget),
    Tool(&'a sable_core::WineTool),
}

pub async fn ensure_umu(
    daemon: &Daemon,
    progress: sable_wine::download::ProgressFn<'_>,
) -> Result<Utf8PathBuf, SableError> {
    if let Some(path) = daemon.runners.umu_run(&daemon.paths) {
        return Ok(path);
    }
    let _guard = daemon.runners.umu_install.lock().await;
    if let Some(path) = daemon.runners.umu_run(&daemon.paths) {
        return Ok(path);
    }
    let client = sable_wine::download::http_client()?;
    let api = env_or("SABLE_GITHUB_API", "https://api.github.com");
    let (runtimes, downloads) = (daemon.paths.runtimes(), daemon.paths.downloads());
    let path =
        sable_wine::download::install_umu(&client, &api, &runtimes, &downloads, progress).await?;
    tracing::info!(%path, "umu-launcher installed automatically");
    Ok(path)
}

/// Returns true if `umu_dir` already holds a provisioned Steam Linux Runtime
/// (e.g. `steamrt3` / `sniper` or any subdir containing `_v2-entry-point` / `pressure-vessel`).
pub fn has_umu_runtime(umu_dir: &Utf8Path) -> bool {
    let Ok(entries) = std::fs::read_dir(umu_dir.as_std_path()) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if !path.is_dir() {
            return false;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.starts_with("steamrt")
            || name.starts_with("sniper")
            || path.join("_v2-entry-point").exists()
            || path.join("pressure-vessel").is_dir()
    })
}

/// Provisions the Steam Linux Runtime (`steamrt3`) in `data/umu` on the host before
/// launching a sandboxed Proton process so offline Lockout runs have a read-only runtime
/// available and online sandboxed runs do not re-download hundreds of megabytes into tmpfs.
pub async fn ensure_umu_runtime(
    daemon: &Daemon,
    umu_bin: &Utf8Path,
    proton_path: &Utf8Path,
) -> Result<(), SableError> {
    let umu_dir = daemon.paths.data.join("umu");
    std::fs::create_dir_all(&umu_dir)?;
    if has_umu_runtime(&umu_dir) {
        return Ok(());
    }
    let _guard = daemon.runners.umu_install.lock().await;
    if has_umu_runtime(&umu_dir) {
        return Ok(());
    }
    tracing::info!(%umu_dir, "provisioning Steam Linux Runtime via umu-run on host before sandboxed Proton launch");
    let status = tokio::time::timeout(
        Duration::from_secs(300),
        tokio::process::Command::new(umu_bin.as_str())
            .arg("")
            .env("UMU_FOLDERS_PATH", umu_dir.as_str())
            .env("PROTONPATH", proton_path.as_str())
            .env("GAMEID", "0")
            .env("UMU_RUNTIME_UPDATE", "1")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await
    .map_err(|_| SableError::Io {
        message: format!("timed out provisioning Proton runtime in {umu_dir}"),
    })??;
    if has_umu_runtime(&umu_dir) {
        return Ok(());
    }
    Err(SableError::RuntimeMissing {
        runtime: format!(
            "Steam Linux Runtime in {umu_dir} (umu-run bootstrap exited with {status}; \
             an internet connection is required once to download the Proton runtime before running offline Lockout)"
        ),
    })
}

pub async fn prepare(
    daemon: &Daemon,
    session: SessionId,
    game: &Game,
    what: Launchable<'_>,
    config: ResolvedConfig,
) -> Result<PreparedLaunch, SableError> {
    let host = &daemon.runners;
    let direct_proton_sandbox = game.runner_kind == RunnerKind::ProtonUmu
        && config.sandbox.value.as_ref().is_some_and(|s| s.enabled)
        && !host.tools.bwrap_nested.unwrap_or(true);
    if game.runner_kind == RunnerKind::ProtonUmu
        && !direct_proton_sandbox
        && host.umu_run(&daemon.paths).is_none()
        && host
            .runtimes(&daemon.paths)
            .iter()
            .any(|r| r.kind.is_proton())
    {
        ensure_umu(daemon, &|_, _| {}).await?;
    }
    let source = daemon
        .game_sources(game.id)
        .await?
        .into_iter()
        .find(|s| s.provider != "local")
        .map(|s| (s.provider, s.external_id));
    let data = CtxData::build(
        daemon,
        daemon.paths.session_temp(session),
        config.gpu_preference.value.is_some(),
        true,
        source,
    );
    let ctx = data.as_ctx(daemon);

    let plan = sable_runners::plan_prefix(game, &config, &ctx)?;
    if game.runner_kind == RunnerKind::ProtonUmu
        && config.sandbox.value.as_ref().is_some_and(|s| s.enabled)
        && ctx.tools.bwrap_nested.unwrap_or(true)
        && let (Some(umu_bin), Some(p)) = (ctx.umu_run, &plan)
    {
        ensure_umu_runtime(daemon, umu_bin, &p.runtime.path).await?;
    }
    let claim = plan
        .as_ref()
        .map(|p| host.locks.acquire(&p.prefix, &p.runtime.id))
        .transpose()?;
    let drop_claim = |err: SableError| {
        if let Some(c) = &claim {
            host.locks.release(c);
        }
        err
    };
    if let (Some(c), Some(p)) = (&claim, &plan)
        && c.verb == PrefixVerb::WaitForExitAndRun
        && game.runner_kind == RunnerKind::Wine
    {
        let use_gamescope = config.gamescope.value.is_some() && ctx.tools.gamescope.is_some();
        let force_wayland = !use_gamescope
            && config
                .sandbox
                .value
                .as_ref()
                .is_some_and(|sb| sb.enabled && sb.block_x11);
        let wayland = config.wine_wayland.value.unwrap_or(false) || force_wayland;
        sable_wine::engine::set_graphics_driver(&p.prefix, wayland).map_err(&drop_claim)?;
    }
    let prepared = match what {
        Launchable::Target(target) => {
            let verb = claim.as_ref().zip(plan.as_ref()).map(|(c, p)| {
                console_verb(
                    game,
                    &target.resolved_executable(game.install_dir.as_deref()),
                    c.verb,
                    p,
                )
            });
            sable_runners::prepare(game, target, config, &ctx, plan.as_ref(), verb)
        }
        Launchable::Tool(tool) => match (&claim, &plan) {
            (Some(c), Some(p)) => {
                let verb = match tool {
                    sable_core::WineTool::Run { path, .. } => console_verb(game, path, c.verb, p),
                    _ => c.verb,
                };
                sable_runners::prepare_tool(game, tool, config, &ctx, p, verb)
            }
            _ => Err(unsupported(format!(
                "{} does not run with Wine or Proton",
                game.title
            ))),
        },
    }
    .map_err(&drop_claim)?;
    if let (Some(claim), Some(plan)) = (claim, plan) {
        lock(&host.claims).insert(
            session,
            ClaimRecord {
                claim,
                wineserver: plan.runtime.wineserver_binary(),
            },
        );
    }
    Ok(prepared)
}

fn console_verb(
    game: &Game,
    exe: &Utf8Path,
    verb: PrefixVerb,
    plan: &sable_runners::PrefixPlan,
) -> PrefixVerb {
    if verb == PrefixVerb::WaitForExitAndRun
        && game.runner_kind == RunnerKind::ProtonUmu
        && sable_wine::pe::is_console(exe).unwrap_or(false)
        && sable_wine::prefix_lock::proton_prefix_current(&plan.prefix, &plan.runtime.path)
    {
        PrefixVerb::RunInPrefix
    } else {
        verb
    }
}

pub async fn record_claim(daemon: &Daemon, session: SessionId) -> Result<(), SableError> {
    let payload = lock(&daemon.runners.claims)
        .get(&session)
        .map(|r| json!({ "prefix": r.claim.path, "runtime": r.claim.runtime_id }));
    if let Some(payload) = payload {
        crate::leases::record(&daemon.db, session, LeaseKind::PrefixLock, payload).await?;
    }
    Ok(())
}

pub fn reclaim(daemon: &Daemon, session: SessionId, lease: &sable_core::records::Lease) {
    let (Some(prefix), Some(runtime)) = (
        lease.payload["prefix"].as_str(),
        lease.payload["runtime"].as_str(),
    ) else {
        return;
    };
    match daemon.runners.locks.acquire(Utf8Path::new(prefix), runtime) {
        Ok(claim) => {
            let wineserver = daemon
                .runners
                .runtimes(&daemon.paths)
                .into_iter()
                .find(|r| r.id == runtime)
                .map(|r| r.wineserver_binary())
                .unwrap_or_else(|| "wineserver".into());
            lock(&daemon.runners.claims).insert(session, ClaimRecord { claim, wineserver });
        }
        Err(err) => tracing::warn!(%err, "cannot re-claim prefix"),
    }
}

pub fn prefix_partners(daemon: &Daemon, session: SessionId) -> Vec<SessionId> {
    let claims = lock(&daemon.runners.claims);
    let Some(inode) = claims.get(&session).map(|c| c.claim.inode) else {
        return Vec::new();
    };
    claims
        .iter()
        .filter(|(id, r)| **id != session && r.claim.inode == inode)
        .map(|(id, _)| *id)
        .collect()
}

pub fn release(daemon: &Daemon, session: SessionId) -> Vec<SessionId> {
    let partners = prefix_partners(daemon, session);
    if let Some(rec) = lock(&daemon.runners.claims).remove(&session) {
        daemon.runners.locks.release(&rec.claim);
    }
    partners
}

pub(crate) async fn run_wineserver(
    bin: &Utf8Path,
    prefix: &Utf8Path,
    flag: &str,
    timeout: Duration,
) -> Result<std::io::Result<std::process::ExitStatus>, tokio::time::error::Elapsed> {
    tokio::time::timeout(
        timeout,
        tokio::process::Command::new(bin.as_str())
            .arg(flag)
            .env("WINEPREFIX", prefix.as_str())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await
}

/// Releases a finished session's prefix claim, draining/killing any orphaned `wineserver`
/// once the last session on that prefix exits.
pub async fn release_and_drain(
    daemon: &Daemon,
    session: SessionId,
    drain_ms: u64,
) -> Vec<SessionId> {
    let host = &daemon.runners;
    let (inode, prefix, wineserver) = {
        let claims = lock(&host.claims);
        let Some(rec) = claims.get(&session) else {
            return Vec::new();
        };
        let inode = rec.claim.inode;
        if claims
            .iter()
            .any(|(id, o)| *id != session && o.claim.inode == inode)
        {
            lock(&host.orphaned).insert(inode);
            drop(claims);
            return release(daemon, session);
        }
        if !lock(&host.orphaned).contains(&inode) {
            drop(claims);
            return release(daemon, session);
        }
        (inode, rec.claim.path.clone(), rec.wineserver.clone())
    };
    let wait = run_wineserver(&wineserver, &prefix, "-w", Duration::from_millis(drain_ms)).await;
    if wait.is_err() && prefix_partners(daemon, session).is_empty() {
        tracing::info!(%prefix, "orphaned wineserver hung after drain period; stopping it");
        let _ = run_wineserver(&wineserver, &prefix, "-k", Duration::from_secs(5)).await;
    }
    let partners = release(daemon, session);
    if partners.is_empty() {
        lock(&host.orphaned).remove(&inode);
    }
    partners
}

pub fn runtime_summaries(daemon: &Daemon) -> Vec<RuntimeSummary> {
    let mut out: Vec<_> = daemon
        .runners
        .runtimes(&daemon.paths)
        .into_iter()
        .map(|r| RuntimeSummary {
            id: r.id,
            kind: r.kind.as_str().into(),
            name: r.name,
            path: r.path,
            managed: r.managed,
        })
        .collect();
    if let Some(umu) = daemon.runners.umu_run(&daemon.paths) {
        out.push(RuntimeSummary {
            id: "umu".into(),
            kind: "umu".into(),
            name: "umu-launcher".into(),
            managed: umu.starts_with(daemon.paths.runtimes()),
            path: umu,
        });
    }
    out
}

async fn install_runtime_task(daemon: Arc<Daemon>, id: String, what: RuntimeInstall) {
    let label = match &what {
        RuntimeInstall::GeProton { tag: Some(tag) } => format!("Installing {tag}"),
        RuntimeInstall::GeProton { tag: None } => "Installing GE-Proton".into(),
        RuntimeInstall::Umu => "Installing umu-launcher".into(),
    };
    let emitter = ProgressEmitter::new(daemon.clone(), id);
    let progress =
        |done: u64, total: Option<u64>| emitter.throttled(|| label.clone(), done, total, None);
    let result = async {
        let client = sable_wine::download::http_client()?;
        let api = env_or("SABLE_GITHUB_API", "https://api.github.com");
        let (runtimes, downloads) = (daemon.paths.runtimes(), daemon.paths.downloads());
        match &what {
            RuntimeInstall::GeProton { tag } => sable_wine::download::install_ge_proton(
                &client,
                &api,
                &runtimes,
                &downloads,
                tag.as_deref(),
                &progress,
            )
            .await
            .map(|info| info.path),
            RuntimeInstall::Umu => {
                sable_wine::download::install_umu(&client, &api, &runtimes, &downloads, &progress)
                    .await
            }
        }
    }
    .await;
    match result {
        Ok(path) => {
            tracing::info!(%path, "runtime installed");
            emitter.finish(&label, None);
        }
        Err(err) => emitter.finish(&label, Some(err.to_string())),
    }
}

pub fn install_runtime(daemon: Arc<Daemon>, what: RuntimeInstall) -> String {
    let id = task_id("runtime");
    tokio::spawn(install_runtime_task(daemon, id.clone(), what));
    id
}

pub fn gpu_summaries(daemon: &Daemon) -> Vec<GpuSummary> {
    daemon
        .runners
        .gpus()
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|g| GpuSummary {
            name: g.name.clone(),
            vendor_id: g.vendor_id,
            device_id: g.device_id,
            device_type: g.device_type.clone(),
            driver_version: g.driver_version.clone(),
            pci_bus: g.pci_bus.clone(),
            device_uuid: g.device_uuid.clone(),
            vram_bytes: g.vram_bytes,
        })
        .collect()
}

pub fn emulator_summaries(daemon: &Daemon) -> Vec<EmulatorSummary> {
    daemon
        .runners
        .emulators
        .all()
        .map(|m| EmulatorSummary {
            id: m.id.clone(),
            display_name: m.display_name.clone(),
            platforms: m.platforms.clone(),
            rom_extensions: m.rom_extensions.clone(),
            installed: m.locate(&daemon.paths.home).map(|i| match i {
                Installation::Binary(p) | Installation::AppImage(p) => p.to_string(),
                Installation::Flatpak(id) => format!("flatpak:{id}"),
            }),
            options: m
                .options
                .iter()
                .map(|o| EmulatorOption {
                    key: o.key.clone(),
                    label: o.label.clone(),
                    kind: match o.kind {
                        OptionKind::Bool => "bool",
                        OptionKind::String => "string",
                        OptionKind::Path => "path",
                        OptionKind::Int => "int",
                        OptionKind::Choice => "choice",
                    }
                    .into(),
                    choices: o.choices.clone(),
                    default: o
                        .default
                        .as_ref()
                        .map(|d| d.as_str().map_or_else(|| d.to_string(), str::to_string)),
                    required: o.required,
                })
                .collect(),
        })
        .collect()
}

pub fn doctor_checks(daemon: &Daemon) -> Vec<DoctorCheck> {
    let runtimes = daemon.runners.runtimes(&daemon.paths);
    let umu = daemon.runners.umu_run(&daemon.paths);
    let mut checks =
        sable_runners::doctor::checks(&runtimes, umu.as_deref(), daemon.runners.gpus());
    if let Some(r) = runtime::default_proton(&runtimes) {
        checks.push(crate::doctor::check(
            "default-proton",
            "Default Proton",
            sable_ipc::CheckStatus::Info,
            r.name.clone(),
            None,
        ));
    }
    checks
}

pub async fn kill_wineserver(daemon: &Daemon, game: &Game, force: bool) -> Result<(), SableError> {
    use std::os::unix::fs::MetadataExt;

    if !game.runner_kind.uses_wine() {
        return Err(unsupported(format!(
            "{} does not run with Wine or Proton",
            game.title
        )));
    }
    let config = daemon.resolve_config(game, None).await?;
    let data = CtxData::build(daemon, daemon.paths.prefixes(), false, false, None);
    let Some(plan) = sable_runners::plan_prefix(game, &config, &data.as_ctx(daemon))? else {
        return Err(unsupported(format!("{} has no Wine prefix", game.title)));
    };
    let Ok(meta) = std::fs::metadata(&plan.prefix) else {
        return Ok(());
    };
    let users: Vec<SessionId> = lock(&daemon.runners.claims)
        .iter()
        .filter(|(_, r)| r.claim.inode.dev == meta.dev() && r.claim.inode.ino == meta.ino())
        .map(|(id, _)| *id)
        .collect();
    if !users.is_empty() {
        if !force {
            return Err(conflict(format!(
                "{} session(s) use this prefix; stop them first or force the stop",
                users.len()
            )));
        }
        for id in &users {
            let _ = crate::supervisor::stop_session(daemon, *id).await;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while users.iter().any(|id| daemon.live_session(*id).is_some()) {
            if tokio::time::Instant::now() >= deadline {
                return Err(conflict("sessions in this prefix did not stop"));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let bin = plan.runtime.wineserver_binary();
    match run_wineserver(&bin, &plan.prefix, "-k", Duration::from_secs(10)).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(err)) => Err(missing_runtime(format!("{bin} ({err})"))),
        Err(_) => Err(conflict("wineserver did not stop within 10 seconds")),
    }
}
