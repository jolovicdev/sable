//! Runner adapters: turn a game, launch target and resolved configuration into
//! a process description for the session supervisor.

use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::config::WineArch;
use sable_core::{
    Game, LaunchTarget, ResolvedConfig, ResolvedLaunchSpec, RunnerKind, SableError, WineTool,
};
use sable_wine::engine::{ProtonUmuEngine, WineCommand, WineRequest, WineStandaloneEngine};
use sable_wine::prefix_lock::PrefixVerb;
use sable_wine::runtime::{self, RuntimeInfo, RuntimeKind};
use sable_wine::umu::UmuDatabase;

use crate::gpu::{self, GpuInfo};
use crate::manifest::EmulatorRegistry;
use crate::wrappers::{self, Tools};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KillCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, Option<String>>,
}

#[derive(Clone, Debug)]
pub struct PreparedLaunch {
    pub spec: ResolvedLaunchSpec,
    pub config: ResolvedConfig,
    pub drain_kill: Option<KillCommand>,
    pub temp_files: Vec<(Utf8PathBuf, String)>,
    pub prefix: Option<Utf8PathBuf>,
    pub runtime_id: Option<String>,
}

pub struct RunnerContext<'a> {
    pub home: &'a Utf8Path,
    pub host_env: &'a BTreeMap<String, String>,
    pub runtimes: &'a [RuntimeInfo],
    pub umu_run: Option<&'a Utf8Path>,
    pub umu_db: &'a UmuDatabase,
    pub emulators: &'a EmulatorRegistry,
    pub gpus: &'a [GpuInfo],
    pub tools: &'a Tools,
    pub prefix_root: &'a Utf8Path,
    pub session_dir: &'a Utf8Path,
    pub data_dir: &'a Utf8Path,
    pub source: Option<(&'a str, &'a str)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefixPlan {
    pub prefix: Utf8PathBuf,
    pub runtime: RuntimeInfo,
}

pub fn plan_prefix(
    game: &Game,
    config: &ResolvedConfig,
    ctx: &RunnerContext<'_>,
) -> Result<Option<PrefixPlan>, SableError> {
    if !game.runner_kind.uses_wine() {
        return Ok(None);
    }
    let runtime = match &config.runtime_id.value {
        Some(id) => ctx
            .runtimes
            .iter()
            .find(|r| r.id == *id || r.name == *id)
            .ok_or_else(|| SableError::RuntimeMissing {
                runtime: id.clone(),
            })?,
        None if game.runner_kind == RunnerKind::ProtonUmu => runtime::default_proton(ctx.runtimes)
            .ok_or_else(|| SableError::RuntimeMissing {
                runtime: "GE-Proton".into(),
            })?,
        None => ctx
            .runtimes
            .iter()
            .find(|r| r.kind == RuntimeKind::Wine)
            .ok_or_else(|| SableError::RuntimeMissing {
                runtime: "wine".into(),
            })?,
    };
    if game.runner_kind == RunnerKind::ProtonUmu && !runtime.kind.is_proton() {
        return Err(SableError::invalid(format!(
            "{} is not a Proton build and cannot run through umu",
            runtime.id
        )));
    }
    let prefix = config
        .prefix_path
        .value
        .clone()
        .unwrap_or_else(|| ctx.prefix_root.join(&game.slug));
    Ok(Some(PrefixPlan {
        prefix,
        runtime: runtime.clone(),
    }))
}

fn working_dir(game: &Game, target: &LaunchTarget, exe: &Utf8Path) -> Utf8PathBuf {
    if let Some(dir) = &target.working_dir {
        return match &game.install_dir {
            Some(base) if dir.is_relative() => base.join(dir),
            _ => dir.clone(),
        };
    }
    exe.parent()
        .filter(|p| !p.as_str().is_empty())
        .map(Utf8Path::to_path_buf)
        .or_else(|| game.install_dir.clone())
        .unwrap_or_else(|| Utf8PathBuf::from("/"))
}

fn umu_store(provider: &str) -> &'static str {
    match provider {
        "steam" => "steam",
        "gog" => "gog",
        "epic" => "egs",
        "amazon" => "amazon",
        "itch" => "itchio",
        "ubisoft" => "ubisoft",
        "ea" => "ea",
        _ => "none",
    }
}

fn merge_dll_overrides(existing: &str, added: &str) -> String {
    let added_keys: Vec<String> = added
        .split(';')
        .filter_map(|p| p.split_once('=').map(|(k, _)| k))
        .flat_map(|k| k.split(','))
        .map(|n| n.trim().to_ascii_lowercase())
        .filter(|n| !n.is_empty())
        .collect();
    let mut out: Vec<&str> = existing
        .split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .filter(|p| {
            !p.split_once('=').is_some_and(|(k, _)| {
                let mut names = k
                    .split(',')
                    .map(|n| n.trim().to_ascii_lowercase())
                    .filter(|n| !n.is_empty())
                    .peekable();
                names.peek().is_some() && names.all(|n| added_keys.contains(&n))
            })
        })
        .collect();
    out.extend(added.split(';').map(str::trim).filter(|p| !p.is_empty()));
    out.join(";")
}

fn apply_wine(spec: &mut ResolvedLaunchSpec, cmd: &WineCommand) -> KillCommand {
    spec.program = cmd.program.clone();
    spec.args = cmd.args.clone();
    for (k, v) in &cmd.env {
        if k == "WINEDLLOVERRIDES"
            && let Some(Some(existing)) = spec.env.get(k)
            && !existing.is_empty()
        {
            let merged = merge_dll_overrides(existing, v);
            spec.set_env(k.clone(), merged);
        } else {
            spec.set_env(k.clone(), v.clone());
        }
    }
    KillCommand {
        program: cmd.kill_program.clone(),
        args: vec!["-k".into()],
        env: cmd
            .kill_env
            .iter()
            .map(|(k, v)| (k.clone(), Some(v.clone())))
            .collect(),
    }
}

fn host_spec(
    program: &str,
    working_dir: Utf8PathBuf,
    config: &ResolvedConfig,
    ctx: &RunnerContext<'_>,
) -> Result<ResolvedLaunchSpec, SableError> {
    let mut spec = ResolvedLaunchSpec::new(program, working_dir);
    spec.env = config.apply_env(|k| ctx.host_env.get(k).map(String::as_str));
    if let Some(home) = &config.sandbox_home.value {
        std::fs::create_dir_all(home)?;
        spec.set_env("HOME", home.as_str());
        for (var, sub) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_STATE_HOME", ".local/state"),
        ] {
            spec.set_env(var, home.join(sub).as_str());
        }
    }
    if let Some(locale) = &config.locale_override.value {
        spec.set_env("LC_ALL", locale.clone());
        spec.set_env("LANG", locale.clone());
    }
    Ok(spec)
}

fn wine_command(
    game: &Game,
    config: &ResolvedConfig,
    ctx: &RunnerContext<'_>,
    plan: &PrefixPlan,
    verb: Option<PrefixVerb>,
    exe: &Utf8Path,
    args: &[String],
) -> Result<WineCommand, SableError> {
    let req = WineRequest {
        runtime: &plan.runtime,
        prefix: &plan.prefix,
        executable: exe,
        args,
        win32: config.wine_arch.value == Some(WineArch::Win32),
        esync: config.esync.value.unwrap_or(true),
        fsync: config.fsync.value.unwrap_or(true),
        ntsync: config.ntsync.value.unwrap_or(false),
        wayland: config.wine_wayland.value.unwrap_or(false),
        hdr: config.hdr.value.unwrap_or(false),
        dll_overrides: config.wine_dll_overrides(),
    };
    if game.runner_kind != RunnerKind::ProtonUmu {
        return Ok(WineStandaloneEngine.command(&req));
    }
    let umu_run = ctx.umu_run.ok_or_else(|| SableError::RuntimeMissing {
        runtime: "umu-launcher".into(),
    })?;
    let (store, found_id) = match ctx.source {
        Some((provider, ext)) => {
            let store = umu_store(provider);
            (store, ctx.umu_db.lookup(store, ext))
        }
        None => ("none", "umu-default".into()),
    };
    let game_id = game.umu_id.clone().unwrap_or(found_id);
    Ok(ProtonUmuEngine {
        umu_run,
        game_id: &game_id,
        store,
        verb: verb.unwrap_or(PrefixVerb::WaitForExitAndRun),
        umu_folders: config
            .sandbox_home
            .value
            .as_ref()
            .map(|_| ctx.data_dir.join("umu")),
    }
    .command(&req))
}

pub fn prepare_tool(
    game: &Game,
    tool: &WineTool,
    config: ResolvedConfig,
    ctx: &RunnerContext<'_>,
    plan: &PrefixPlan,
    verb: PrefixVerb,
) -> Result<PreparedLaunch, SableError> {
    if !game.runner_kind.uses_wine() {
        return Err(SableError::Unsupported {
            message: format!("{} does not run with Wine or Proton", game.title),
        });
    }
    tool.validate()?;
    let (exe, args, working_dir) = match tool {
        WineTool::Winecfg => ("winecfg".into(), Vec::new(), plan.prefix.clone()),
        WineTool::Regedit => ("regedit".into(), Vec::new(), plan.prefix.clone()),
        WineTool::Console => (
            "wineconsole".into(),
            vec!["cmd".into()],
            plan.prefix.clone(),
        ),
        WineTool::Winetricks { verbs } => {
            let mut args = vec!["-q".into()];
            args.extend(verbs.iter().cloned());
            ("winetricks".into(), args, plan.prefix.clone())
        }
        WineTool::Run { path, args } => (
            path.clone(),
            args.clone(),
            path.parent()
                .map(Utf8Path::to_path_buf)
                .unwrap_or_else(|| plan.prefix.clone()),
        ),
    };
    let mut spec = host_spec(exe.as_str(), working_dir, &config, ctx)?;
    let cmd = wine_command(game, &config, ctx, plan, Some(verb), &exe, &args)?;
    let drain_kill = apply_wine(&mut spec, &cmd);
    if game.runner_kind == RunnerKind::Wine && matches!(tool, WineTool::Winetricks { .. }) {
        let winetricks =
            sable_wine::which("winetricks").ok_or_else(|| SableError::RuntimeMissing {
                runtime: "winetricks".into(),
            })?;
        spec.program = winetricks.to_string();
        spec.args = args;
        spec.set_env("WINE", plan.runtime.wine_binary().as_str());
        spec.set_env("WINESERVER", plan.runtime.wineserver_binary().as_str());
    }
    Ok(PreparedLaunch {
        spec,
        drain_kill: Some(drain_kill),
        temp_files: Vec::new(),
        prefix: Some(plan.prefix.clone()),
        runtime_id: Some(plan.runtime.id.clone()),
        config,
    })
}

pub fn prepare(
    game: &Game,
    target: &LaunchTarget,
    config: ResolvedConfig,
    ctx: &RunnerContext<'_>,
    prefix: Option<&PrefixPlan>,
    verb: Option<PrefixVerb>,
) -> Result<PreparedLaunch, SableError> {
    let exe = target.resolved_executable(game.install_dir.as_deref());
    let mut spec = host_spec(exe.as_str(), working_dir(game, target, &exe), &config, ctx)?;
    spec.args = target.args.clone();
    let mut drain_kill = None;
    if !matches!(game.runner_kind, RunnerKind::Steam | RunnerKind::Flatpak) && !exe.exists() {
        return Err(SableError::ExecutableMissing {
            path: exe.to_string(),
        });
    }

    match &game.runner_kind {
        RunnerKind::LinuxNative => {}
        RunnerKind::ProtonUmu | RunnerKind::Wine => {
            let plan = prefix
                .ok_or_else(|| SableError::internal("Windows launch without a prefix plan"))?;
            let cmd = wine_command(game, &config, ctx, plan, verb, &exe, &target.args)?;
            drain_kill = Some(apply_wine(&mut spec, &cmd));
        }
        RunnerKind::Steam => {
            let (_, appid) = ctx.source.filter(|(p, _)| *p == "steam").ok_or_else(|| {
                SableError::invalid(format!("{} has no Steam app id", game.title))
            })?;
            let steam = sable_wine::which("steam").ok_or_else(|| SableError::RuntimeMissing {
                runtime: "steam".into(),
            })?;
            spec.program = steam.to_string();
            spec.args = vec![format!("steam://rungameid/{appid}")];
        }
        RunnerKind::Flatpak => {
            spec.program = "flatpak".into();
            spec.args = ["run".into(), target.executable.to_string()]
                .into_iter()
                .chain(target.args.iter().cloned())
                .collect();
        }
        RunnerKind::Emulator(id) => {
            let manifest = ctx
                .emulators
                .get(id)
                .ok_or_else(|| SableError::not_found("runner", id))?;
            let install = manifest
                .locate(ctx.home)
                .ok_or_else(|| SableError::RuntimeMissing {
                    runtime: manifest.display_name.clone(),
                })?;
            let values: BTreeMap<_, _> = config
                .runner_options
                .iter()
                .map(|(k, v)| (k.clone(), v.value.clone()))
                .collect();
            let (program, mut args) = install.command();
            args.extend(manifest.build_args(&exe, &values)?);
            spec.program = program;
            spec.args = args;
        }
    }

    if let Some(selector) = &config.gpu_preference.value {
        let gpu = ctx
            .gpus
            .iter()
            .find(|g| g.matches(selector))
            .ok_or_else(|| {
                let label = selector.name.clone().unwrap_or_else(|| {
                    format!("{:04x}:{:04x}", selector.vendor_id, selector.device_id)
                });
                SableError::invalid(format!("selected GPU {label} is not present"))
            })?;
        for (k, v) in gpu::selection_env(gpu) {
            spec.set_env(k, v);
        }
    }

    let (spec, mangohud_file) = wrappers::apply(
        spec,
        config.gamescope.value.as_ref(),
        config.mangohud.value.as_ref(),
        config.gamemode.value.unwrap_or(false),
        ctx.tools,
        ctx.session_dir,
    );
    Ok(PreparedLaunch {
        spec,
        drain_kill,
        temp_files: mangohud_file.into_iter().collect(),
        prefix: prefix.map(|p| p.prefix.clone()),
        runtime_id: prefix.map(|p| p.runtime.id.clone()),
        config,
    })
}
