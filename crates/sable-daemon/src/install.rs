//! Install tasks: compile an installer, run it transactionally, and register the game.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::config::{SandboxSpec, WineArch};
use sable_core::records::{GameSource, InstallTransaction, InstallTxState};
use sable_core::time::unix_now;
use sable_core::{
    ConfigPatch, EnvOp, Game, InstallState, LaunchTarget, ResolvedLaunchSpec, RunnerKind,
    SableError, SourceId, TxId,
};
use sable_db::repo::config_layers::{self, ConfigScope};
use sable_db::repo::{games, install_tx, sources, targets};
use sable_installer::InstallerPlan;
use sable_installer::cache::DownloadCache;
use sable_installer::exec::{
    self, BoxFuture, ExecContext, InstallHost, Installed, WineAction, WineInvocation,
};
use sable_ipc::{Event, InstallPrompt, InstallRequest, InstallSource, PromptKind};
use sable_runners::sandbox::{self, SandboxMountContext};
use sable_wine::prefix_lock::{PrefixClaim, PrefixLocks, PrefixVerb};
use sable_wine::runtime::{self, RuntimeKind};
use tokio::sync::oneshot;

use crate::paths::env_or;
use crate::state::{
    Daemon, ProgressEmitter, ensure_parent, lock, missing_runtime, task_id, task_id_for,
    unsupported,
};

struct Task {
    cancelled: AtomicBool,
    prompts: Mutex<HashMap<String, oneshot::Sender<Option<String>>>>,
}

fn tasks() -> &'static Mutex<HashMap<String, Arc<Task>>> {
    static TASKS: OnceLock<Mutex<HashMap<String, Arc<Task>>>> = OnceLock::new();
    TASKS.get_or_init(Default::default)
}

fn get_task(id: &str) -> Result<Arc<Task>, SableError> {
    lock(tasks())
        .get(id)
        .cloned()
        .ok_or_else(|| SableError::not_found("task", id))
}

struct PrefixGuard<'a>(&'a PrefixLocks, PrefixClaim);
impl Drop for PrefixGuard<'_> {
    fn drop(&mut self) {
        self.0.release(&self.1);
    }
}

async fn load_plan(
    request: &InstallRequest,
) -> Result<(InstallerPlan, String, String), SableError> {
    match &request.source {
        InstallSource::File(path) => {
            let text = std::fs::read_to_string(path)?;
            let plan = if path.extension() == Some("toml") {
                sable_installer::native::parse(&text)
                    .map_err(|e| SableError::invalid(format!("{path}: {e}")))?
            } else {
                sable_installer::lutris::compile_yaml(&text)
                    .map_err(|e| SableError::invalid(format!("{path}: {e}")))?
            };
            Ok((plan, "local".into(), path.to_string()))
        }
        InstallSource::Lutris(slug) => {
            let url = format!(
                "{}/installers/{slug}",
                env_or("SABLE_LUTRIS_API", "https://lutris.net/api")
            );
            let net = |e: reqwest::Error| SableError::Network {
                message: e.to_string(),
            };
            let resp = sable_wine::download::http_client()?
                .get(&url)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(net)?;
            let json: serde_json::Value = resp.json().await.map_err(net)?;
            let mut errors = Vec::new();
            for compiled in sable_installer::lutris::compile_api_response(&json) {
                match compiled {
                    Ok(plan)
                        if request
                            .version
                            .as_ref()
                            .is_none_or(|v| v.eq_ignore_ascii_case(&plan.version)) =>
                    {
                        return Ok((plan, "lutris".into(), slug.clone()));
                    }
                    Ok(plan) => errors.push(format!("{}: not the requested version", plan.version)),
                    Err(err) => errors.push(err.to_string()),
                }
            }
            Err(SableError::not_found(
                "installer",
                format!("{slug} ({})", errors.join("; ")),
            ))
        }
        InstallSource::Setup {
            path,
            title,
            runner,
        } => {
            if !path.is_file() {
                return Err(SableError::not_found("setup program", path.as_str()));
            }
            let kind = sable_installer::setup::detect(path)?;
            let title = title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| sable_installer::setup::title(path));
            let runner = runner.clone().unwrap_or_else(|| "proton-umu".into());
            if !matches!(runner.as_str(), "proton-umu" | "wine") {
                return Err(SableError::invalid(format!(
                    "setup programs run with proton-umu or wine, not {runner}"
                )));
            }
            Ok((
                sable_installer::setup::plan(path, kind, &title, &runner),
                "local".into(),
                path.to_string(),
            ))
        }
    }
}

struct DaemonHost {
    daemon: Arc<Daemon>,
    task_id: String,
    task: Arc<Task>,
    tx: TxId,
    runner: RunnerKind,
    label: String,
    log: Utf8PathBuf,
    progress: ProgressEmitter,
    sandbox: Option<SandboxSpec>,
    sandbox_home: Utf8PathBuf,
    display_env: BTreeMap<String, String>,
}

impl DaemonHost {
    async fn ask(&self, message: &str, kind: PromptKind) -> Result<String, SableError> {
        let prompt_id = task_id("p");
        let (tx, rx) = oneshot::channel();
        lock(&self.task.prompts).insert(prompt_id.clone(), tx);
        self.daemon.emit(Event::InstallPrompt(InstallPrompt {
            task_id: self.task_id.clone(),
            prompt_id,
            message: message.to_string(),
            kind,
        }));
        match rx.await {
            Ok(Some(answer)) => Ok(answer),
            _ => Err(SableError::Cancelled),
        }
    }

    async fn run(
        &self,
        program: &str,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        cwd: &Utf8Path,
    ) -> Result<(), SableError> {
        let env_opt: BTreeMap<String, Option<String>> =
            env.into_iter().map(|(k, v)| (k, Some(v))).collect();
        self.run_spec(program, &args, &env_opt, cwd).await
    }

    async fn run_spec(
        &self,
        program: &str,
        args: &[String],
        env: &BTreeMap<String, Option<String>>,
        cwd: &Utf8Path,
    ) -> Result<(), SableError> {
        ensure_parent(&self.log)?;
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)?;
        let err = log.try_clone()?;
        std::fs::create_dir_all(cwd)?;
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .stdout(log)
            .stderr(err)
            .kill_on_drop(true);
        for (k, v) in env {
            match v {
                Some(val) => {
                    cmd.env(k, val);
                }
                None => {
                    cmd.env_remove(k);
                }
            }
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| missing_runtime(format!("{program} ({e})")))?;
        let status = loop {
            tokio::select! {
                status = child.wait() => break status?,
                () = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                    if self.task.cancelled.load(Ordering::SeqCst) {
                        let _ = child.kill().await;
                        return Err(SableError::Cancelled);
                    }
                }
            }
        };
        status.success().then_some(()).ok_or_else(|| {
            SableError::invalid(format!("{program} exited with {status}; see {}", self.log))
        })
    }

    async fn run_wine_inner(&self, inv: WineInvocation) -> Result<(), SableError> {
        let runtimes = self.daemon.runners.runtimes(&self.daemon.paths);
        let cfg = self.daemon.resolve_layers(&self.runner, None, None).await?;
        let is_proton = self.runner == RunnerKind::ProtonUmu;
        let selected = match &cfg.runtime_id.value {
            Some(id) => {
                let rt = runtimes
                    .iter()
                    .find(|r| r.id == *id || r.name == *id)
                    .ok_or_else(|| missing_runtime(id))?;
                if is_proton && !rt.kind.is_proton() {
                    return Err(SableError::invalid(format!(
                        "{} is not a Proton build and cannot run through umu",
                        rt.id
                    )));
                }
                rt
            }
            None if is_proton => {
                runtime::default_proton(&runtimes).ok_or_else(|| missing_runtime("GE-Proton"))?
            }
            None => runtimes
                .iter()
                .find(|r| r.kind == RuntimeKind::Wine)
                .ok_or_else(|| missing_runtime("wine"))?,
        };
        // Explicit per-install `request.sandbox` (from the Lockout wizard or `--lockout`)
        // overrides the global setting using `sb.enabled`; when absent, fall back to the
        // global/runner sandbox only if `sandbox_installers` is enabled.
        let effective_sandbox = match &self.sandbox {
            Some(sb) => sb.enabled.then(|| sb.clone()),
            None => cfg
                .sandbox
                .value
                .as_ref()
                .filter(|sb| sb.enabled && sb.sandbox_installers)
                .cloned(),
        };
        let use_direct_proton = is_proton
            && effective_sandbox.is_some()
            && !self.daemon.runners.tools.bwrap_nested.unwrap_or(true);
        let umu = if is_proton && !use_direct_proton {
            let progress = |done: u64, total: Option<u64>| {
                self.progress.throttled(
                    || format!("{}: downloading umu-launcher", self.label),
                    done,
                    total,
                    None,
                );
            };
            Some(crate::runners::ensure_umu(&self.daemon, &progress).await?)
        } else {
            None
        };
        let guard = PrefixGuard(
            &self.daemon.runners.locks,
            self.daemon
                .runners
                .locks
                .acquire(&inv.prefix, &selected.id)?,
        );
        let shared = guard.1.verb == PrefixVerb::RunInPrefix;

        let mut env = inv.env.clone();
        env.insert("WINEPREFIX".into(), inv.prefix.to_string());
        let (cwd, setup_exe) = match &inv.action {
            WineAction::Exec {
                executable,
                working_dir,
                ..
            } => {
                let wd = working_dir
                    .clone()
                    .or_else(|| {
                        executable
                            .parent()
                            .filter(|p| !p.as_str().is_empty())
                            .map(Utf8Path::to_path_buf)
                    })
                    .unwrap_or_else(|| inv.prefix.clone());
                (wd, Some(executable.clone()))
            }
            _ => (inv.prefix.clone(), None),
        };
        let is_winetricks = matches!(inv.action, WineAction::Winetricks { .. });
        let wineserver = selected.wineserver_binary();
        let proton_verb = if shared { "runinprefix" } else { "run" };
        let (program, args) = if let Some(umu) = &umu {
            env.insert("PROTONPATH".into(), selected.path.to_string());
            env.insert("GAMEID".into(), "umu-default".into());
            env.insert("PROTON_VERB".into(), proton_verb.into());
            let base = umu.to_string();
            match inv.action {
                WineAction::Boot => (base, vec!["wineboot".into(), "-u".into()]),
                WineAction::Exec {
                    executable, args, ..
                } => (
                    base,
                    std::iter::once(executable.to_string())
                        .chain(args)
                        .collect(),
                ),
                WineAction::Winetricks { verbs } => (
                    base,
                    std::iter::once("winetricks".into()).chain(verbs).collect(),
                ),
            }
        } else if use_direct_proton {
            tracing::info!(
                prefix = %inv.prefix,
                runtime = %selected.id,
                "nested bwrap unavailable; running Proton installer directly inside single-level Bubblewrap"
            );
            sable_wine::engine::ensure_proton_pfx_link(&inv.prefix)?;
            env.insert("STEAM_COMPAT_DATA_PATH".into(), inv.prefix.to_string());
            env.insert(
                "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
                selected.path.to_string(),
            );
            env.insert("STEAM_COMPAT_INSTALL_PATH".into(), cwd.to_string());
            env.insert("SteamAppId".into(), "0".into());
            env.insert("SteamGameId".into(), "umu-default".into());
            env.insert("WINEARCH".into(), "win64".into());
            let base = selected.proton_script().to_string();
            match inv.action {
                WineAction::Boot => (
                    base,
                    vec![proton_verb.into(), "wineboot".into(), "-u".into()],
                ),
                WineAction::Exec {
                    executable, args, ..
                } => (
                    base,
                    [proton_verb.to_string(), executable.to_string()]
                        .into_iter()
                        .chain(args)
                        .collect(),
                ),
                WineAction::Winetricks { verbs } => {
                    let wt = sable_wine::which("winetricks")
                        .ok_or_else(|| missing_runtime("winetricks"))?;
                    env.insert("WINE".into(), selected.wine_binary().to_string());
                    if wineserver.is_file() {
                        env.insert("WINESERVER".into(), wineserver.to_string());
                    }
                    (
                        wt.to_string(),
                        std::iter::once("-q".into()).chain(verbs).collect(),
                    )
                }
            }
        } else {
            let wine_bin = selected.wine_binary().to_string();
            env.insert(
                "WINEARCH".into(),
                if inv.win32 { "win32" } else { "win64" }.into(),
            );
            env.insert("WINE".into(), wine_bin.clone());
            if wineserver.is_file() {
                env.insert("WINESERVER".into(), wineserver.to_string());
            }
            match inv.action {
                WineAction::Boot => (wine_bin, vec!["wineboot".into(), "-u".into()]),
                WineAction::Exec {
                    executable, args, ..
                } => (
                    wine_bin,
                    std::iter::once(executable.to_string())
                        .chain(args)
                        .collect(),
                ),
                WineAction::Winetricks { verbs } => {
                    let wt = sable_wine::which("winetricks")
                        .ok_or_else(|| missing_runtime("winetricks"))?;
                    (
                        wt.to_string(),
                        std::iter::once("-q".into()).chain(verbs).collect(),
                    )
                }
            }
        };

        let ran_sandboxed = effective_sandbox.is_some();
        let run_result = if let Some(sb) = effective_sandbox {
            if shared {
                return Err(unsupported(
                    "cannot run a sandboxed installer in a Wine prefix that is currently in use \
                     by a running game (would start a second wineserver); close the running game first",
                ));
            }
            if let Some(umu_bin) = &umu {
                crate::runners::ensure_umu_runtime(&self.daemon, umu_bin, &selected.path).await?;
            }
            let bwrap = self
                .daemon
                .runners
                .tools
                .bwrap
                .as_deref()
                .ok_or_else(|| missing_runtime("bwrap (bubblewrap)"))?;
            let mut install_sb = SandboxSpec {
                enabled: true,
                isolate_home: sb.isolate_home,
                // Winetricks fetches runtime components over HTTP; keep network isolated for
                // setup.exe, .msi, and wineboot when requested.
                isolate_network: if is_winetricks {
                    false
                } else {
                    sb.isolate_network
                },
                read_only_game_dir: true,
                allow_controllers: false,
                block_x11: sb.block_x11,
                sandbox_installers: true,
                extra_ro_binds: sb.extra_ro_binds,
                extra_rw_binds: sb.extra_rw_binds,
                pass_env: sb.pass_env,
            };
            if install_sb.block_x11 {
                if is_proton {
                    env.entry("PROTON_ENABLE_WAYLAND".into())
                        .or_insert_with(|| "1".into());
                } else {
                    // Persists the Wine Wayland driver in `user.reg` for this install; subsequent
                    // non-Wayland launches reset it in `crate::runners::prepare`.
                    sable_wine::engine::set_graphics_driver(&inv.prefix, true)?;
                }
            }
            let umu_folders =
                (is_proton && !use_direct_proton).then(|| self.daemon.paths.data.join("umu"));
            let mut spec = ResolvedLaunchSpec::new(program, cwd.clone());
            spec.args = args;
            for (k, v) in env {
                spec.set_env(k, v);
            }
            let mut host_env: BTreeMap<String, String> = std::env::vars().collect();
            // Fill in missing display session vars from the client request when sabled was
            // started by systemd before graphical session variables were imported.
            for key in [
                "WAYLAND_DISPLAY",
                "XDG_RUNTIME_DIR",
                "DISPLAY",
                "XAUTHORITY",
            ] {
                if !host_env.get(key).is_some_and(|v| !v.is_empty())
                    && let Some(val) = self.display_env.get(key).filter(|v| !v.is_empty())
                {
                    host_env.insert(key.into(), val.clone());
                }
            }
            let norm_host_home = sandbox::normalize_path(&self.daemon.paths.home);
            let raw_setup_dir = setup_exe
                .as_deref()
                .and_then(Utf8Path::parent)
                .filter(|p| !p.as_str().is_empty());
            let setup_stem = setup_exe
                .as_deref()
                .and_then(Utf8Path::file_stem)
                .map(str::to_ascii_lowercase);
            // If setup.exe sits directly inside a broad personal directory (e.g. ~/Downloads
            // or ~/Desktop), never expose the whole folder; mount only setup.exe plus regular
            // installer payload sidecars (archives, numbered volumes, or basename-matching parts)
            // inside an empty tmpfs.
            let setup_dir = match raw_setup_dir {
                Some(dir)
                    if install_sb.isolate_home
                        && sandbox::is_broad_user_dir(dir, &norm_host_home) =>
                {
                    if let Ok(entries) = std::fs::read_dir(dir.as_std_path()) {
                        let mut payloads: Vec<Utf8PathBuf> = entries
                            .flatten()
                            .filter_map(|e| {
                                let meta = e.metadata().ok()?;
                                // Skip directories and symlinks so a symlink in ~/Downloads
                                // cannot point at unrelated host files.
                                let sym = std::fs::symlink_metadata(e.path()).ok()?;
                                if sym.file_type().is_symlink() || !meta.is_file() {
                                    return None;
                                }
                                let p = Utf8PathBuf::from_path_buf(e.path()).ok()?;
                                is_installer_sidecar(&p, setup_stem.as_deref()).then_some(p)
                            })
                            .collect();
                        payloads.sort();
                        for payload in payloads {
                            if setup_exe.as_deref() != Some(payload.as_path())
                                && !install_sb.extra_ro_binds.contains(&payload)
                            {
                                install_sb.extra_ro_binds.push(payload);
                            }
                        }
                    }
                    None
                }
                Some(dir) if install_sb.isolate_home && norm_host_home.starts_with(dir) => None,
                other => other,
            };
            let reaper = if self.daemon.shim_bin.is_absolute() && self.daemon.shim_bin.is_file() {
                Some(self.daemon.shim_bin.clone())
            } else {
                sable_wine::which(self.daemon.shim_bin.as_str()).filter(|p| p.is_file())
            };
            let fallback_exe = Utf8PathBuf::from(&spec.program);
            let exe_path = setup_exe.as_deref().unwrap_or(fallback_exe.as_path());
            let mount_ctx = SandboxMountContext {
                host_home: &self.daemon.paths.home,
                sandbox_home: install_sb
                    .isolate_home
                    .then_some(self.sandbox_home.as_path()),
                host_env: &host_env,
                install_dir: setup_dir,
                working_dir: &cwd,
                executable: exe_path,
                prefix: Some(inv.prefix.as_path()),
                runtime_dir: Some(selected.path.as_path()),
                umu_folders: umu_folders.as_deref(),
                save_paths: &[],
                mangohud_conf: None,
                ntsync: cfg.ntsync.value.unwrap_or(false),
                allow_audio: false,
                reaper: reaper.as_deref(),
            };
            let wrapped = sandbox::wrap_with_bwrap(bwrap, spec, &install_sb, &mount_ctx)?;
            self.run_spec(&wrapped.program, &wrapped.args, &wrapped.env, &cwd)
                .await
        } else {
            self.run(&program, args, env, &cwd).await
        };

        if ran_sandboxed {
            // Inside the sandbox, `sable-shim --reap` waits for all child installer processes
            // and the in-sandbox `wineserver` to drain and flush registry writes before exit,
            // and `bwrap --die-with-parent` tears down the PID namespace on failure.
            return run_result;
        }

        let server_env = BTreeMap::from([("WINEPREFIX".into(), inv.prefix.to_string())]);
        if let Err(err) = run_result {
            if !shared {
                let _ = crate::runners::run_wineserver(
                    &wineserver,
                    &inv.prefix,
                    "-k",
                    std::time::Duration::from_secs(10),
                )
                .await;
            }
            return Err(err);
        }
        if shared {
            return Ok(());
        }
        // Wait for the whole prefix so later steps see the finished install and flushed registry.
        if let Err(err) = self
            .run(wineserver.as_str(), vec!["-w".into()], server_env, &cwd)
            .await
        {
            let _ = crate::runners::run_wineserver(
                &wineserver,
                &inv.prefix,
                "-k",
                std::time::Duration::from_secs(10),
            )
            .await;
            return Err(err);
        }
        Ok(())
    }
}

fn is_installer_sidecar(path: &Utf8Path, setup_stem: Option<&str>) -> bool {
    let Some(ext) = path.extension().map(str::to_ascii_lowercase) else {
        return false;
    };
    if matches!(
        ext.as_str(),
        "bin" | "cab" | "msi" | "mst" | "msp" | "arc" | "doi" | "pak" | "7z" | "hdr" | "dat"
    ) {
        return true;
    }
    // Numbered split-archive volumes (.001..999, .w01..99, .r00..99).
    let bytes = ext.as_bytes();
    if bytes.len() == 3
        && (bytes.iter().all(u8::is_ascii_digit)
            || (matches!(bytes[0], b'w' | b'r' | b'z')
                && bytes[1].is_ascii_digit()
                && bytes[2].is_ascii_digit()))
    {
        return true;
    }
    // Files sharing the setup executable's basename prefix (e.g. `setup-1a.bin`, `setup_part2.exe`),
    // excluding unrelated document/secret file types.
    if let (Some(stem), Some(file_stem)) = (
        setup_stem.filter(|s| s.len() >= 3),
        path.file_stem().map(str::to_ascii_lowercase),
    ) && (file_stem == stem
        || file_stem
            .strip_prefix(stem)
            .is_some_and(|rest| rest.starts_with(['-', '_', '.'])))
        && !matches!(
            ext.as_str(),
            "pdf" | "txt" | "doc" | "docx" | "csv" | "json" | "key" | "pem" | "kdbx" | "env"
        )
    {
        return true;
    }
    false
}

impl InstallHost for DaemonHost {
    fn step_started(
        &self,
        index: usize,
        total: usize,
        label: &str,
    ) -> BoxFuture<'_, Result<(), SableError>> {
        let text = format!("{}: {label} ({}/{total})", self.label, index + 1);
        Box::pin(async move {
            if self.task.cancelled.load(Ordering::SeqCst) {
                return Err(SableError::Cancelled);
            }
            let (id, step) = (self.tx, i64::try_from(index).unwrap_or(0));
            self.daemon
                .db
                .write(move |tx| {
                    install_tx::update_progress(
                        tx,
                        id,
                        InstallTxState::Staging,
                        step,
                        None,
                        unix_now(),
                    )
                })
                .await?;
            self.progress.emit(text, 0, None, None);
            Ok(())
        })
    }

    fn download_progress(&self, file: &str, done: u64, total: Option<u64>) {
        self.progress.throttled(
            || format!("{}: downloading {file}", self.label),
            done,
            total,
            None,
        );
    }

    fn choose(
        &self,
        _id: &str,
        desc: &str,
        options: &[(String, String)],
        preselect: Option<&str>,
    ) -> BoxFuture<'_, Result<String, SableError>> {
        let (msg, kind) = (
            desc.to_string(),
            PromptKind::Choice {
                options: options.to_vec(),
                preselect: preselect.map(str::to_string),
            },
        );
        Box::pin(async move { self.ask(&msg, kind).await })
    }

    fn provide_file(
        &self,
        _id: &str,
        prompt: &str,
    ) -> BoxFuture<'_, Result<Utf8PathBuf, SableError>> {
        let msg = prompt.to_string();
        Box::pin(async move {
            self.ask(&msg, PromptKind::File)
                .await
                .map(Utf8PathBuf::from)
        })
    }

    fn provide_disc(
        &self,
        prompt: &str,
        requires: Option<&str>,
    ) -> BoxFuture<'_, Result<Utf8PathBuf, SableError>> {
        let (msg, kind) = (
            prompt.to_string(),
            PromptKind::Disc {
                requires: requires.map(str::to_string),
            },
        );
        Box::pin(async move { self.ask(&msg, kind).await.map(Utf8PathBuf::from) })
    }

    fn ensure_runtime(&self, wanted: &str) -> BoxFuture<'_, Result<(), SableError>> {
        let wanted = wanted.to_string();
        Box::pin(async move {
            let found = self.daemon.runners.runtimes(&self.daemon.paths);
            found
                .iter()
                .any(|r| r.id == wanted || r.name == wanted)
                .then_some(())
                .ok_or_else(|| missing_runtime(wanted))
        })
    }

    fn run_wine(&self, inv: WineInvocation) -> BoxFuture<'_, Result<(), SableError>> {
        Box::pin(self.run_wine_inner(inv))
    }

    fn cancelled(&self) -> bool {
        self.task.cancelled.load(Ordering::SeqCst)
    }
}

async fn register(
    daemon: &Daemon,
    plan: &InstallerPlan,
    installed: &Installed,
    provider: &str,
    external: &str,
    sandbox: Option<SandboxSpec>,
) -> Result<Game, SableError> {
    let runner: RunnerKind = plan
        .runner
        .parse()
        .map_err(|e: sable_core::game::UnknownVariant| SableError::invalid(e.to_string()))?;
    let platform = crate::library::default_platform(&runner).to_string();
    let now = unix_now();
    let mut target = installed.executable.as_ref().map(|exe| {
        let rel = exe
            .strip_prefix(&installed.game_dir)
            .map(Utf8Path::to_path_buf)
            .unwrap_or_else(|_| exe.clone());
        let mut t = LaunchTarget::new(sable_core::GameId::new(), "Primary", rel);
        t.args = installed.args.clone();
        t.working_dir = installed.working_dir.clone();
        t
    });
    let mut patch = ConfigPatch {
        prefix_path: installed.prefix.clone(),
        wine_arch: plan.game.win32.then_some(WineArch::Win32),
        sandbox,
        env: plan
            .env
            .iter()
            .map(|(k, v)| (k.clone(), EnvOp::set(v.clone())))
            .collect(),
        ..ConfigPatch::default()
    };
    for (k, v) in &plan.game.options {
        patch
            .runner_options
            .insert(k.clone(), Some(serde_json::Value::String(v.clone())));
    }
    let (name, slug, game_dir) = (
        plan.name.clone(),
        sable_core::text::slugify(&plan.slug),
        installed.game_dir.clone(),
    );
    let (provider, external) = (provider.to_string(), external.to_string());
    let meta = serde_json::json!({ "installer_version": plan.version, "inputs": installed.inputs });
    daemon
        .db
        .write(move |tx| {
            let existing = match sources::find(tx, &provider, &external)? {
                Some(found) => games::get(tx, found.game_id)?,
                None => None,
            };
            let is_update = existing.is_some();
            let mut game =
                existing.unwrap_or_else(|| Game::new(&name, runner.clone(), &platform, now));
            game.runner_kind = runner;
            game.platform = platform;
            game.install_state = InstallState::Installed;
            game.install_dir = Some(game_dir);
            game.install_dir_managed = true;
            game.installed_at = Some(now);
            game.updated_at = now;
            game.default_target_id = target.as_ref().map(|t| t.id);
            if is_update {
                games::update(tx, &game)?;
            } else {
                game.slug = games::unique_slug(tx, &slug)?;
                games::insert(tx, &game)?;
            }
            if let Some(t) = target.as_mut() {
                t.game_id = game.id;
                targets::insert(tx, t)?;
            }
            sources::upsert(
                tx,
                &GameSource {
                    id: SourceId::new(),
                    game_id: game.id,
                    provider,
                    external_id: external,
                    metadata: meta,
                },
            )?;
            config_layers::put(tx, &ConfigScope::Game(game.id), &patch, now)?;
            Ok(game)
        })
        .await
        .map_err(Into::into)
}

#[allow(clippy::too_many_arguments)]
async fn run_install_task(
    daemon: Arc<Daemon>,
    id: String,
    tx_id: TxId,
    task: Arc<Task>,
    plan: InstallerPlan,
    provider: String,
    external: String,
    library: Utf8PathBuf,
    target: Utf8PathBuf,
    request: InstallRequest,
) {
    let install_sandbox_home = daemon
        .paths
        .data
        .join("sandboxes")
        .join(format!("install-{tx_id}"));
    let host = DaemonHost {
        log: daemon
            .paths
            .logs()
            .join(format!("install-{}-{tx_id}.log", plan.slug)),
        progress: ProgressEmitter::new(daemon.clone(), id.clone()),
        daemon: daemon.clone(),
        task_id: id.clone(),
        task,
        tx: tx_id,
        runner: plan.runner.parse().unwrap_or(RunnerKind::LinuxNative),
        label: plan.name.clone(),
        sandbox: request.sandbox.clone(),
        sandbox_home: install_sandbox_home.clone(),
        display_env: request.display_env.clone(),
    };
    let result = async {
        let cache = DownloadCache::new(&daemon.paths.downloads())?;
        let ctx = ExecContext {
            tx: tx_id,
            library: &library,
            target: &target,
            cache: &cache,
            home: &daemon.paths.home,
            resolution: (1920, 1080),
            inputs: request.inputs,
            provided_files: request.files,
        };
        let installed = exec::execute(&plan, &ctx, &host).await?;
        register(
            &daemon,
            &plan,
            &installed,
            &provider,
            &external,
            request.sandbox,
        )
        .await
    }
    .await;
    if install_sandbox_home.exists() {
        let _ = std::fs::remove_dir_all(&install_sandbox_home);
    }
    let (state, error, game) = match &result {
        Ok(game) => (InstallTxState::Completed, None, Some(game.slug.clone())),
        Err(SableError::Cancelled) => (InstallTxState::RolledBack, Some("cancelled".into()), None),
        Err(err) => (InstallTxState::Failed, Some(err.to_string()), None),
    };
    let (err_text, steps) = (error.clone(), i64::try_from(plan.steps.len()).unwrap_or(0));
    let _ = daemon
        .db
        .write(move |tx| {
            install_tx::update_progress(tx, tx_id, state, steps, err_text.as_deref(), unix_now())
        })
        .await;
    lock(tasks()).remove(&id);
    if let Ok(game) = &result {
        daemon.emit(Event::LibraryChanged {
            game: Some(game.id),
        });
        crate::media::spawn_refresh(daemon.clone(), Some(game.id));
    }
    daemon.emit(Event::InstallDone {
        task_id: id,
        game,
        error,
    });
}

pub async fn start(daemon: Arc<Daemon>, request: InstallRequest) -> Result<String, SableError> {
    let (plan, provider, external) = load_plan(&request).await?;
    start_with_plan(daemon, plan, provider, external, request).await
}

pub async fn start_with_plan(
    daemon: Arc<Daemon>,
    plan: InstallerPlan,
    provider: String,
    external: String,
    request: InstallRequest,
) -> Result<String, SableError> {
    let library = request
        .target_dir
        .as_ref()
        .and_then(|t| t.parent().map(Utf8Path::to_path_buf))
        .unwrap_or_else(|| daemon.paths.library());
    let target = request
        .target_dir
        .clone()
        .unwrap_or_else(|| library.join(&plan.slug));
    if target.exists() {
        return Err(SableError::AlreadyExists {
            kind: "install directory".into(),
            id: target.to_string(),
        });
    }
    let (tx_id, now) = (TxId::new(), unix_now());
    let record = InstallTransaction {
        id: tx_id,
        game_slug: plan.slug.clone(),
        state: InstallTxState::Planned,
        plan: serde_json::to_value(&plan).map_err(SableError::internal)?,
        current_step: 0,
        staging_dir: library
            .join(sable_installer::staging::STAGING_DIR)
            .join(tx_id.to_string()),
        target_dir: target.clone(),
        error_text: None,
        created_at: now,
        updated_at: now,
    };
    daemon
        .db
        .write(move |tx| install_tx::insert(tx, &record))
        .await?;
    let id = task_id_for("install", tx_id);
    let task = Arc::new(Task {
        cancelled: AtomicBool::new(false),
        prompts: Mutex::default(),
    });
    lock(tasks()).insert(id.clone(), task.clone());
    tokio::spawn(run_install_task(
        daemon,
        id.clone(),
        tx_id,
        task,
        plan,
        provider,
        external,
        library,
        target,
        request,
    ));
    Ok(id)
}

pub fn answer(task_id: &str, prompt_id: &str, answer: Option<String>) -> Result<(), SableError> {
    let sender = lock(&get_task(task_id)?.prompts)
        .remove(prompt_id)
        .ok_or_else(|| SableError::not_found("prompt", prompt_id))?;
    let _ = sender.send(answer);
    Ok(())
}

pub fn cancel(task_id: &str) -> Result<(), SableError> {
    let task = get_task(task_id)?;
    task.cancelled.store(true, Ordering::SeqCst);
    for (_, sender) in lock(&task.prompts).drain() {
        let _ = sender.send(None);
    }
    Ok(())
}

pub async fn reconcile(daemon: &Daemon) -> Result<(), SableError> {
    for tx in daemon.db.read(install_tx::list_unfinished).await? {
        if tx.staging_dir.exists()
            && let Err(err) = std::fs::remove_dir_all(&tx.staging_dir)
        {
            tracing::warn!(%err, dir = %tx.staging_dir, "cannot remove interrupted staging directory");
        }
        let id = tx.id;
        daemon
            .db
            .write(move |w| {
                install_tx::update_progress(
                    w,
                    id,
                    InstallTxState::RolledBack,
                    tx.current_step,
                    Some("interrupted by a daemon restart"),
                    unix_now(),
                )
            })
            .await?;
    }
    Ok(())
}
