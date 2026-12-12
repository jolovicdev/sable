//! Runner adapters: turn a game, launch target and resolved configuration into
//! a process description for the session supervisor.

use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::config::{ConfigSource, WineArch};
use sable_core::{
    Game, LaunchTarget, ResolvedConfig, ResolvedLaunchSpec, RunnerKind, SableError, WineTool,
};
use sable_wine::engine::{
    ProtonDirectEngine, ProtonUmuEngine, WineCommand, WineRequest, WineStandaloneEngine,
};
use sable_wine::prefix_lock::PrefixVerb;
use sable_wine::runtime::{self, RuntimeInfo, RuntimeKind};
use sable_wine::umu::UmuDatabase;

use crate::gpu::{self, GpuInfo};
use crate::manifest::EmulatorRegistry;
use crate::sandbox::{self, SandboxMode, SandboxMountContext};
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
    pub effective_home: Option<Utf8PathBuf>,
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
    pub reaper: Option<&'a Utf8Path>,
}

/// Returns `"flatpak"` when `runner` resolves to a Flatpak invocation, or `""` otherwise.
pub fn effective_sandbox_program(
    runner: &RunnerKind,
    emulators: &EmulatorRegistry,
    home: &Utf8Path,
) -> &'static str {
    match runner {
        RunnerKind::Flatpak => "flatpak",
        RunnerKind::Emulator(id) => match emulators.get(id).and_then(|m| m.locate(home)) {
            Some(crate::manifest::Installation::Flatpak(_)) => "flatpak",
            _ => "",
        },
        _ => "",
    }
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
    // Steam and Flatpak targets name a store URL or an app id, not a file, so their
    // parent is no directory.
    if matches!(game.runner_kind, RunnerKind::Steam | RunnerKind::Flatpak) {
        return game
            .install_dir
            .clone()
            .filter(|d| d.is_dir())
            .unwrap_or_else(|| Utf8PathBuf::from("/"));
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

const WINE_DEFAULT_LOG_ENV: &[(&str, &str)] = &[
    ("DXVK_LOG_LEVEL", "warn"),
    ("DXVK_LOG_PATH", "none"),
    ("VKD3D_DEBUG", "warn"),
];

fn apply_wine(
    spec: &mut ResolvedLaunchSpec,
    cmd: &WineCommand,
    host_env: &BTreeMap<String, String>,
) -> KillCommand {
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
    // Keep DXVK and vkd3d-proton warnings/errors flowing to stderr (captured by sable-shim)
    // without dropping .log files into $GAMEDIR, while respecting user Set/Unset and host env.
    for &(k, v) in WINE_DEFAULT_LOG_ENV {
        if !spec.env.contains_key(k) {
            let val = host_env.get(k).map_or(v, String::as_str);
            spec.set_env(k, val);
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

/// Resolves the per-game isolated home directory from `sandbox_home` and `data_dir`.
pub fn resolve_sandbox_home(
    config: &ResolvedConfig,
    data_dir: &Utf8Path,
    slug: &str,
) -> Utf8PathBuf {
    match &config.sandbox_home.value {
        Some(p) if config.sandbox_home.source < ConfigSource::Game => p.join(slug),
        Some(p) => p.clone(),
        None => sandbox::default_sandbox_home(data_dir, slug),
    }
}

/// Resolves the active sandbox mode and effective home directory for a launch.
///
/// Preserves 0.1.2 semantics: when no Bubblewrap `sandbox` policy is configured
/// (`config.sandbox.value.is_none()`), a `sandbox_home` configured at any layer
/// (global, runner, or game) continues to redirect `HOME` directly.
pub fn resolve_effective_home(
    game: &Game,
    program: &str,
    config: &ResolvedConfig,
    data_dir: &Utf8Path,
) -> Result<(SandboxMode, Option<Utf8PathBuf>), SableError> {
    resolve_effective_home_with_nested(game, program, config, data_dir, true)
}

pub fn resolve_effective_home_with_nested(
    game: &Game,
    program: &str,
    config: &ResolvedConfig,
    data_dir: &Utf8Path,
    nested_bwrap_ok: bool,
) -> Result<(SandboxMode, Option<Utf8PathBuf>), SableError> {
    let mode = match &config.sandbox.value {
        Some(sandbox_spec) => sandbox::check_compatibility_with_nested(
            &game.runner_kind,
            program,
            sandbox_spec,
            config.sandbox.source,
            nested_bwrap_ok,
        )?,
        None => SandboxMode::Disabled,
    };
    let home = match mode {
        SandboxMode::Bwrap => config
            .sandbox
            .value
            .as_ref()
            .filter(|s| s.isolate_home)
            .map(|_| resolve_sandbox_home(config, data_dir, &game.slug)),
        SandboxMode::HomeOnly => Some(resolve_sandbox_home(config, data_dir, &game.slug)),
        SandboxMode::Disabled => {
            if config.sandbox.value.is_none() || config.sandbox_home.source >= ConfigSource::Game {
                config.sandbox_home.value.clone()
            } else {
                None
            }
        }
        SandboxMode::Bypass => (config.sandbox_home.source >= ConfigSource::Game)
            .then(|| config.sandbox_home.value.clone())
            .flatten(),
    };
    Ok((mode, home))
}

fn apply_sandbox_home(spec: &mut ResolvedLaunchSpec, home: &Utf8Path) -> Result<(), SableError> {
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
    Ok(())
}

fn host_spec(
    program: &str,
    working_dir: Utf8PathBuf,
    config: &ResolvedConfig,
    ctx: &RunnerContext<'_>,
    sandbox_home: Option<&Utf8Path>,
) -> Result<ResolvedLaunchSpec, SableError> {
    let mut spec = ResolvedLaunchSpec::new(program, working_dir);
    spec.env = config.apply_env(|k| ctx.host_env.get(k).map(String::as_str));
    if let Some(home) = sandbox_home {
        apply_sandbox_home(&mut spec, home)?;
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
    let (store, found_id) = match ctx.source {
        Some((provider, ext)) => {
            let store = umu_store(provider);
            (store, ctx.umu_db.lookup(store, ext))
        }
        None => ("none", "umu-default".into()),
    };
    let game_id = game.umu_id.clone().unwrap_or(found_id);
    let direct_proton = config.sandbox.value.as_ref().is_some_and(|s| s.enabled)
        && !ctx.tools.bwrap_nested.unwrap_or(true);
    if direct_proton {
        tracing::info!(
            game = %game.slug,
            runtime = %plan.runtime.id,
            "nested bwrap unavailable; running Proton directly inside single-level Bubblewrap"
        );
        sable_wine::engine::ensure_proton_pfx_link(&plan.prefix)?;
        return Ok(ProtonDirectEngine {
            game_id: &game_id,
            install_dir: game.install_dir.as_deref(),
            verb: verb.unwrap_or(PrefixVerb::WaitForExitAndRun),
        }
        .command(&req));
    }
    let umu_run = ctx.umu_run.ok_or_else(|| SableError::RuntimeMissing {
        runtime: "umu-launcher".into(),
    })?;
    Ok(ProtonUmuEngine {
        umu_run,
        game_id: &game_id,
        store,
        verb: verb.unwrap_or(PrefixVerb::WaitForExitAndRun),
        umu_folders: None,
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
    let nested_ok = ctx.tools.bwrap_nested.unwrap_or(true);
    let (sandbox_mode, effective_sandbox_home) =
        resolve_effective_home_with_nested(game, "", &config, ctx.data_dir, nested_ok)?;
    let direct_proton = game.runner_kind == RunnerKind::ProtonUmu
        && sandbox_mode == SandboxMode::Bwrap
        && !nested_ok;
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
    let non_bwrap_home = effective_sandbox_home
        .as_deref()
        .filter(|_| sandbox_mode != SandboxMode::Bwrap);
    let mut spec = host_spec(
        exe.as_str(),
        working_dir.clone(),
        &config,
        ctx,
        non_bwrap_home,
    )?;
    let cmd = wine_command(game, &config, ctx, plan, Some(verb), &exe, &args)?;
    let drain_kill = apply_wine(&mut spec, &cmd, ctx.host_env);
    let umu_folders = (game.runner_kind == RunnerKind::ProtonUmu && !direct_proton)
        .then(|| ctx.data_dir.join("umu"));
    if let Some(umu_dir) = &umu_folders
        && (effective_sandbox_home.is_some() || sandbox_mode == SandboxMode::Bwrap)
    {
        spec.set_env("UMU_FOLDERS_PATH", umu_dir.as_str());
    }
    if (game.runner_kind == RunnerKind::Wine || direct_proton)
        && matches!(tool, WineTool::Winetricks { .. })
    {
        let winetricks =
            sable_wine::which("winetricks").ok_or_else(|| SableError::RuntimeMissing {
                runtime: "winetricks".into(),
            })?;
        spec.program = winetricks.to_string();
        spec.args = args;
        spec.set_env("WINE", plan.runtime.wine_binary().as_str());
        spec.set_env("WINESERVER", plan.runtime.wineserver_binary().as_str());
    }
    if sandbox_mode == SandboxMode::Bwrap
        && let Some(sandbox_spec) = &config.sandbox.value
    {
        if game.runner_kind == RunnerKind::ProtonUmu
            && sandbox_spec.block_x11
            && !config.env.contains_key("PROTON_ENABLE_WAYLAND")
        {
            spec.set_env("PROTON_ENABLE_WAYLAND", "1");
        }
        let bwrap = ctx
            .tools
            .bwrap
            .as_deref()
            .ok_or_else(|| SableError::RuntimeMissing {
                runtime: "bwrap (bubblewrap)".into(),
            })?;
        let save_paths = config.save_paths.value.as_deref().unwrap_or(&[]);
        let mount_ctx = SandboxMountContext {
            host_home: ctx.home,
            sandbox_home: effective_sandbox_home.as_deref(),
            host_env: ctx.host_env,
            install_dir: game.install_dir.as_deref(),
            working_dir: &working_dir,
            executable: &exe,
            prefix: Some(plan.prefix.as_path()),
            runtime_dir: Some(plan.runtime.path.as_path()),
            umu_folders: umu_folders.as_deref(),
            save_paths,
            mangohud_conf: None,
            ntsync: config.ntsync.value.unwrap_or(false),
            allow_audio: true,
            reaper: ctx.reaper,
        };
        spec = sandbox::wrap_with_bwrap(bwrap, spec, sandbox_spec, &mount_ctx)?;
    }
    Ok(PreparedLaunch {
        spec,
        drain_kill: Some(drain_kill),
        temp_files: Vec::new(),
        prefix: Some(plan.prefix.clone()),
        runtime_id: Some(plan.runtime.id.clone()),
        effective_home: effective_sandbox_home,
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
    let wdir = working_dir(game, target, &exe);
    let mut spec = host_spec(exe.as_str(), wdir.clone(), &config, ctx, None)?;
    spec.args = target.args.clone();
    let mut drain_kill = None;
    if !matches!(game.runner_kind, RunnerKind::Steam | RunnerKind::Flatpak) && !exe.exists() {
        return Err(SableError::ExecutableMissing {
            path: exe.to_string(),
        });
    }

    let nested_ok = ctx.tools.bwrap_nested.unwrap_or(true);
    let direct_proton = game.runner_kind == RunnerKind::ProtonUmu
        && config.sandbox.value.as_ref().is_some_and(|s| s.enabled)
        && !nested_ok;

    match &game.runner_kind {
        RunnerKind::LinuxNative => {}
        RunnerKind::ProtonUmu | RunnerKind::Wine => {
            let plan = prefix
                .ok_or_else(|| SableError::internal("Windows launch without a prefix plan"))?;
            let cmd = wine_command(game, &config, ctx, plan, verb, &exe, &target.args)?;
            drain_kill = Some(apply_wine(&mut spec, &cmd, ctx.host_env));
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

    let (sandbox_mode, effective_sandbox_home) =
        resolve_effective_home_with_nested(game, &spec.program, &config, ctx.data_dir, nested_ok)?;
    let umu_folders = (game.runner_kind == RunnerKind::ProtonUmu && !direct_proton)
        .then(|| ctx.data_dir.join("umu"));
    if let Some(umu_dir) = &umu_folders
        && (effective_sandbox_home.is_some() || sandbox_mode == SandboxMode::Bwrap)
    {
        spec.set_env("UMU_FOLDERS_PATH", umu_dir.as_str());
    }
    if sandbox_mode != SandboxMode::Bwrap
        && let Some(home) = &effective_sandbox_home
    {
        apply_sandbox_home(&mut spec, home)?;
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

    let use_gamescope = config.gamescope.value.is_some() && ctx.tools.gamescope.is_some();
    if sandbox_mode == SandboxMode::Bwrap
        && let Some(sandbox_spec) = &config.sandbox.value
        && sandbox_spec.block_x11
        && game.runner_kind == RunnerKind::ProtonUmu
        && !use_gamescope
        && !config.env.contains_key("PROTON_ENABLE_WAYLAND")
    {
        spec.set_env("PROTON_ENABLE_WAYLAND", "1");
    }

    let (mut spec, mangohud_file) = wrappers::apply_display(
        spec,
        config.gamescope.value.as_ref(),
        config.mangohud.value.as_ref(),
        ctx.tools,
        ctx.session_dir,
    );
    if sandbox_mode == SandboxMode::Bwrap
        && let Some(sandbox_spec) = &config.sandbox.value
    {
        let bwrap = ctx
            .tools
            .bwrap
            .as_deref()
            .ok_or_else(|| SableError::RuntimeMissing {
                runtime: "bwrap (bubblewrap)".into(),
            })?;
        let save_paths = config.save_paths.value.as_deref().unwrap_or(&[]);
        let mount_ctx = SandboxMountContext {
            host_home: ctx.home,
            sandbox_home: effective_sandbox_home.as_deref(),
            host_env: ctx.host_env,
            install_dir: game.install_dir.as_deref(),
            working_dir: &wdir,
            executable: &exe,
            prefix: prefix.map(|p| p.prefix.as_path()),
            runtime_dir: prefix.map(|p| p.runtime.path.as_path()),
            umu_folders: umu_folders.as_deref(),
            save_paths,
            mangohud_conf: mangohud_file.as_ref().map(|(p, _)| p.as_path()),
            ntsync: config.ntsync.value.unwrap_or(false),
            allow_audio: true,
            reaper: ctx.reaper,
        };
        spec = sandbox::wrap_with_bwrap(bwrap, spec, sandbox_spec, &mount_ctx)?;
    }
    let spec = wrappers::apply_gamemode(spec, config.gamemode.value.unwrap_or(false), ctx.tools);
    Ok(PreparedLaunch {
        spec,
        drain_kill,
        temp_files: mangohud_file.into_iter().collect(),
        prefix: prefix.map(|p| p.prefix.clone()),
        runtime_id: prefix.map(|p| p.runtime.id.clone()),
        effective_home: effective_sandbox_home,
        config,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_url_targets_run_from_the_install_dir_or_root() {
        let tmp = tempfile::tempdir().unwrap();
        let install = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let mut game = Game::new("Steam Game", RunnerKind::Steam, "steam", 0);
        game.install_dir = Some(install.clone());
        let target = LaunchTarget::new(game.id, "Primary", "steam://rungameid/620");
        let exe = target.resolved_executable(game.install_dir.as_deref());
        assert_eq!(working_dir(&game, &target, &exe), install);

        game.install_dir = Some(install.join("not-installed"));
        let exe = target.resolved_executable(game.install_dir.as_deref());
        assert_eq!(working_dir(&game, &target, &exe), Utf8PathBuf::from("/"));
    }
}
