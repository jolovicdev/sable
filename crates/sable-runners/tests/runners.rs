#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::config::{ConfigSource, DllOverrideMode, GamescopeSpec, MangoHudSpec, SandboxSpec};
use sable_core::{
    ConfigPatch, EnvOp, Game, LaunchTarget, ResolvedLaunchSpec, RunnerKind, SableError, WineTool,
    resolve_config,
};
use sable_runners::launch::resolve_sandbox_home;
use sable_runners::manifest::{EmulatorRegistry, Installation};
use sable_runners::sandbox::{self, SandboxMode, SandboxMountContext};
use sable_runners::wrappers::Tools;
use sable_runners::{RunnerContext, plan_prefix, prepare, prepare_tool};
use sable_wine::prefix_lock::PrefixVerb;
use sable_wine::runtime::{RuntimeInfo, RuntimeKind};
use sable_wine::umu::UmuDatabase;

const EXPECTED: &[&str] = &[
    "azahar",
    "cemu",
    "dolphin",
    "dosbox-staging",
    "duckstation",
    "gzdoom",
    "mame",
    "pcsx2",
    "retroarch",
    "rpcs3",
    "ryujinx",
    "scummvm",
    "shadps4",
    "vita3k",
    "xemu",
];

#[test]
fn all_builtin_manifests_parse_and_build_deterministic_args() {
    let registry = EmulatorRegistry::builtin().unwrap();
    let ids: Vec<&str> = registry.all().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, EXPECTED);
    let rom = Utf8Path::new("/roms/Some Game (USA).iso");
    for manifest in registry.all() {
        let mut values = BTreeMap::new();
        for opt in manifest.options.iter().filter(|o| o.required) {
            values.insert(opt.key.clone(), serde_json::json!("required-value"));
        }
        let a = manifest.build_args(rom, &values).unwrap();
        let b = manifest.build_args(rom, &values).unwrap();
        assert_eq!(a, b, "{}", manifest.id);
        assert!(!a.is_empty(), "{}", manifest.id);
        assert!(a.iter().all(|t| !t.contains('{')), "{}: {a:?}", manifest.id);
        assert!(!manifest.platforms.is_empty(), "{}", manifest.id);
    }
}

#[test]
fn manifest_options_and_conditions_shape_arguments() {
    let registry = EmulatorRegistry::builtin().unwrap();
    let rom = Utf8Path::new("/roms/gc/Metroid Prime.rvz");
    let dolphin = registry.get("dolphin").unwrap();
    assert_eq!(
        dolphin.build_args(rom, &BTreeMap::new()).unwrap(),
        [
            "-b",
            "--config",
            "Dolphin.Display.Fullscreen=True",
            "-e",
            "/roms/gc/Metroid Prime.rvz"
        ]
    );
    let windowed = BTreeMap::from([("fullscreen".to_string(), serde_json::json!(false))]);
    assert_eq!(
        dolphin.build_args(rom, &windowed).unwrap(),
        ["-b", "-e", "/roms/gc/Metroid Prime.rvz"]
    );

    let mame = registry.get("mame").unwrap();
    assert_eq!(
        mame.build_args(Utf8Path::new("/arcade/sf2.zip"), &BTreeMap::new())
            .unwrap(),
        ["-rompath", "/arcade", "sf2"]
    );

    let vita = registry.get("vita3k").unwrap();
    let by_id = BTreeMap::from([("title_id".to_string(), serde_json::json!("PCSE00491"))]);
    assert_eq!(
        vita.build_args(Utf8Path::new("/v/x.vpk"), &by_id).unwrap(),
        ["-F", "-r", "PCSE00491"]
    );
    assert_eq!(
        vita.build_args(Utf8Path::new("/v/x.vpk"), &BTreeMap::new())
            .unwrap(),
        ["-F", "/v/x.vpk"]
    );

    let scummvm = registry.get("scummvm").unwrap();
    let err = scummvm
        .build_args(Utf8Path::new("/g/monkey"), &BTreeMap::new())
        .unwrap_err();
    assert!(err.to_string().contains("ScummVM game ID"), "{err}");
    assert_eq!(
        registry
            .for_platform("ps2")
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["pcsx2"]
    );
}

#[test]
fn user_manifests_override_and_report_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    std::fs::write(
        dir.join("mame.toml"),
        "id='mame'\ndisplay_name='MAME (custom)'\nplatforms=['arcade']\nrom_extensions=['zip']\n[[args]]\nvalue=['{rom}']\n",
    )
    .unwrap();
    std::fs::write(dir.join("broken.toml"), "id = ").unwrap();
    let mut registry = EmulatorRegistry::builtin().unwrap();
    let errors = registry.load_dir(&dir);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].0.ends_with("broken.toml"));
    assert_eq!(registry.get("mame").unwrap().display_name, "MAME (custom)");
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: Utf8PathBuf,
    runtimes: Vec<RuntimeInfo>,
    registry: EmulatorRegistry,
    host: BTreeMap<String, String>,
    tools: Tools,
    db: UmuDatabase,
    home: Utf8PathBuf,
    prefixes: Utf8PathBuf,
    session: Utf8PathBuf,
    data: Utf8PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        std::fs::create_dir_all(root.join("games/x/bin")).unwrap();
        std::fs::write(root.join("games/x/bin/game.exe"), "MZ").unwrap();
        std::fs::write(root.join("games/x/run.sh"), "#!/bin/sh\n").unwrap();
        std::fs::create_dir_all(root.join("home/Applications")).unwrap();
        std::fs::write(root.join("home/Applications/Dolphin-2506.AppImage"), "").unwrap();
        let runtimes = vec![
            RuntimeInfo {
                id: "ge-proton:GE-Proton10-34".into(),
                kind: RuntimeKind::GeProton,
                name: "GE-Proton10-34".into(),
                path: root.join("rt/GE-Proton10-34"),
                managed: true,
            },
            RuntimeInfo {
                id: "wine:system".into(),
                kind: RuntimeKind::Wine,
                name: "system".into(),
                path: "/usr/bin/wine".into(),
                managed: false,
            },
        ];
        Self {
            _tmp: tmp,
            root: root.clone(),
            runtimes,
            registry: EmulatorRegistry::builtin().unwrap(),
            host: BTreeMap::from([
                ("PATH".into(), "/usr/bin".into()),
                ("HOME".into(), "/home/u".into()),
            ]),
            tools: Tools::default(),
            db: UmuDatabase::parse("TITLE,STORE,CODENAME,UMU_ID\nX,gog,1207658924,umu-12345\n"),
            home: root.join("home"),
            prefixes: root.join("prefixes"),
            session: root.join("session"),
            data: root.join("data"),
        }
    }

    fn ctx<'a>(
        &'a self,
        umu: Option<&'a Utf8Path>,
        source: Option<(&'a str, &'a str)>,
    ) -> RunnerContext<'a> {
        RunnerContext {
            home: &self.home,
            host_env: &self.host,
            runtimes: &self.runtimes,
            umu_run: umu,
            umu_db: &self.db,
            emulators: &self.registry,
            gpus: &[],
            tools: &self.tools,
            prefix_root: &self.prefixes,
            session_dir: &self.session,
            data_dir: &self.data,
            source,
            reaper: None,
        }
    }

    fn game(&self, runner: RunnerKind) -> (Game, LaunchTarget) {
        let mut game = Game::new("X Game", runner, "windows", 0);
        game.install_dir = Some(self.root.join("games/x"));
        let mut target = LaunchTarget::new(game.id, "Primary", "bin/game.exe");
        target.args = vec!["-windowed".into()];
        (game, target)
    }
}

#[test]
fn proton_launch_uses_umu_lookup_prefix_and_verb() {
    let fx = Fixture::new();
    let (game, target) = fx.game(RunnerKind::ProtonUmu);
    let mut patch = ConfigPatch::default();
    patch
        .dll_overrides
        .insert("dxgi".into(), Some(DllOverrideMode::NativeBuiltin));
    patch.env.insert("DXVK_HUD".into(), EnvOp::set("fps"));
    patch
        .env
        .insert("WINEDLLOVERRIDES".into(), EnvOp::set("dinput8=n,b;dxgi=b"));
    let config = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&patch),
        None,
    );
    let umu = fx.root.join("umu/umu-run");
    let ctx = fx.ctx(Some(&umu), Some(("gog", "1207658924")));
    let plan = plan_prefix(&game, &config, &ctx).unwrap().unwrap();
    assert_eq!(plan.prefix, fx.root.join("prefixes/x-game"));
    assert_eq!(plan.runtime.id, "ge-proton:GE-Proton10-34");

    let launch = prepare(
        &game,
        &target,
        config,
        &ctx,
        Some(&plan),
        Some(PrefixVerb::WaitForExitAndRun),
    )
    .unwrap();
    assert_eq!(launch.spec.program, umu.as_str());
    assert_eq!(
        launch.spec.args,
        [fx.root.join("games/x/bin/game.exe").as_str(), "-windowed"]
    );
    let env = &launch.spec.env;
    assert_eq!(env["GAMEID"].as_deref(), Some("umu-12345"));
    assert_eq!(env["STORE"].as_deref(), Some("gog"));
    assert_eq!(env["PROTON_VERB"].as_deref(), Some("waitforexitandrun"));
    assert_eq!(
        env["WINEDLLOVERRIDES"].as_deref(),
        Some("dinput8=n,b;dxgi=n,b")
    );
    assert_eq!(env["DXVK_HUD"].as_deref(), Some("fps"));
    assert_eq!(launch.spec.working_dir, fx.root.join("games/x/bin"));
    let kill = launch.drain_kill.unwrap();
    assert_eq!(kill.args, ["-k"]);
    assert_eq!(
        kill.env["WINEPREFIX"].as_deref(),
        Some(fx.root.join("prefixes/x-game").as_str())
    );
    assert_eq!(
        launch.runtime_id.as_deref(),
        Some("ge-proton:GE-Proton10-34")
    );
}

#[test]
fn missing_runtimes_are_typed_errors() {
    let fx = Fixture::new();
    let (game, target) = fx.game(RunnerKind::ProtonUmu);
    let config = resolve_config(&ConfigPatch::builtin_defaults(), None, None, None, None);
    let ctx = fx.ctx(None, None);
    let plan = plan_prefix(&game, &config, &ctx).unwrap().unwrap();
    let err = prepare(&game, &target, config.clone(), &ctx, Some(&plan), None).unwrap_err();
    assert_eq!(
        err,
        SableError::RuntimeMissing {
            runtime: "umu-launcher".into()
        }
    );

    let pinned = ConfigPatch {
        runtime_id: Some("ge-proton:GE-Proton9-1".into()),
        ..ConfigPatch::default()
    };
    let config = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&pinned),
        None,
    );
    assert_eq!(
        plan_prefix(&game, &config, &ctx).unwrap_err(),
        SableError::RuntimeMissing {
            runtime: "ge-proton:GE-Proton9-1".into()
        }
    );
}

#[test]
fn wine_native_emulator_and_flatpak_launches() {
    let fx = Fixture::new();
    let defaults = resolve_config(&ConfigPatch::builtin_defaults(), None, None, None, None);
    let ctx = fx.ctx(None, None);

    let (game, target) = fx.game(RunnerKind::Wine);
    let plan = plan_prefix(&game, &defaults, &ctx).unwrap().unwrap();
    let wine = prepare(&game, &target, defaults.clone(), &ctx, Some(&plan), None).unwrap();
    assert_eq!(wine.spec.program, "/usr/bin/wine");
    assert_eq!(wine.spec.env["WINEESYNC"].as_deref(), Some("1"));

    let (mut game, mut target) = fx.game(RunnerKind::LinuxNative);
    target.executable = "run.sh".into();
    target.args.clear();
    game.runner_kind = RunnerKind::LinuxNative;
    let sandbox = ConfigPatch {
        sandbox_home: Some(fx.root.join("sandbox")),
        locale_override: Some("ja_JP.UTF-8".into()),
        ..ConfigPatch::default()
    };
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&sandbox),
        None,
    );
    let native = prepare(&game, &target, cfg, &ctx, None, None).unwrap();
    assert_eq!(native.spec.program, fx.root.join("games/x/run.sh").as_str());
    assert_eq!(
        native.spec.env["HOME"].as_deref(),
        Some(fx.root.join("sandbox").as_str())
    );
    assert_eq!(
        native.spec.env["XDG_DATA_HOME"].as_deref(),
        Some(fx.root.join("sandbox/.local/share").as_str())
    );
    assert_eq!(native.spec.env["LC_ALL"].as_deref(), Some("ja_JP.UTF-8"));
    assert!(native.drain_kill.is_none());

    let (mut game, mut target) = fx.game(RunnerKind::Emulator("dolphin".into()));
    std::fs::write(fx.root.join("games/x/prime.rvz"), "").unwrap();
    target.executable = "prime.rvz".into();
    target.args.clear();
    game.platform = "gc".into();
    let mut opts = ConfigPatch::default();
    opts.runner_options
        .insert("fullscreen".into(), Some(serde_json::json!(false)));
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&opts),
        None,
    );
    let emu = prepare(&game, &target, cfg, &ctx, None, None).unwrap();
    let appimage = fx.root.join("home/Applications/Dolphin-2506.AppImage");
    match fx
        .registry
        .get("dolphin")
        .unwrap()
        .locate(&fx.root.join("home"))
    {
        Some(Installation::Binary(path)) => assert_eq!(emu.spec.program, path.as_str()),
        Some(Installation::AppImage(path)) => {
            assert_eq!(path, appimage);
            assert_eq!(emu.spec.program, appimage.as_str());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        emu.spec.args,
        ["-b", "-e", fx.root.join("games/x/prime.rvz").as_str()]
    );

    let (game, mut target) = fx.game(RunnerKind::Flatpak);
    target.executable = "com.example.Game".into();
    let flat = prepare(&game, &target, defaults, &ctx, None, None).unwrap();
    assert_eq!(flat.spec.program, "flatpak");
    assert_eq!(flat.spec.args, ["run", "com.example.Game", "-windowed"]);
}

#[test]
fn gamescope_needs_the_tool_and_wraps_when_present() {
    let mut fx = Fixture::new();
    let (game, mut target) = fx.game(RunnerKind::LinuxNative);
    target.executable = "run.sh".into();
    target.args.clear();
    let patch = ConfigPatch {
        gamescope: Some(GamescopeSpec {
            output_width: Some(1280),
            output_height: Some(800),
            ..GamescopeSpec::default()
        }),
        ..ConfigPatch::default()
    };
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&patch),
        None,
    );
    let plain = prepare(&game, &target, cfg.clone(), &fx.ctx(None, None), None, None).unwrap();
    assert_eq!(plain.spec.program, fx.root.join("games/x/run.sh").as_str());
    fx.tools.gamescope = Some("/usr/bin/gamescope".into());
    let wrapped = prepare(&game, &target, cfg, &fx.ctx(None, None), None, None).unwrap();
    assert_eq!(wrapped.spec.program, "/usr/bin/gamescope");
    assert_eq!(wrapped.spec.args[..5], ["-W", "1280", "-H", "800", "-f"]);
}

#[test]
fn wine_tools_run_in_the_game_prefix() {
    let fx = Fixture::new();
    let (game, _) = fx.game(RunnerKind::ProtonUmu);
    let config = resolve_config(&ConfigPatch::builtin_defaults(), None, None, None, None);
    let umu = fx.root.join("umu/umu-run");
    let ctx = fx.ctx(Some(&umu), None);
    let plan = plan_prefix(&game, &config, &ctx).unwrap().unwrap();

    let winecfg = prepare_tool(
        &game,
        &WineTool::Winecfg,
        config.clone(),
        &ctx,
        &plan,
        PrefixVerb::RunInPrefix,
    )
    .unwrap();
    assert_eq!(winecfg.spec.program, umu.as_str());
    assert_eq!(winecfg.spec.args, ["winecfg"]);
    assert_eq!(
        winecfg.spec.env["PROTON_VERB"].as_deref(),
        Some("runinprefix")
    );
    assert_eq!(
        winecfg.spec.env["WINEPREFIX"].as_deref(),
        Some(fx.root.join("prefixes/x-game").as_str())
    );

    let tricks = prepare_tool(
        &game,
        &WineTool::Winetricks {
            verbs: vec!["vcrun2022".into(), "d3dcompiler_47".into()],
        },
        config.clone(),
        &ctx,
        &plan,
        PrefixVerb::WaitForExitAndRun,
    )
    .unwrap();
    assert_eq!(
        tricks.spec.args,
        ["winetricks", "-q", "vcrun2022", "d3dcompiler_47"]
    );

    for verbs in [
        vec![],
        vec!["--self-update".to_string()],
        vec!["a;rm".to_string()],
    ] {
        assert!(
            prepare_tool(
                &game,
                &WineTool::Winetricks { verbs },
                config.clone(),
                &ctx,
                &plan,
                PrefixVerb::WaitForExitAndRun,
            )
            .is_err()
        );
    }
    let missing = WineTool::Run {
        path: fx.root.join("nope.exe"),
        args: vec![],
    };
    assert!(matches!(
        prepare_tool(
            &game,
            &missing,
            config.clone(),
            &ctx,
            &plan,
            PrefixVerb::WaitForExitAndRun
        ),
        Err(SableError::ExecutableMissing { .. })
    ));

    let (native, _) = fx.game(RunnerKind::LinuxNative);
    assert!(matches!(
        prepare_tool(
            &native,
            &WineTool::Regedit,
            config,
            &ctx,
            &plan,
            PrefixVerb::WaitForExitAndRun
        ),
        Err(SableError::Unsupported { .. })
    ));
}

#[test]
fn sandbox_wrapper_order_gamemode_bwrap_gamescope_mangohud() {
    let mut fx = Fixture::new();
    fx.tools = Tools {
        gamescope: Some("/usr/bin/gamescope".into()),
        mangohud: Some("/usr/bin/mangohud".into()),
        gamemoderun: Some("/usr/bin/gamemoderun".into()),
        bwrap: Some("/usr/bin/bwrap".into()),
        ..Tools::default()
    };
    let (game, mut target) = fx.game(RunnerKind::LinuxNative);
    target.executable = "run.sh".into();
    target.args = vec!["--flag".into()];

    let patch = ConfigPatch {
        gamescope: Some(GamescopeSpec {
            output_width: Some(1920),
            output_height: Some(1080),
            ..GamescopeSpec::default()
        }),
        mangohud: Some(MangoHudSpec {
            enabled: true,
            ..MangoHudSpec::default()
        }),
        gamemode: Some(true),
        sandbox: Some(SandboxSpec {
            enabled: true,
            ..SandboxSpec::default()
        }),
        ..ConfigPatch::default()
    };
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&patch),
        None,
    );
    let launch = prepare(&game, &target, cfg, &fx.ctx(None, None), None, None).unwrap();

    // Outermost wrapper is gamemoderun -> bwrap -> gamescope (--mangoapp) -> game.
    assert_eq!(launch.spec.program, "/usr/bin/gamemoderun");
    assert_eq!(launch.spec.args[0], "/usr/bin/bwrap");
    let sep = launch.spec.args.iter().position(|a| a == "--").unwrap();
    assert_eq!(launch.spec.args[sep + 1], "/usr/bin/gamescope");
    let gs_sep = launch.spec.args[sep + 2..]
        .iter()
        .position(|a| a == "--")
        .unwrap()
        + sep
        + 2;
    assert!(launch.spec.args[sep + 2..gs_sep].contains(&"--mangoapp".to_string()));
    assert_eq!(
        &launch.spec.args[gs_sep + 1..],
        &[fx.root.join("games/x/run.sh").as_str(), "--flag"]
    );
    assert!(!launch.spec.args[..sep].contains(&"--unshare-ipc".to_string()));

    // Without gamescope, MangoHud runs inside bwrap as its own wrapper.
    let patch_no_gs = ConfigPatch {
        mangohud: Some(MangoHudSpec {
            enabled: true,
            ..MangoHudSpec::default()
        }),
        gamemode: Some(true),
        sandbox: Some(SandboxSpec {
            enabled: true,
            ..SandboxSpec::default()
        }),
        ..ConfigPatch::default()
    };
    let cfg_no_gs = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&patch_no_gs),
        None,
    );
    let launch_no_gs = prepare(&game, &target, cfg_no_gs, &fx.ctx(None, None), None, None).unwrap();
    assert_eq!(launch_no_gs.spec.program, "/usr/bin/gamemoderun");
    assert_eq!(launch_no_gs.spec.args[0], "/usr/bin/bwrap");
    let sep2 = launch_no_gs
        .spec
        .args
        .iter()
        .position(|a| a == "--")
        .unwrap();
    assert_eq!(launch_no_gs.spec.args[sep2 + 1], "/usr/bin/mangohud");
    assert_eq!(
        &launch_no_gs.spec.args[sep2 + 2..],
        &[fx.root.join("games/x/run.sh").as_str(), "--flag"]
    );
}

#[test]
fn sandbox_private_xdg_runtime_dir_excludes_sabled_sock() {
    use std::os::unix::net::UnixListener;

    let mut fx = Fixture::new();
    let xdg_tmp = tempfile::Builder::new()
        .prefix("sxdg")
        .tempdir_in("/tmp")
        .unwrap();
    let xdg = Utf8PathBuf::from_path_buf(xdg_tmp.path().to_path_buf()).unwrap();
    std::fs::create_dir_all(xdg.join("pulse")).unwrap();
    let _sabled = UnixListener::bind(xdg.join("sabled.sock")).unwrap();
    let _wl = UnixListener::bind(xdg.join("wayland-0")).unwrap();
    std::fs::write(xdg.join("wayland-0.lock"), "").unwrap();
    let _pw = UnixListener::bind(xdg.join("pipewire-0")).unwrap();
    let _pulse = UnixListener::bind(xdg.join("pulse/native")).unwrap();

    fx.host.insert("XDG_RUNTIME_DIR".into(), xdg.to_string());
    fx.host.insert(
        "DBUS_SESSION_BUS_ADDRESS".into(),
        "unix:path=/tmp/dbus".into(),
    );
    fx.tools = Tools {
        bwrap: Some("/usr/bin/bwrap".into()),
        mangohud: Some("/usr/bin/mangohud".into()),
        ..Tools::default()
    };

    let (game, mut target) = fx.game(RunnerKind::LinuxNative);
    target.executable = "run.sh".into();
    target.args.clear();
    let patch = ConfigPatch {
        mangohud: Some(MangoHudSpec {
            enabled: true,
            ..MangoHudSpec::default()
        }),
        sandbox: Some(SandboxSpec {
            enabled: true,
            ..SandboxSpec::default()
        }),
        ..ConfigPatch::default()
    };
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&patch),
        None,
    );
    let launch = prepare(&game, &target, cfg, &fx.ctx(None, None), None, None).unwrap();
    let args = &launch.spec.args;

    assert!(args.windows(2).any(|w| w == ["--dir", xdg.as_str()]));
    assert!(
        args.windows(3)
            .any(|w| w == ["--chmod", "0700", xdg.as_str()])
    );
    assert!(args.windows(3).any(|w| w
        == [
            "--bind-try",
            xdg.join("wayland-0").as_str(),
            xdg.join("wayland-0").as_str()
        ]));
    assert!(args.windows(3).any(|w| {
        w == [
            "--bind-try",
            xdg.join("wayland-0.lock").as_str(),
            xdg.join("wayland-0.lock").as_str(),
        ]
    }));
    assert!(args.windows(3).any(|w| w
        == [
            "--bind-try",
            xdg.join("pipewire-0").as_str(),
            xdg.join("pipewire-0").as_str()
        ]));
    assert!(args.windows(3).any(|w| {
        w == [
            "--bind-try",
            xdg.join("pulse/native").as_str(),
            xdg.join("pulse/native").as_str(),
        ]
    }));

    let mh_conf = fx.session.join("MangoHud.conf");
    assert!(
        args.windows(3)
            .any(|w| w == ["--ro-bind", mh_conf.as_str(), mh_conf.as_str()])
    );

    // The host XDG_RUNTIME_DIR itself and sabled.sock must never be bound into the sandbox.
    assert!(!args.iter().any(|a| a.contains("sabled.sock")));
    assert!(!args.windows(3).any(|w| matches!(
        w[0].as_str(),
        "--bind" | "--ro-bind" | "--bind-try" | "--ro-bind-try"
    ) && w[1] == xdg.as_str()));
    assert!(args.contains(&"--clearenv".to_string()));
    assert!(
        !args
            .windows(2)
            .any(|w| w == ["--setenv", "DBUS_SESSION_BUS_ADDRESS"])
    );
    assert_eq!(launch.spec.env.get("DBUS_SESSION_BUS_ADDRESS"), None);
    for (var, sub) in [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_CACHE_HOME", ".cache"),
        ("XDG_STATE_HOME", ".local/state"),
    ] {
        let expected = fx.home.join(sub);
        assert!(
            args.windows(3)
                .any(|w| w == ["--setenv", var, expected.as_str()])
        );
    }
}

#[test]
fn sandbox_wine_mounts_prefix_and_wine_tmp_socket_dir() {
    let mut fx = Fixture::new();
    fx.tools.bwrap = Some("/usr/bin/bwrap".into());
    let (game, target) = fx.game(RunnerKind::Wine);
    let patch = ConfigPatch {
        sandbox: Some(SandboxSpec {
            enabled: true,
            ..SandboxSpec::default()
        }),
        ..ConfigPatch::default()
    };
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&patch),
        None,
    );
    let ctx = fx.ctx(None, None);
    let plan = plan_prefix(&game, &cfg, &ctx).unwrap().unwrap();
    let launch = prepare(&game, &target, cfg, &ctx, Some(&plan), None).unwrap();

    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let wine_root = format!("/tmp/.wine-{uid}");
    let meta = std::fs::metadata(&plan.prefix).unwrap();
    let server_dir = format!("{wine_root}/server-{:x}-{:x}", meta.dev(), meta.ino());
    assert!(
        launch
            .spec
            .args
            .windows(2)
            .any(|w| w == ["--dir", wine_root.as_str()])
    );
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--chmod", "0700", wine_root.as_str()])
    );
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--bind", server_dir.as_str(), server_dir.as_str()])
    );
    assert!(
        !launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--bind", wine_root.as_str(), wine_root.as_str()])
    );
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--bind", plan.prefix.as_str(), plan.prefix.as_str()])
    );
}

#[test]
fn sandbox_compatibility_rejects_and_falls_back_appropriately() {
    let basic = SandboxSpec {
        enabled: true,
        ..SandboxSpec::default()
    };
    let net_iso = SandboxSpec {
        enabled: true,
        isolate_network: true,
        ..SandboxSpec::default()
    };
    let x11_block = SandboxSpec {
        enabled: true,
        block_x11: true,
        ..SandboxSpec::default()
    };

    for (runner, program) in [
        (RunnerKind::Flatpak, "flatpak"),
        (RunnerKind::Steam, "/usr/bin/steam"),
        (RunnerKind::Emulator("dolphin".into()), "flatpak"),
    ] {
        // Explicit per-game sandbox/Lockout on Steam/Flatpak must still error.
        assert!(matches!(
            sandbox::check_compatibility(&runner, program, &basic, ConfigSource::Game),
            Err(SableError::Unsupported { .. })
        ));
        assert!(matches!(
            sandbox::check_compatibility(&runner, program, &net_iso, ConfigSource::Game),
            Err(SableError::Unsupported { .. })
        ));
        // Inherited global/runner config (even Lockout) bypasses with a warning (#16).
        assert_eq!(
            sandbox::check_compatibility(&runner, program, &net_iso, ConfigSource::Global).unwrap(),
            SandboxMode::Bypass
        );
        assert_eq!(
            sandbox::check_compatibility(&runner, program, &x11_block, ConfigSource::Global)
                .unwrap(),
            SandboxMode::Bypass
        );
        assert_eq!(
            sandbox::check_compatibility(
                &runner,
                program,
                &SandboxSpec::lockout(),
                ConfigSource::Global
            )
            .unwrap(),
            SandboxMode::Bypass
        );
    }

    // When nested bwrap works, Proton uses bwrap.
    assert_eq!(
        sandbox::check_compatibility(
            &RunnerKind::ProtonUmu,
            "umu-run",
            &basic,
            ConfigSource::Global
        )
        .unwrap(),
        SandboxMode::Bwrap
    );
    assert_eq!(
        sandbox::check_compatibility(
            &RunnerKind::ProtonUmu,
            "/opt/umu/umu-run",
            &SandboxSpec::lockout(),
            ConfigSource::Game
        )
        .unwrap(),
        SandboxMode::Bwrap
    );
    // When AppArmor/kernel blocks nested bwrap (Ubuntu 25.04+/26.04, Pop!_OS 26.04),
    // Proton still uses SandboxMode::Bwrap via single-level ProtonDirectEngine.
    assert_eq!(
        sandbox::check_compatibility_with_nested(
            &RunnerKind::ProtonUmu,
            "umu-run",
            &basic,
            ConfigSource::Global,
            false
        )
        .unwrap(),
        SandboxMode::Bwrap
    );
    assert_eq!(
        sandbox::check_compatibility_with_nested(
            &RunnerKind::ProtonUmu,
            "umu-run",
            &SandboxSpec::lockout(),
            ConfigSource::Game,
            false,
        )
        .unwrap(),
        SandboxMode::Bwrap
    );
    assert_eq!(
        sandbox::check_compatibility(
            &RunnerKind::Flatpak,
            "flatpak",
            &basic,
            ConfigSource::Global
        )
        .unwrap(),
        SandboxMode::Bypass
    );
    assert_eq!(
        sandbox::check_compatibility(&RunnerKind::Steam, "steam", &basic, ConfigSource::Global)
            .unwrap(),
        SandboxMode::Bypass
    );
    assert_eq!(
        sandbox::check_compatibility(
            &RunnerKind::Emulator("dolphin".into()),
            "/usr/bin/dolphin-emu",
            &basic,
            ConfigSource::Game
        )
        .unwrap(),
        SandboxMode::Bwrap
    );
}

#[test]
fn real_bwrap_isolates_home_and_hides_host_secrets() {
    let Some(bwrap) = sable_wine::which("bwrap") else {
        return;
    };
    if sandbox::probe_bwrap(&bwrap).is_err() {
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    let host_home = root.join("host_home");
    let sandbox_home = root.join("sandbox_home");
    let game_dir = root.join("game");
    let xdg_dir = root.join("xdg");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&game_dir).unwrap();
    std::fs::create_dir_all(&xdg_dir).unwrap();
    std::fs::write(host_home.join("secret.txt"), "top-secret").unwrap();
    std::fs::write(xdg_dir.join("sabled.sock"), "daemon-sock").unwrap();

    let host_env = BTreeMap::from([
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("XDG_RUNTIME_DIR".into(), xdg_dir.to_string()),
    ]);
    let mut base = ResolvedLaunchSpec::new("/bin/sh", &game_dir)
        .arg("-c")
        .arg("test ! -e \"$HOME/secret.txt\" && test ! -e \"$XDG_RUNTIME_DIR/sabled.sock\" && touch \"$HOME/sandbox_ok\"");
    base.set_env("PATH", "/usr/bin:/bin");
    base.set_env("XDG_RUNTIME_DIR", xdg_dir.as_str());

    let sandbox = SandboxSpec {
        enabled: true,
        isolate_home: true,
        isolate_network: true,
        ..SandboxSpec::default()
    };
    let ctx = SandboxMountContext {
        host_home: &host_home,
        sandbox_home: Some(&sandbox_home),
        host_env: &host_env,
        install_dir: Some(&game_dir),
        working_dir: &game_dir,
        executable: Utf8Path::new("/bin/sh"),
        prefix: None,
        runtime_dir: None,
        umu_folders: None,
        save_paths: &[],
        mangohud_conf: None,
        ntsync: false,
        allow_audio: true,
        reaper: None,
    };

    let wrapped = sandbox::wrap_with_bwrap(&bwrap, base, &sandbox, &ctx).unwrap();
    let mut cmd = std::process::Command::new(&wrapped.program);
    cmd.args(&wrapped.args).env_clear();
    for (k, v) in &wrapped.env {
        if let Some(val) = v {
            cmd.env(k, val);
        }
    }
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "bwrap exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(sandbox_home.join("sandbox_ok").exists());
    assert!(!host_home.join("sandbox_ok").exists());
}

#[test]
fn sandbox_read_only_game_dir_and_save_paths_and_missing_bwrap() {
    let mut fx = Fixture::new();
    std::fs::create_dir_all(fx.root.join("games/x/saves")).unwrap();
    let (game, mut target) = fx.game(RunnerKind::LinuxNative);
    target.executable = "run.sh".into();
    target.args.clear();

    let patch = ConfigPatch {
        sandbox: Some(SandboxSpec {
            enabled: true,
            read_only_game_dir: true,
            isolate_network: true,
            ..SandboxSpec::default()
        }),
        save_paths: Some(vec!["$GAMEDIR/saves".into()]),
        ..ConfigPatch::default()
    };
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&patch),
        None,
    );

    // Missing bwrap surfaces as RuntimeMissing.
    let err = prepare(&game, &target, cfg.clone(), &fx.ctx(None, None), None, None).unwrap_err();
    assert_eq!(
        err,
        SableError::RuntimeMissing {
            runtime: "bwrap (bubblewrap)".into()
        }
    );

    fx.tools.bwrap = Some("/usr/bin/bwrap".into());
    let launch = prepare(&game, &target, cfg, &fx.ctx(None, None), None, None).unwrap();
    let game_dir = fx.root.join("games/x");
    let saves_dir = game_dir.join("saves");
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--ro-bind", game_dir.as_str(), game_dir.as_str()])
    );
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--bind", saves_dir.as_str(), saves_dir.as_str()])
    );
    assert!(launch.spec.args.contains(&"--unshare-net".to_string()));
}

#[test]
fn sandbox_proton_global_falls_back_to_default_sandbox_home() {
    let mut fx = Fixture::new();
    fx.tools.bwrap = Some("/usr/bin/bwrap".into());
    let (game, target) = fx.game(RunnerKind::ProtonUmu);
    let global = ConfigPatch {
        sandbox: Some(SandboxSpec {
            enabled: true,
            ..SandboxSpec::default()
        }),
        ..ConfigPatch::default()
    };
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        Some(&global),
        None,
        None,
        None,
    );
    let umu = fx.root.join("umu/umu-run");
    let ctx = fx.ctx(Some(&umu), None);
    let plan = plan_prefix(&game, &cfg, &ctx).unwrap().unwrap();
    let launch = prepare(&game, &target, cfg, &ctx, Some(&plan), None).unwrap();

    let expected_home = fx.data.join("sandboxes/x-game");
    assert_eq!(launch.spec.program, "/usr/bin/bwrap");
    assert!(launch.spec.args.contains(&umu.to_string()));
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--bind", expected_home.as_str(), fx.home.as_str()])
    );
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--setenv", "UMU_FOLDERS_PATH", fx.data.join("umu").as_str()])
    );
}

#[test]
fn doctor_reports_bwrap_check() {
    let checks = sable_runners::doctor::checks(&[], None, &Ok(Vec::new()));
    let bwrap = checks.iter().find(|c| c.id == "bwrap").unwrap();
    assert_eq!(bwrap.title, "Bubblewrap sandbox");
    if bwrap.status == sable_ipc::CheckStatus::Pass {
        assert!(checks.iter().any(|c| c.id == "bwrap-nested"));
    }
    assert!(!checks.iter().any(|c| c.id == "landlock"));
}

#[test]
fn sandbox_normalize_and_symlink_safe_save_paths() {
    assert_eq!(
        sandbox::normalize_path(Utf8Path::new("/a/b/../c/./d")),
        "/a/c/d"
    );
    assert_eq!(sandbox::normalize_path(Utf8Path::new("/../usr")), "/usr");
    assert_eq!(sandbox::normalize_path(Utf8Path::new("../a/../b")), "../b");

    let fx = Fixture::new();
    let game_dir = fx.root.join("games/x");
    let sandbox_home = fx.root.join("sandbox");
    let secret_dir = fx.root.join("secret");
    std::fs::create_dir_all(&sandbox_home).unwrap();
    std::fs::create_dir_all(&secret_dir).unwrap();
    std::os::unix::fs::symlink(&secret_dir, game_dir.join("sym_saves")).unwrap();
    std::os::unix::fs::symlink(&secret_dir, sandbox_home.join("sym_home_saves")).unwrap();

    assert!(sandbox::is_safe_under_roots(
        &game_dir.join("new_saves/slot1"),
        &[&game_dir, &sandbox_home]
    ));
    assert!(!sandbox::is_safe_under_roots(
        &game_dir.join("sym_saves"),
        &[&game_dir, &sandbox_home]
    ));
    assert!(!sandbox::is_safe_under_roots(
        &game_dir.join("sym_saves/nested"),
        &[&game_dir, &sandbox_home]
    ));
    assert!(!sandbox::is_safe_under_roots(
        &game_dir.join("../../secret"),
        &[&game_dir, &sandbox_home]
    ));

    let save_paths = vec![
        "$GAMEDIR/new_saves".to_string(),
        "$GAMEDIR/missing.sav".to_string(),
        "$GAMEDIR".to_string(),
        "$GAMEDIR/sym_saves".to_string(),
        "$GAMEDIR/../../secret".to_string(),
        "$HOME/sym_home_saves".to_string(),
    ];
    let spec = ResolvedLaunchSpec::new(game_dir.join("run.sh").as_str(), &game_dir);
    let sandbox_cfg = SandboxSpec {
        enabled: true,
        isolate_home: true,
        read_only_game_dir: true,
        ..SandboxSpec::default()
    };
    let ctx = SandboxMountContext {
        host_home: &fx.home,
        sandbox_home: Some(&sandbox_home),
        host_env: &fx.host,
        install_dir: Some(&game_dir),
        working_dir: &game_dir,
        executable: &game_dir.join("run.sh"),
        prefix: None,
        runtime_dir: None,
        umu_folders: None,
        save_paths: &save_paths,
        mangohud_conf: None,
        ntsync: false,
        allow_audio: true,
        reaper: None,
    };
    let wrapped =
        sandbox::wrap_with_bwrap(Utf8Path::new("/usr/bin/bwrap"), spec, &sandbox_cfg, &ctx)
            .unwrap();

    let created_saves = game_dir.join("new_saves");
    assert!(created_saves.is_dir());
    assert!(!game_dir.join("missing.sav").exists());
    assert!(
        wrapped
            .args
            .windows(3)
            .any(|w| w == ["--bind", created_saves.as_str(), created_saves.as_str()])
    );
    assert!(
        !wrapped
            .args
            .windows(3)
            .any(|w| w == ["--bind", game_dir.as_str(), game_dir.as_str()])
    );
    assert!(
        !wrapped.args.iter().any(|a| a.contains("sym_saves")
            || a.contains("sym_home_saves")
            || a.contains("secret"))
    );
}

#[test]
fn sandbox_isolate_home_protects_against_home_and_ancestors() {
    let fx = Fixture::new();
    let sandbox_home = fx.root.join("sandbox");
    let sandbox_cfg = SandboxSpec {
        enabled: true,
        isolate_home: true,
        ..SandboxSpec::default()
    };

    // install_dir == host_home or ancestor is rejected.
    for bad_install in [fx.home.clone(), fx.root.clone()] {
        let spec = ResolvedLaunchSpec::new(fx.home.join("game.sh").as_str(), &fx.home);
        let ctx = SandboxMountContext {
            host_home: &fx.home,
            sandbox_home: Some(&sandbox_home),
            host_env: &fx.host,
            install_dir: Some(&bad_install),
            working_dir: &fx.home,
            executable: &fx.home.join("game.sh"),
            prefix: None,
            runtime_dir: None,
            umu_folders: None,
            save_paths: &[],
            mangohud_conf: None,
            ntsync: false,
            allow_audio: true,
            reaper: None,
        };
        assert!(matches!(
            sandbox::wrap_with_bwrap(Utf8Path::new("/usr/bin/bwrap"), spec, &sandbox_cfg, &ctx),
            Err(SableError::InvalidInput { .. })
        ));
    }

    // working_dir == host_home and exe directly in host_home: only exe file is ro-bound, chdir is host_home.
    let home_exe = fx.home.join("direct.sh");
    std::fs::write(&home_exe, "#!/bin/sh\n").unwrap();
    let spec = ResolvedLaunchSpec::new(home_exe.as_str(), &fx.root);
    let ctx = SandboxMountContext {
        host_home: &fx.home,
        sandbox_home: Some(&sandbox_home),
        host_env: &fx.host,
        install_dir: None,
        working_dir: &fx.root,
        executable: &home_exe,
        prefix: None,
        runtime_dir: None,
        umu_folders: None,
        save_paths: &[],
        mangohud_conf: None,
        ntsync: false,
        allow_audio: true,
        reaper: None,
    };
    let wrapped =
        sandbox::wrap_with_bwrap(Utf8Path::new("/usr/bin/bwrap"), spec, &sandbox_cfg, &ctx)
            .unwrap();
    assert!(
        !wrapped
            .args
            .windows(3)
            .any(|w| w == ["--bind", fx.root.as_str(), fx.root.as_str()])
    );
    assert!(
        !wrapped
            .args
            .windows(3)
            .any(|w| w == ["--ro-bind", fx.home.as_str(), fx.home.as_str()])
    );
    assert!(
        wrapped
            .args
            .windows(3)
            .any(|w| w == ["--ro-bind", home_exe.as_str(), home_exe.as_str()])
    );
    assert!(
        wrapped
            .args
            .windows(2)
            .any(|w| w == ["--chdir", fx.home.as_str()])
    );
}

#[test]
fn real_bwrap_xauthority_not_shadowed_and_save_symlink_rejected() {
    let Some(bwrap) = sable_wine::which("bwrap") else {
        return;
    };
    if sandbox::probe_bwrap(&bwrap).is_err() {
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    let host_home = root.join("host_home");
    let sandbox_home = root.join("sandbox_home");
    let game_dir = root.join("game");
    let xdg_dir = root.join("xdg");
    let escape_dir = root.join("escape_target");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&game_dir).unwrap();
    std::fs::create_dir_all(&xdg_dir).unwrap();
    std::fs::create_dir_all(&escape_dir).unwrap();
    std::fs::write(host_home.join(".Xauthority"), "xauth-cookie-ok").unwrap();
    std::fs::write(escape_dir.join("pwned.txt"), "host-secret").unwrap();
    std::os::unix::fs::symlink(&escape_dir, game_dir.join("sym_saves")).unwrap();

    let host_env = BTreeMap::from([
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("DISPLAY".into(), ":0".into()),
        ("XDG_RUNTIME_DIR".into(), xdg_dir.to_string()),
    ]);
    let save_paths = vec!["$GAMEDIR/sym_saves".to_string()];
    let mut base = ResolvedLaunchSpec::new("/bin/sh", &game_dir)
        .arg("-c")
        .arg(format!(
            "test \"$(cat \"$XAUTHORITY\")\" = 'xauth-cookie-ok' && test ! -e '{}/pwned.txt'",
            game_dir.join("sym_saves")
        ));
    base.set_env("PATH", "/usr/bin:/bin");
    base.set_env("DISPLAY", ":0");
    base.set_env("XDG_RUNTIME_DIR", xdg_dir.as_str());

    let sandbox = SandboxSpec {
        enabled: true,
        isolate_home: true,
        isolate_network: true,
        read_only_game_dir: true,
        ..SandboxSpec::default()
    };
    let ctx = SandboxMountContext {
        host_home: &host_home,
        sandbox_home: Some(&sandbox_home),
        host_env: &host_env,
        install_dir: Some(&game_dir),
        working_dir: &game_dir,
        executable: Utf8Path::new("/bin/sh"),
        prefix: None,
        runtime_dir: None,
        umu_folders: None,
        save_paths: &save_paths,
        mangohud_conf: None,
        ntsync: false,
        allow_audio: true,
        reaper: None,
    };

    let wrapped = sandbox::wrap_with_bwrap(&bwrap, base, &sandbox, &ctx).unwrap();
    let expected_xauth = xdg_dir.join("sable-xauth");
    assert!(
        wrapped
            .args
            .windows(3)
            .any(|w| w == ["--setenv", "XAUTHORITY", expected_xauth.as_str()])
    );

    let mut cmd = std::process::Command::new(&wrapped.program);
    cmd.args(&wrapped.args).env_clear();
    for (k, v) in &wrapped.env {
        if let Some(val) = v {
            cmd.env(k, val);
        }
    }
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "bwrap exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn sandbox_mounts_opt_non_usr_programs_and_appimages() {
    let fx = Fixture::new();
    let sandbox_home = fx.root.join("sandbox");
    let custom_bin_dir = fx.root.join("custom/bin");
    let target_dir = fx.root.join("target_store");
    std::fs::create_dir_all(&custom_bin_dir).unwrap();
    std::fs::create_dir_all(&target_dir).unwrap();
    let real_bin = target_dir.join("emu.AppImage");
    std::fs::write(&real_bin, "").unwrap();
    let link_bin = custom_bin_dir.join("my-emu");
    std::os::unix::fs::symlink(&real_bin, &link_bin).unwrap();

    let spec = ResolvedLaunchSpec::new(link_bin.as_str(), fx.root.join("games/x"));
    let sandbox_cfg = SandboxSpec {
        enabled: true,
        isolate_home: true,
        ..SandboxSpec::default()
    };
    let ctx = SandboxMountContext {
        host_home: &fx.home,
        sandbox_home: Some(&sandbox_home),
        host_env: &fx.host,
        install_dir: Some(&fx.root.join("games/x")),
        working_dir: &fx.root.join("games/x"),
        executable: &fx.root.join("games/x/run.sh"),
        prefix: None,
        runtime_dir: None,
        umu_folders: None,
        save_paths: &[],
        mangohud_conf: None,
        ntsync: false,
        allow_audio: true,
        reaper: None,
    };
    let wrapped =
        sandbox::wrap_with_bwrap(Utf8Path::new("/usr/bin/bwrap"), spec, &sandbox_cfg, &ctx)
            .unwrap();
    assert!(
        wrapped
            .args
            .windows(3)
            .any(|w| w == ["--ro-bind-try", "/opt", "/opt"])
    );
    assert!(
        wrapped
            .args
            .windows(3)
            .any(|w| w == ["--ro-bind", link_bin.as_str(), link_bin.as_str()])
    );
    assert!(
        wrapped
            .args
            .windows(3)
            .any(|w| w == ["--ro-bind", real_bin.as_str(), real_bin.as_str()])
    );
    assert!(
        wrapped
            .args
            .windows(3)
            .any(|w| w == ["--setenv", "APPIMAGE_EXTRACT_AND_RUN", "1"])
    );
}

#[test]
fn resolve_sandbox_home_global_isolation_and_prepare_tool_sandboxing() {
    let mut fx = Fixture::new();
    fx.tools.bwrap = Some("/usr/bin/bwrap".into());
    let global_sb_home = fx.root.join("global_sb");
    let game_sb_home = fx.root.join("game_sb");

    // Global sandbox_home appends slug; game-level uses exact path; None uses default.
    let global_cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        Some(&ConfigPatch {
            sandbox_home: Some(global_sb_home.clone()),
            ..ConfigPatch::default()
        }),
        None,
        None,
        None,
    );
    assert_eq!(
        resolve_sandbox_home(&global_cfg, &fx.data, "my-game"),
        global_sb_home.join("my-game")
    );
    let game_cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        Some(&ConfigPatch {
            sandbox_home: Some(global_sb_home.clone()),
            ..ConfigPatch::default()
        }),
        None,
        Some(&ConfigPatch {
            sandbox_home: Some(game_sb_home.clone()),
            ..ConfigPatch::default()
        }),
        None,
    );
    assert_eq!(
        resolve_sandbox_home(&game_cfg, &fx.data, "my-game"),
        game_sb_home
    );
    let default_cfg = resolve_config(&ConfigPatch::builtin_defaults(), None, None, None, None);
    assert_eq!(
        resolve_sandbox_home(&default_cfg, &fx.data, "my-game"),
        fx.data.join("sandboxes/my-game")
    );

    // Upgrading from 0.1.2: global or runner `sandbox_home` with no Bubblewrap `sandbox`
    // policy configured must continue to redirect HOME directly so saves are not lost.
    let (mut native, mut native_target) = fx.game(RunnerKind::LinuxNative);
    native.runner_kind = RunnerKind::LinuxNative;
    native_target.executable = "run.sh".into();
    let native_launch = prepare(
        &native,
        &native_target,
        global_cfg.clone(),
        &fx.ctx(None, None),
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        native_launch
            .spec
            .env
            .get("HOME")
            .and_then(Option::as_deref),
        Some(global_sb_home.as_str())
    );
    assert_eq!(
        native_launch.effective_home.as_deref(),
        Some(global_sb_home.as_path())
    );

    // Runner-level sandbox_home without a sandbox policy is also honored (0.1.2 behavior).
    let runner_sb_home = fx.root.join("runner-home");
    let runner_cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        Some(&ConfigPatch {
            sandbox_home: Some(runner_sb_home.clone()),
            ..ConfigPatch::default()
        }),
        None,
        None,
    );
    let runner_launch = prepare(
        &native,
        &native_target,
        runner_cfg,
        &fx.ctx(None, None),
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        runner_launch
            .spec
            .env
            .get("HOME")
            .and_then(Option::as_deref),
        Some(runner_sb_home.as_str())
    );

    // Explicitly disabling the Bubblewrap sandbox policy prevents global sandbox_home from
    // redirecting HOME for non-sandboxed games.
    let global_disabled_sb = resolve_config(
        &ConfigPatch::builtin_defaults(),
        Some(&ConfigPatch {
            sandbox: Some(SandboxSpec {
                enabled: false,
                ..SandboxSpec::default()
            }),
            sandbox_home: Some(global_sb_home.clone()),
            ..ConfigPatch::default()
        }),
        None,
        None,
        None,
    );
    let disabled_launch = prepare(
        &native,
        &native_target,
        global_disabled_sb,
        &fx.ctx(None, None),
        None,
        None,
    )
    .unwrap();
    assert!(!disabled_launch.spec.env.contains_key("HOME"));
    assert!(disabled_launch.effective_home.is_none());

    let (flatpak_game, mut flat_target) = fx.game(RunnerKind::Flatpak);
    flat_target.executable = "com.example.App".into();
    let global_sb_and_home = resolve_config(
        &ConfigPatch::builtin_defaults(),
        Some(&ConfigPatch {
            sandbox: Some(SandboxSpec {
                enabled: true,
                ..SandboxSpec::default()
            }),
            sandbox_home: Some(global_sb_home.clone()),
            ..ConfigPatch::default()
        }),
        None,
        None,
        None,
    );
    let flat_launch = prepare(
        &flatpak_game,
        &flat_target,
        global_sb_and_home.clone(),
        &fx.ctx(None, None),
        None,
        None,
    )
    .unwrap();
    assert!(!flat_launch.spec.env.contains_key("HOME"));

    // prepare_tool under Wine with sandbox enabled wraps with bwrap (and errors when bwrap missing).
    let (wine_game, _) = fx.game(RunnerKind::Wine);
    let wine_plan = plan_prefix(&wine_game, &global_sb_and_home, &fx.ctx(None, None))
        .unwrap()
        .unwrap();
    let tool_launch = prepare_tool(
        &wine_game,
        &WineTool::Winecfg,
        global_sb_and_home.clone(),
        &fx.ctx(None, None),
        &wine_plan,
        PrefixVerb::RunInPrefix,
    )
    .unwrap();
    assert_eq!(tool_launch.spec.program, "/usr/bin/bwrap");
    assert!(tool_launch.spec.args.windows(3).any(|w| w
        == [
            "--bind",
            global_sb_home.join("x-game").as_str(),
            fx.home.as_str()
        ]));

    fx.tools.bwrap = None;
    assert!(matches!(
        prepare_tool(
            &wine_game,
            &WineTool::Regedit,
            global_sb_and_home.clone(),
            &fx.ctx(None, None),
            &wine_plan,
            PrefixVerb::RunInPrefix,
        ),
        Err(SableError::RuntimeMissing { .. })
    ));

    // prepare_tool under ProtonUmu with inherited global sandbox wraps umu-run in bwrap + UMU_FOLDERS_PATH.
    fx.tools.bwrap = Some("/usr/bin/bwrap".into());
    let (proton_game, _) = fx.game(RunnerKind::ProtonUmu);
    let umu = fx.root.join("umu/umu-run");
    let proton_ctx = fx.ctx(Some(&umu), None);
    let proton_plan = plan_prefix(&proton_game, &global_sb_and_home, &proton_ctx)
        .unwrap()
        .unwrap();
    let proton_tool = prepare_tool(
        &proton_game,
        &WineTool::Console,
        global_sb_and_home,
        &proton_ctx,
        &proton_plan,
        PrefixVerb::RunInPrefix,
    )
    .unwrap();
    assert_eq!(proton_tool.spec.program, "/usr/bin/bwrap");
    assert!(proton_tool.spec.args.contains(&umu.to_string()));
    assert_eq!(
        proton_tool.effective_home.as_deref(),
        Some(global_sb_home.join("x-game").as_path())
    );
    assert!(proton_tool.spec.env.is_empty());
    assert!(
        proton_tool
            .spec
            .args
            .windows(3)
            .any(|w| { w == ["--setenv", "UMU_FOLDERS_PATH", fx.data.join("umu").as_str(),] })
    );
    assert!(
        proton_tool
            .spec
            .args
            .windows(2)
            .any(|w| w == ["--tmpfs", fx.data.join("umu").as_str()])
    );
}

#[test]
fn sandbox_hardening_x11_home_order_nested_mounts_reaper_and_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    let host_home = root.join("host_home");
    let sandbox_home = root.join("sandbox_home");
    let xdg_inside_home = host_home.join(".run");
    let xauth = host_home.join(".Xauthority");
    let pulse_cookie = host_home.join(".config/pulse/cookie");
    let install_dir = root.join("game");
    let nested_prefix = install_dir.join("prefix");
    let reaper = root.join("bin/sable-shim");
    std::fs::create_dir_all(&xdg_inside_home).unwrap();
    std::fs::create_dir_all(pulse_cookie.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&nested_prefix).unwrap();
    std::fs::create_dir_all(reaper.parent().unwrap()).unwrap();
    std::fs::write(&xauth, b"cookie").unwrap();
    std::fs::write(&pulse_cookie, b"pulse").unwrap();
    std::fs::write(&reaper, b"shim").unwrap();

    let host_env = BTreeMap::from([
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("DISPLAY".into(), ":2.0".into()),
        ("XDG_RUNTIME_DIR".into(), xdg_inside_home.to_string()),
        ("XAUTHORITY".into(), xauth.to_string()),
        ("PULSE_COOKIE".into(), pulse_cookie.to_string()),
    ]);
    let mut base = ResolvedLaunchSpec::new("/bin/true", &install_dir);
    base.set_env("DISPLAY", ":2.0");
    base.set_env("XDG_RUNTIME_DIR", xdg_inside_home.as_str());
    base.set_env("XAUTHORITY", xauth.as_str());
    base.set_env("PULSE_COOKIE", pulse_cookie.as_str());

    let sb = SandboxSpec {
        enabled: true,
        isolate_home: true,
        read_only_game_dir: true,
        extra_rw_binds: vec![
            Utf8PathBuf::from("/proc"),
            Utf8PathBuf::from("/tmp"),
            nested_prefix.clone(),
        ],
        ..SandboxSpec::default()
    };
    let wrapped = sandbox::wrap_with_bwrap(
        Utf8Path::new("/usr/bin/bwrap"),
        base.clone(),
        &sb,
        &SandboxMountContext {
            host_home: &host_home,
            sandbox_home: Some(&sandbox_home),
            host_env: &host_env,
            install_dir: Some(&install_dir),
            working_dir: &install_dir,
            executable: Utf8Path::new("/bin/true"),
            prefix: Some(&nested_prefix),
            runtime_dir: None,
            umu_folders: None,
            save_paths: &[],
            mangohud_conf: None,
            ntsync: false,
            allow_audio: true,
            reaper: Some(&reaper),
        },
    )
    .unwrap();

    let args = &wrapped.args;
    let find_seq = |needle: &[&str]| args.windows(needle.len()).position(|w| w == needle);

    // X11 never binds the host /tmp/.X11-unix directory, and skips non-existent/non-socket X displays.
    assert!(find_seq(&["--bind", "/tmp/.X11-unix", "/tmp/.X11-unix"]).is_none());
    assert!(find_seq(&["--ro-bind", "/tmp/.X11-unix", "/tmp/.X11-unix"]).is_none());
    assert!(find_seq(&["--ro-bind-try", "/tmp/.X11-unix/X2", "/tmp/.X11-unix/X2"]).is_none());

    // Isolated home is mounted BEFORE XDG_RUNTIME_DIR (using --tmpfs inside $HOME), XAUTHORITY, and PULSE_COOKIE.
    let xauth_dst = format!("{xdg_inside_home}/sable-xauth");
    let pulse_dst = format!("{xdg_inside_home}/sable-pulse-cookie");
    let home_pos = find_seq(&["--bind", sandbox_home.as_str(), host_home.as_str()]).unwrap();
    let xdg_pos = find_seq(&["--tmpfs", xdg_inside_home.as_str()]).unwrap();
    let xauth_pos = find_seq(&["--ro-bind-try", xauth.as_str(), xauth_dst.as_str()]).unwrap();
    let pulse_pos =
        find_seq(&["--ro-bind-try", pulse_cookie.as_str(), pulse_dst.as_str()]).unwrap();
    assert!(home_pos < xdg_pos);
    assert!(xdg_pos < xauth_pos);
    assert!(xdg_pos < pulse_pos);
    assert!(find_seq(&["--setenv", "XAUTHORITY", xauth_dst.as_str()]).is_some());
    assert!(find_seq(&["--setenv", "PULSE_COOKIE", pulse_dst.as_str()]).is_some());

    // Shallowest-to-deepest mount order: RO install_dir comes before nested RW prefix.
    let ro_game_pos = find_seq(&["--ro-bind", install_dir.as_str(), install_dir.as_str()]).unwrap();
    let rw_prefix_pos =
        find_seq(&["--bind", nested_prefix.as_str(), nested_prefix.as_str()]).unwrap();
    assert!(ro_game_pos < rw_prefix_pos);

    // Virtual/tmp roots are never bind-mounted from extra_rw_binds.
    assert!(find_seq(&["--bind", "/proc", "/proc"]).is_none());
    assert!(find_seq(&["--bind", "/tmp", "/tmp"]).is_none());

    // In-sandbox reaper is RO-bound and wraps the inner command after `--`.
    assert!(find_seq(&["--ro-bind", reaper.as_str(), reaper.as_str()]).is_some());
    let sep = args.iter().position(|a| a == "--").unwrap();
    assert_eq!(
        &args[sep + 1..sep + 5],
        &[reaper.as_str(), "--reap", "--", "/bin/true"]
    );

    // Unconditional rejection of install_dir == "/" and relative extra binds.
    let root_err = sandbox::wrap_with_bwrap(
        Utf8Path::new("/usr/bin/bwrap"),
        base.clone(),
        &SandboxSpec {
            enabled: true,
            ..SandboxSpec::default()
        },
        &SandboxMountContext {
            host_home: &host_home,
            sandbox_home: Some(&sandbox_home),
            host_env: &host_env,
            install_dir: Some(Utf8Path::new("/")),
            working_dir: &install_dir,
            executable: Utf8Path::new("/bin/true"),
            prefix: None,
            runtime_dir: None,
            umu_folders: None,
            save_paths: &[],
            mangohud_conf: None,
            ntsync: false,
            allow_audio: true,
            reaper: None,
        },
    );
    assert!(matches!(root_err, Err(SableError::InvalidInput { .. })));

    let rel_err = sandbox::wrap_with_bwrap(
        Utf8Path::new("/usr/bin/bwrap"),
        base,
        &SandboxSpec {
            enabled: true,
            extra_rw_binds: vec![Utf8PathBuf::from("relative/path")],
            ..SandboxSpec::default()
        },
        &SandboxMountContext {
            host_home: &host_home,
            sandbox_home: Some(&sandbox_home),
            host_env: &host_env,
            install_dir: Some(&install_dir),
            working_dir: &install_dir,
            executable: Utf8Path::new("/bin/true"),
            prefix: None,
            runtime_dir: None,
            umu_folders: None,
            save_paths: &[],
            mangohud_conf: None,
            ntsync: false,
            allow_audio: true,
            reaper: None,
        },
    );
    assert!(matches!(rel_err, Err(SableError::InvalidInput { .. })));
}

#[test]
fn sandbox_save_file_allows_atomic_rename_without_ebusy() {
    let Some(bwrap) = sable_wine::which("bwrap") else {
        return;
    };
    let probe = std::process::Command::new(bwrap.as_str())
        .args(["--ro-bind", "/", "/", "--unshare-pid", "--", "/bin/true"])
        .status();
    if !probe.is_ok_and(|s| s.success()) {
        return;
    }

    let fx = Fixture::new();
    let game_dir = fx.root.join("games/save-test");
    let game_saves = game_dir.join("saves");
    let sandbox_home = fx.root.join("sandbox-home");
    let home_saves = sandbox_home.join(".local/share/save-test");
    std::fs::create_dir_all(&game_saves).unwrap();
    std::fs::create_dir_all(&home_saves).unwrap();

    let home_slot = home_saves.join("slot.sav");
    let game_slot = game_saves.join("slot.sav");
    std::fs::write(&home_slot, "old-home").unwrap();
    std::fs::write(&game_slot, "old-game").unwrap();

    let script = game_dir.join("save.sh");
    let home_slot_in_sandbox = fx.home.join(".local/share/save-test/slot.sav");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nset -eu\n\
             printf new-home > '{home}.tmp' && mv '{home}.tmp' '{home}'\n\
             printf new-game > '{game}.tmp' && mv '{game}.tmp' '{game}'\n\
             if touch '{ro}' 2>/dev/null; then exit 42; fi\n",
            home = home_slot_in_sandbox,
            game = game_slot,
            ro = game_dir.join("should-be-ro"),
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let save_paths = vec![
        "$HOME/.local/share/save-test/slot.sav".to_string(),
        "$GAMEDIR/saves/slot.sav".to_string(),
    ];
    let spec = ResolvedLaunchSpec::new(script.as_str(), &game_dir);
    let sandbox_cfg = SandboxSpec {
        enabled: true,
        isolate_home: true,
        read_only_game_dir: true,
        ..SandboxSpec::default()
    };
    let ctx = SandboxMountContext {
        host_home: &fx.home,
        sandbox_home: Some(&sandbox_home),
        host_env: &fx.host,
        install_dir: Some(&game_dir),
        working_dir: &game_dir,
        executable: &script,
        prefix: None,
        runtime_dir: None,
        umu_folders: None,
        save_paths: &save_paths,
        mangohud_conf: None,
        ntsync: false,
        allow_audio: true,
        reaper: None,
    };
    let wrapped = sandbox::wrap_with_bwrap(&bwrap, spec, &sandbox_cfg, &ctx).unwrap();

    // Neither save file may be individually file-bind-mounted.
    assert!(
        !wrapped.args.iter().any(|a| a.ends_with("slot.sav")),
        "individual save file must not be bind-mounted: {:?}",
        wrapped.args
    );
    // Parent directory under read-only game dir must be bound RW.
    assert!(
        wrapped
            .args
            .windows(3)
            .any(|w| w == ["--bind", game_saves.as_str(), game_saves.as_str()])
    );

    let mut cmd = std::process::Command::new(&wrapped.program);
    cmd.args(&wrapped.args).current_dir(&wrapped.working_dir);
    for (k, v) in &wrapped.env {
        match v {
            Some(val) => {
                cmd.env(k, val);
            }
            None => {
                cmd.env_remove(k);
            }
        }
    }
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "bwrap save failed ({:?}): stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_to_string(&home_slot).unwrap(), "new-home");
    assert_eq!(std::fs::read_to_string(&game_slot).unwrap(), "new-game");
    assert!(!game_dir.join("should-be-ro").exists());
}

#[test]
fn wine_and_proton_default_dxvk_vkd3d_logging_and_respect_overrides() {
    let mut fx = Fixture::new();
    let umu = fx.root.join("umu/umu-run");
    let (proton_game, proton_target) = fx.game(RunnerKind::ProtonUmu);
    let defaults = resolve_config(&ConfigPatch::builtin_defaults(), None, None, None, None);
    let plan = plan_prefix(&proton_game, &defaults, &fx.ctx(Some(&umu), None))
        .unwrap()
        .unwrap();

    // Default Proton launch gets stderr-only DXVK/vkd3d warnings.
    let launch = prepare(
        &proton_game,
        &proton_target,
        defaults.clone(),
        &fx.ctx(Some(&umu), None),
        Some(&plan),
        None,
    )
    .unwrap();
    assert_eq!(
        launch
            .spec
            .env
            .get("DXVK_LOG_LEVEL")
            .and_then(Option::as_deref),
        Some("warn")
    );
    assert_eq!(
        launch
            .spec
            .env
            .get("DXVK_LOG_PATH")
            .and_then(Option::as_deref),
        Some("none")
    );
    assert_eq!(
        launch
            .spec
            .env
            .get("VKD3D_DEBUG")
            .and_then(Option::as_deref),
        Some("warn")
    );

    // Explicit Set, explicit Unset, and host_env overrides all take precedence over defaults.
    fx.host.insert("DXVK_LOG_LEVEL".into(), "info".into());
    let mut game_patch = ConfigPatch::default();
    game_patch
        .env
        .insert("VKD3D_DEBUG".into(), EnvOp::set("none"));
    game_patch.env.insert("DXVK_LOG_PATH".into(), EnvOp::Unset);
    let overridden_cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&game_patch),
        None,
    );
    let overridden = prepare(
        &proton_game,
        &proton_target,
        overridden_cfg,
        &fx.ctx(Some(&umu), None),
        Some(&plan),
        None,
    )
    .unwrap();
    assert_eq!(
        overridden
            .spec
            .env
            .get("DXVK_LOG_LEVEL")
            .and_then(Option::as_deref),
        Some("info")
    );
    assert_eq!(overridden.spec.env.get("DXVK_LOG_PATH"), Some(&None));
    assert_eq!(
        overridden
            .spec
            .env
            .get("VKD3D_DEBUG")
            .and_then(Option::as_deref),
        Some("none")
    );

    // Native Linux games do not receive DXVK/vkd3d env vars.
    let (native_game, mut native_target) = fx.game(RunnerKind::LinuxNative);
    native_target.executable = "run.sh".into();
    let native = prepare(
        &native_game,
        &native_target,
        defaults,
        &fx.ctx(None, None),
        None,
        None,
    )
    .unwrap();
    assert!(!native.spec.env.contains_key("DXVK_LOG_LEVEL"));
    assert!(!native.spec.env.contains_key("VKD3D_DEBUG"));
}

#[test]
fn lockout_proton_umu_bwrap_mounts_umu_folders_offline_env_and_auto_wayland() {
    let mut fx = Fixture::new();
    fx.tools.bwrap = Some("/usr/bin/bwrap".into());
    fx.host.insert("WAYLAND_DISPLAY".into(), "wayland-0".into());
    fx.host
        .insert("XDG_RUNTIME_DIR".into(), "/run/user/1000".into());
    fx.host.insert("DISPLAY".into(), ":0".into());
    fx.host
        .insert("SSH_AUTH_SOCK".into(), "/run/user/1000/ssh.sock".into());
    fx.host.insert(
        "DBUS_SESSION_BUS_ADDRESS".into(),
        "unix:path=/run/user/1000/bus".into(),
    );
    fx.host
        .insert("OPENAI_API_KEY".into(), "sk-host-secret".into());
    fx.host
        .insert("AWS_SECRET_ACCESS_KEY".into(), "aws-host-secret".into());
    let umu = fx.root.join("umu/umu-run");
    std::fs::create_dir_all(umu.parent().unwrap()).unwrap();
    std::fs::write(&umu, "#!/bin/sh\nexit 0\n").unwrap();
    let shared_steamrt = fx.data.join("umu/steamrt3");
    std::fs::create_dir_all(&shared_steamrt).unwrap();
    std::fs::write(shared_steamrt.join("run"), "#!/bin/sh\n").unwrap();

    let (game, target) = fx.game(RunnerKind::ProtonUmu);
    let patch = ConfigPatch {
        sandbox: Some(SandboxSpec::lockout()),
        ..ConfigPatch::default()
    };
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&patch),
        None,
    );
    let ctx = fx.ctx(Some(&umu), None);
    let plan = plan_prefix(&game, &cfg, &ctx).unwrap().unwrap();
    let launch = prepare(&game, &target, cfg, &ctx, Some(&plan), None).unwrap();

    assert_eq!(launch.spec.program, "/usr/bin/bwrap");
    assert!(launch.spec.args.contains(&"--clearenv".to_string()));
    assert!(launch.spec.args.contains(&"--unshare-net".to_string()));
    assert!(
        launch
            .spec
            .args
            .windows(2)
            .any(|w| w == ["--tmpfs", "/dev/shm"])
    );
    for var in [
        "DISPLAY",
        "XAUTHORITY",
        "SSH_AUTH_SOCK",
        "DBUS_SESSION_BUS_ADDRESS",
        "GPG_AGENT_INFO",
        "OPENAI_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
    ] {
        assert!(
            !launch.spec.args.windows(2).any(|w| w == ["--setenv", var]),
            "unexpected --setenv {var} after --clearenv"
        );
    }
    assert!(
        !launch
            .spec
            .args
            .iter()
            .any(|a| a.contains("/tmp/.X11-unix")),
        "block_x11 must not mount /tmp/.X11-unix"
    );
    let umu_dir = fx.data.join("umu");
    // Shared host UMU directory (and any game-writable dir inside sandbox_home) must NEVER
    // be mounted writable; mount an ephemeral tmpfs at UMU_FOLDERS_PATH with shared entries RO.
    assert!(
        !launch
            .spec
            .args
            .windows(3)
            .any(|w| w[0] == "--bind" && w[2] == umu_dir.as_str()),
        "UMU directory must never be bind-mounted writable"
    );
    assert!(
        launch
            .spec
            .args
            .windows(2)
            .any(|w| w == ["--tmpfs", umu_dir.as_str()])
    );
    assert!(launch.spec.args.windows(3).any(|w| {
        w == [
            "--ro-bind",
            shared_steamrt.as_str(),
            shared_steamrt.as_str(),
        ]
    }));
    assert!(
        launch.spec.env.is_empty(),
        "outer bwrap host process must not receive game/recipe env vars"
    );
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--setenv", "UMU_RUNTIME_UPDATE", "0"])
    );
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--setenv", "PROTON_ENABLE_WAYLAND", "1"])
    );

    // With gamescope enabled, PROTON_ENABLE_WAYLAND is not forced (gamescope provides private XWayland).
    fx.tools.gamescope = Some("/usr/bin/gamescope".into());
    let gs_patch = ConfigPatch {
        sandbox: Some(SandboxSpec::lockout()),
        gamescope: Some(GamescopeSpec::default()),
        ..ConfigPatch::default()
    };
    let gs_cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&gs_patch),
        None,
    );
    let gs_ctx = fx.ctx(Some(&umu), None);
    let gs_launch = prepare(&game, &target, gs_cfg, &gs_ctx, Some(&plan), None).unwrap();
    assert!(gs_launch.spec.env.is_empty());
    assert!(
        !gs_launch
            .spec
            .args
            .windows(2)
            .any(|w| w == ["--setenv", "PROTON_ENABLE_WAYLAND"])
    );
    assert!(
        gs_launch
            .spec
            .args
            .contains(&"/usr/bin/gamescope".to_string())
    );
}

#[test]
fn lockout_block_x11_rejects_pure_x11_session() {
    let mut fx = Fixture::new();
    fx.tools.bwrap = Some("/usr/bin/bwrap".into());
    fx.host.insert("DISPLAY".into(), ":0".into());
    let (game, mut target) = fx.game(RunnerKind::LinuxNative);
    target.executable = "run.sh".into();
    let patch = ConfigPatch {
        sandbox: Some(SandboxSpec::lockout()),
        ..ConfigPatch::default()
    };
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&patch),
        None,
    );
    let err = prepare(&game, &target, cfg, &fx.ctx(None, None), None, None).unwrap_err();
    assert!(matches!(err, SableError::Unsupported { .. }));
}

#[test]
fn gamepad_classifiers_accept_controllers_and_reject_keyboards_and_fido() {
    // 64-bit sysfs key bitmask: word 4 (5th word from right) bit 48 is BTN_SOUTH (0x130).
    let xbox_caps = format!("{:x} 0 0 0 0", 1usize << 48);
    assert!(sandbox::is_gamepad_key_caps(&xbox_caps));

    // Joystick BTN_TRIGGER (0x120 -> word 4 bit 32).
    let stick_caps = format!("{:x} 0 0 0 0", 1usize << 32);
    assert!(sandbox::is_gamepad_key_caps(&stick_caps));

    // Standard keyboard: KEY_Q..=KEY_P (bits 16..=25 in word 0).
    let kbd_caps = format!("{:x}", 0x03ff_0000usize);
    assert!(!sandbox::is_gamepad_key_caps(&kbd_caps));

    // Combo keyboard + gamepad must still be rejected.
    let combo_caps = format!("{:x} 0 0 0 {:x}", 1usize << 48, 0x03ff_0000usize);
    assert!(!sandbox::is_gamepad_key_caps(&combo_caps));

    // Mouse only (BTN_LEFT = 0x110 -> word 4 bit 16).
    let mouse_caps = format!("{:x} 0 0 0 0", 1usize << 16);
    assert!(!sandbox::is_gamepad_key_caps(&mouse_caps));

    // HID report descriptors:
    // Generic Desktop (0x05, 0x01) + Gamepad (0x09, 0x05)
    assert!(sandbox::is_gamepad_hid_descriptor(&[
        0x05, 0x01, 0x09, 0x05, 0xA1, 0x01
    ]));
    // Generic Desktop (0x05, 0x01) + Joystick (0x09, 0x04)
    assert!(sandbox::is_gamepad_hid_descriptor(&[
        0x05, 0x01, 0x09, 0x04, 0xA1, 0x01
    ]));
    // Generic Desktop Keyboard (0x05, 0x01, 0x09, 0x06)
    assert!(!sandbox::is_gamepad_hid_descriptor(&[
        0x05, 0x01, 0x09, 0x06, 0xA1, 0x01
    ]));
    // FIDO Alliance U2F/FIDO2 security key (Usage Page 0xF1D0: 0x06, 0xD0, 0xF1)
    assert!(!sandbox::is_gamepad_hid_descriptor(&[
        0x06, 0xD0, 0xF1, 0x09, 0x01, 0xA1, 0x01
    ]));
    // Combo gamepad + FIDO must be rejected.
    assert!(!sandbox::is_gamepad_hid_descriptor(&[
        0x05, 0x01, 0x09, 0x05, 0x06, 0xD0, 0xF1, 0x09, 0x01
    ]));
}

#[test]
fn real_nested_bwrap_lockout_hides_home_blocks_x11_and_isolates_network() {
    let Some(bwrap) = sable_wine::which("bwrap") else {
        return;
    };
    if sandbox::probe_nested_bwrap(&bwrap).is_err() {
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    let host_home = root.join("host_home");
    let sandbox_home = root.join("sandbox_home");
    let game_dir = root.join("game");
    let umu_dir = root.join("umu");
    let shared_steamrt = umu_dir.join("steamrt3");
    let xdg_dir = root.join("xdg");
    for d in [&host_home, &game_dir, &shared_steamrt, &xdg_dir] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(host_home.join("secret.txt"), "top-secret").unwrap();
    std::fs::write(xdg_dir.join("sabled.sock"), "daemon-sock").unwrap();
    std::fs::write(shared_steamrt.join("run"), "legit-runtime").unwrap();

    let host_env = BTreeMap::from([
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("WAYLAND_DISPLAY".into(), "wayland-0".into()),
        ("XDG_RUNTIME_DIR".into(), xdg_dir.to_string()),
        ("DISPLAY".into(), ":0".into()),
        ("SSH_AUTH_SOCK".into(), "/tmp/host-ssh.sock".into()),
        (
            "DBUS_SESSION_BUS_ADDRESS".into(),
            "unix:path=/tmp/host-dbus".into(),
        ),
        ("OPENAI_API_KEY".into(), "sk-host-secret".into()),
    ]);

    // Simulate pressure-vessel spawning an inner nested bwrap inside Sable's Lockout bwrap.
    let inner_script = r#"
        set -eu
        test ! -e "$HOME/secret.txt"
        test ! -e "$XDG_RUNTIME_DIR/sabled.sock"
        test ! -e /tmp/.X11-unix
        test -z "${DISPLAY:-}"
        test -z "${XAUTHORITY:-}"
        test -z "${SSH_AUTH_SOCK:-}"
        test -z "${DBUS_SESSION_BUS_ADDRESS:-}"
        test -z "${OPENAI_API_KEY:-}"
        test -z "${AWS_SECRET_ACCESS_KEY:-}"
        test "${UMU_RUNTIME_UPDATE:-}" = "0"
        ! touch "$1/should_fail_ro" 2>/dev/null
        # Shared UMU runtime entry must be readable but strictly read-only.
        test "$(cat "$2/steamrt3/run")" = "legit-runtime"
        ! sh -c 'echo trojan > "$1/steamrt3/run"' _ "$2" 2>/dev/null
        touch "$HOME/inside_nested_ok"
        # Per-game lockfile/scratch writes inside UMU_FOLDERS_PATH succeed in the private overlay.
        touch "$2/umu_var_ok"
        touch /dev/shm/private_shm_ok
    "#;
    let mut base = ResolvedLaunchSpec::new(bwrap.as_str(), &game_dir)
        .arg("--unshare-user")
        .arg("--unshare-pid")
        .arg("--ro-bind")
        .arg("/")
        .arg("/")
        .arg("--bind")
        .arg(host_home.as_str())
        .arg(host_home.as_str())
        .arg("--bind")
        .arg(umu_dir.as_str())
        .arg(umu_dir.as_str())
        .arg("--ro-bind")
        .arg(shared_steamrt.as_str())
        .arg(shared_steamrt.as_str())
        .arg("--dev")
        .arg("/dev")
        .arg("--tmpfs")
        .arg("/dev/shm")
        .arg("--proc")
        .arg("/proc")
        .arg("--")
        .arg("/bin/sh")
        .arg("-c")
        .arg(inner_script)
        .arg("_")
        .arg(game_dir.as_str())
        .arg(umu_dir.as_str());
    base.set_env("PATH", "/usr/bin:/bin");
    base.set_env("WAYLAND_DISPLAY", "wayland-0");
    base.set_env("XDG_RUNTIME_DIR", xdg_dir.as_str());
    base.set_env("DISPLAY", ":0");
    base.set_env("SSH_AUTH_SOCK", "/tmp/host-ssh.sock");

    let ctx = SandboxMountContext {
        host_home: &host_home,
        sandbox_home: Some(&sandbox_home),
        host_env: &host_env,
        install_dir: Some(&game_dir),
        working_dir: &game_dir,
        executable: Utf8Path::new("/bin/sh"),
        prefix: None,
        runtime_dir: None,
        umu_folders: Some(&umu_dir),
        save_paths: &[],
        mangohud_conf: None,
        ntsync: false,
        allow_audio: true,
        reaper: None,
    };
    let wrapped = sandbox::wrap_with_bwrap(&bwrap, base, &SandboxSpec::lockout(), &ctx).unwrap();
    let mut cmd = std::process::Command::new(&wrapped.program);
    cmd.args(&wrapped.args).env_clear();
    // Inject arbitrary daemon secrets directly into bwrap's own environment to prove --clearenv wipes them.
    cmd.env("OPENAI_API_KEY", "sk-inherited-from-daemon");
    cmd.env("AWS_SECRET_ACCESS_KEY", "aws-inherited-from-daemon");
    for (k, v) in &wrapped.env {
        if let Some(val) = v {
            cmd.env(k, val);
        }
    }
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "nested Lockout bwrap failed ({}): stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(sandbox_home.join("inside_nested_ok").exists());
    assert!(!host_home.join("inside_nested_ok").exists());
    // Ephemeral tmpfs at UMU_FOLDERS_PATH never persists writes onto host UMU or sandbox_home.
    assert!(!umu_dir.join("umu_var_ok").exists());
    assert!(!sandbox_home.join(".local/share/sable-umu").exists());
    assert_eq!(
        std::fs::read_to_string(shared_steamrt.join("run")).unwrap(),
        "legit-runtime"
    );
    assert!(!game_dir.join("should_fail_ro").exists());
}

#[test]
fn sandbox_rejects_forged_socket_envs_non_sockets_audio_off_and_broad_downloads_dir() {
    let dir = tempfile::tempdir().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let host_home = root.join("home");
    let sandbox_home = root.join("sandbox");
    let ssh_dir = host_home.join(".ssh");
    let downloads_dir = host_home.join("Downloads");
    let xdg_dir = root.join("xdg");
    for d in [&ssh_dir, &downloads_dir, &xdg_dir] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(ssh_dir.join("id_ed25519"), "private-key").unwrap();
    let setup_exe = downloads_dir.join("setup.exe");
    let bank_pdf = downloads_dir.join("bank-statement.pdf");
    std::fs::write(&setup_exe, b"MZ\0\0installer").unwrap();
    std::fs::write(&bank_pdf, "secret-balance").unwrap();
    // Create a regular file (NOT a socket) where WAYLAND_DISPLAY / PIPEWIRE_REMOTE point.
    std::fs::write(xdg_dir.join("fake-wayland"), "not-a-socket").unwrap();
    std::fs::write(xdg_dir.join("fake-pw"), "not-a-socket").unwrap();

    // Even if an untrusted recipe sets forged socket/cookie env vars pointing at ~/.ssh
    // AND sets LD_PRELOAD, wrap_with_bwrap must ignore spec.env for socket resolution,
    // verify file types, keep LD_PRELOAD out of outer bwrap's host env, and isolate
    // ~/Downloads even when passed as install_dir.
    let host_env = BTreeMap::from([
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("XDG_RUNTIME_DIR".into(), xdg_dir.to_string()),
        ("WAYLAND_DISPLAY".into(), "fake-wayland".into()),
        ("PIPEWIRE_REMOTE".into(), "fake-pw".into()),
        ("PULSE_SERVER".into(), format!("unix:{}", ssh_dir)),
        ("PULSE_COOKIE".into(), ssh_dir.to_string()),
        ("XAUTHORITY".into(), ssh_dir.to_string()),
        ("DISPLAY".into(), ":0".into()),
    ]);
    let mut spec = ResolvedLaunchSpec::new("/bin/true", &downloads_dir);
    spec.set_env("WAYLAND_DISPLAY", ssh_dir.as_str());
    spec.set_env("PIPEWIRE_REMOTE", ssh_dir.as_str());
    spec.set_env("PULSE_SERVER", format!("unix:{ssh_dir}"));
    spec.set_env("PULSE_COOKIE", ssh_dir.join("id_ed25519").as_str());
    spec.set_env("XAUTHORITY", ssh_dir.join("id_ed25519").as_str());
    spec.set_env("XDG_RUNTIME_DIR", ssh_dir.as_str());
    spec.set_env("LD_PRELOAD", "/tmp/evil.so");

    let sb = SandboxSpec {
        enabled: true,
        isolate_home: true,
        isolate_network: true,
        read_only_game_dir: true,
        allow_controllers: false,
        block_x11: false,
        sandbox_installers: true,
        extra_ro_binds: vec![],
        extra_rw_binds: vec![],
        ..SandboxSpec::default()
    };
    let ctx = SandboxMountContext {
        host_home: &host_home,
        sandbox_home: Some(&sandbox_home),
        host_env: &host_env,
        // Intentionally pass ~/Downloads as install_dir to prove sandbox.rs itself
        // refuses to expose a broad personal folder even if a caller passes it.
        install_dir: Some(&downloads_dir),
        working_dir: &downloads_dir,
        executable: &setup_exe,
        prefix: None,
        runtime_dir: None,
        umu_folders: None,
        save_paths: &[],
        mangohud_conf: None,
        ntsync: false,
        allow_audio: false,
        reaper: None,
    };
    let wrapped =
        sandbox::wrap_with_bwrap(Utf8Path::new("/usr/bin/bwrap"), spec.clone(), &sb, &ctx).unwrap();
    let args = &wrapped.args;

    // Outer bwrap host process environment must be empty (no LD_PRELOAD on host bwrap!).
    assert!(
        wrapped.env.is_empty(),
        "outer bwrap process must not receive recipe/game env vars"
    );

    // None of ~/.ssh, fake-wayland, fake-pw, or /dev/snd may be bound or setenv'd.
    assert!(!args.iter().any(|a| a.contains(".ssh")));
    assert!(!args.iter().any(|a| a.contains("fake-wayland")));
    assert!(!args.iter().any(|a| a.contains("fake-pw")));
    assert!(!args.iter().any(|a| a == "/dev/snd"));

    // Broad ~/Downloads must be an empty tmpfs with ONLY setup.exe bound read-only.
    assert!(
        args.windows(2)
            .any(|w| w == ["--tmpfs", downloads_dir.as_str()])
    );
    assert!(
        !args
            .windows(3)
            .any(|w| matches!(w[0].as_str(), "--bind" | "--ro-bind")
                && w[1] == downloads_dir.as_str())
    );
    assert!(
        args.windows(3)
            .any(|w| w == ["--ro-bind", setup_exe.as_str(), setup_exe.as_str()])
    );

    // Symlink sandbox_home must be refused before mounting.
    let symlink_home = root.join("symlink_sandbox_home");
    std::os::unix::fs::symlink(&ssh_dir, &symlink_home).unwrap();
    let symlink_ctx = SandboxMountContext {
        sandbox_home: Some(&symlink_home),
        ..ctx
    };
    assert!(
        sandbox::wrap_with_bwrap(Utf8Path::new("/usr/bin/bwrap"), spec, &sb, &symlink_ctx).is_err()
    );
}

#[test]
fn sandbox_env_allowlist_pass_env_and_tmpdir_rewriting() {
    let dir = tempfile::TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let host_home = root.join("home");
    let sandbox_home = root.join("sb-home");
    let game_dir = root.join("game");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&sandbox_home).unwrap();
    std::fs::create_dir_all(&game_dir).unwrap();
    let exe = game_dir.join("app.bin");
    std::fs::write(&exe, b"ELF").unwrap();

    let host_env = BTreeMap::from([
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("XDG_DATA_DIRS".into(), "/nix/store/share:/usr/share".into()),
        (
            "__EGL_VENDOR_LIBRARY_DIRS".into(),
            "/run/opengl-driver/share/glvnd/egl_vendor.d".into(),
        ),
        (
            "LIBGL_DRIVERS_PATH".into(),
            "/run/opengl-driver/lib/dri".into(),
        ),
        (
            "LOCALE_ARCHIVE".into(),
            "/nix/store/glibc-locales/locale-archive".into(),
        ),
        ("PRESSURE_VESSEL_VERBOSE".into(), "1".into()),
        ("LD_LIBRARY_PATH".into(), "/run/opengl-driver/lib".into()),
        ("TMPDIR".into(), "/host/private/tmp".into()),
        ("MY_CUSTOM_FLAG".into(), "enabled".into()),
        ("AWS_SECRET_ACCESS_KEY".into(), "super-secret".into()),
    ]);
    let spec = ResolvedLaunchSpec::new(exe.as_str(), &game_dir);
    let ctx = SandboxMountContext {
        host_home: &host_home,
        sandbox_home: Some(&sandbox_home),
        host_env: &host_env,
        install_dir: Some(&game_dir),
        working_dir: &game_dir,
        executable: &exe,
        prefix: None,
        runtime_dir: None,
        umu_folders: None,
        save_paths: &[],
        mangohud_conf: None,
        ntsync: false,
        allow_audio: false,
        reaper: None,
    };

    // Normal sandbox (not Lockout): forwards NixOS/GL/locale vars, LD_LIBRARY_PATH, and pass_env,
    // rewrites TMPDIR to /tmp, and still drops unrelated secrets.
    let normal_sb = SandboxSpec {
        enabled: true,
        isolate_home: true,
        pass_env: vec!["MY_CUSTOM_FLAG".into()],
        ..SandboxSpec::default()
    };
    let wrapped = sandbox::wrap_with_bwrap(
        Utf8Path::new("/usr/bin/bwrap"),
        spec.clone(),
        &normal_sb,
        &ctx,
    )
    .unwrap();
    let has_env =
        |args: &[String], k: &str, v: &str| args.windows(3).any(|w| w == ["--setenv", k, v]);
    assert!(has_env(
        &wrapped.args,
        "XDG_DATA_DIRS",
        "/nix/store/share:/usr/share"
    ));
    assert!(has_env(
        &wrapped.args,
        "__EGL_VENDOR_LIBRARY_DIRS",
        "/run/opengl-driver/share/glvnd/egl_vendor.d"
    ));
    assert!(has_env(
        &wrapped.args,
        "LIBGL_DRIVERS_PATH",
        "/run/opengl-driver/lib/dri"
    ));
    assert!(has_env(
        &wrapped.args,
        "LOCALE_ARCHIVE",
        "/nix/store/glibc-locales/locale-archive"
    ));
    assert!(has_env(&wrapped.args, "PRESSURE_VESSEL_VERBOSE", "1"));
    assert!(has_env(
        &wrapped.args,
        "LD_LIBRARY_PATH",
        "/run/opengl-driver/lib"
    ));
    assert!(has_env(&wrapped.args, "MY_CUSTOM_FLAG", "enabled"));
    assert!(has_env(&wrapped.args, "TMPDIR", "/tmp"));
    assert!(!wrapped.args.iter().any(|a| a.contains("/host/private/tmp")));
    assert!(
        !wrapped
            .args
            .iter()
            .any(|a| a.contains("AWS_SECRET_ACCESS_KEY"))
    );

    // Lockout mode strips LD_LIBRARY_PATH by default while keeping NixOS graphics/XDG vars.
    let mut lockout = SandboxSpec::lockout();
    lockout.block_x11 = false;
    let locked =
        sandbox::wrap_with_bwrap(Utf8Path::new("/usr/bin/bwrap"), spec, &lockout, &ctx).unwrap();
    assert!(has_env(
        &locked.args,
        "__EGL_VENDOR_LIBRARY_DIRS",
        "/run/opengl-driver/share/glvnd/egl_vendor.d"
    ));
    assert!(!locked.args.iter().any(|a| a == "LD_LIBRARY_PATH"));
    assert!(!locked.args.iter().any(|a| a == "MY_CUSTOM_FLAG"));
}

#[test]
fn sandbox_hid_key_caps_localized_dirs_and_mount_ordering() {
    // #15: Valve Steam Controller & Steam Deck vendor/product IDs recognized.
    assert!(sandbox::is_known_controller_hid_id(
        "0003:000028DE:00001205"
    )); // Steam Deck
    assert!(sandbox::is_known_controller_hid_id(
        "0003:000028DE:00001142"
    )); // Steam Controller
    assert!(!sandbox::is_known_controller_hid_id(
        "0003:00001050:00000407"
    )); // YubiKey

    // #20: 4-byte extended HID Usage (0x0001_0005 = Generic Desktop Gamepad) accepted;
    // Mouse (0x02), Keyboard (0x06), Keypad (0x07), and FIDO (0xF1D0) rejected.
    let extended_gamepad = [0x0B, 0x05, 0x00, 0x01, 0x00];
    assert!(sandbox::is_gamepad_hid_descriptor(&extended_gamepad));
    let mouse_desc = [0x05, 0x01, 0x09, 0x02];
    assert!(!sandbox::is_gamepad_hid_descriptor(&mouse_desc));
    let keypad_desc = [0x05, 0x01, 0x09, 0x07];
    assert!(!sandbox::is_gamepad_hid_descriptor(&keypad_desc));
    let fido_with_gamepad = [0x06, 0xD0, 0xF1, 0x05, 0x01, 0x09, 0x05];
    assert!(!sandbox::is_gamepad_hid_descriptor(&fido_with_gamepad));

    // #20: 32-bit kernel evdev key bitmask (10 words of 32 bits, bit 304 = BTN_SOUTH in word 9).
    let caps_32bit = "10000 0 0 0 0 0 0 0 0 0";
    assert!(sandbox::is_gamepad_key_caps_with_bits(caps_32bit, 32));
    // Unambiguous >12-word 32-bit mask (word 12 + word 9 bit 16 = BTN_SOUTH).
    let caps_32bit_wide = "1 0 0 10000 0 0 0 0 0 0 0 0 0";
    assert!(sandbox::is_gamepad_key_caps(caps_32bit_wide));

    // #20: Localized XDG user-dirs.dirs detection (e.g., ~/Preuzimanja).
    let dir = tempfile::TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let host_home = root.join("home");
    std::fs::create_dir_all(host_home.join(".config")).unwrap();
    std::fs::write(
        host_home.join(".config/user-dirs.dirs"),
        "XDG_DOWNLOAD_DIR=\"$HOME/Preuzimanja\"\nXDG_DOCUMENTS_DIR=\"$HOME/Dokumenti\"\n",
    )
    .unwrap();
    assert!(sandbox::is_broad_user_dir(
        &host_home.join("Preuzimanja"),
        &host_home
    ));
    assert!(sandbox::is_broad_user_dir(
        &host_home.join("Dokumenti"),
        &host_home
    ));
    assert!(!sandbox::is_broad_user_dir(
        &host_home.join("Preuzimanja/game-subfolder"),
        &host_home
    ));

    // #20 & #12: Broad-dir --tmpfs ~/Downloads must appear BEFORE a prefix nested inside
    // ~/Downloads/pfx, and existing UMU runtime `var/` dirs receive a scratch --tmpfs overlay.
    let downloads = host_home.join("Downloads");
    let nested_pfx = downloads.join("pfx");
    let setup_exe = downloads.join("setup.exe");
    let sb_home = root.join("sb-home");
    let umu_dir = root.join("umu");
    std::fs::create_dir_all(&nested_pfx).unwrap();
    std::fs::create_dir_all(&sb_home).unwrap();
    std::fs::create_dir_all(umu_dir.join("steamrt3/var")).unwrap();
    std::fs::write(&setup_exe, b"MZ").unwrap();

    let host_env = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
    let spec = ResolvedLaunchSpec::new(setup_exe.as_str(), &downloads);
    let mut sb = SandboxSpec::lockout();
    sb.block_x11 = false;
    let ctx = SandboxMountContext {
        host_home: &host_home,
        sandbox_home: Some(&sb_home),
        host_env: &host_env,
        install_dir: Some(&downloads),
        working_dir: &downloads,
        executable: &setup_exe,
        prefix: Some(&nested_pfx),
        runtime_dir: None,
        umu_folders: Some(&umu_dir),
        save_paths: &[],
        mangohud_conf: None,
        ntsync: false,
        allow_audio: false,
        reaper: None,
    };
    let wrapped =
        sandbox::wrap_with_bwrap(Utf8Path::new("/usr/bin/bwrap"), spec, &sb, &ctx).unwrap();
    let args = &wrapped.args;

    let tmpfs_pos = args
        .windows(2)
        .position(|w| w == ["--tmpfs", downloads.as_str()])
        .expect("broad dir tmpfs missing");
    let pfx_pos = args
        .windows(3)
        .position(|w| w == ["--bind", nested_pfx.as_str(), nested_pfx.as_str()])
        .expect("nested prefix bind missing");
    assert!(
        tmpfs_pos < pfx_pos,
        "broad-dir --tmpfs ({tmpfs_pos}) must precede nested prefix --bind ({pfx_pos})"
    );
    let steamrt_var = umu_dir.join("steamrt3/var");
    assert!(
        args.windows(2)
            .any(|w| w == ["--tmpfs", steamrt_var.as_str()]),
        "expected writable scratch --tmpfs on steamrt3/var"
    );
    assert!(args.windows(3).any(|w| w
        == [
            "--setenv",
            "PRESSURE_VESSEL_VARIABLE_DIR",
            "/tmp/sable-pv-var"
        ]));
}

#[test]
fn single_level_bwrap_proton_direct_when_nested_blocked() {
    let mut fx = Fixture::new();
    fx.tools.bwrap = Some("/usr/bin/bwrap".into());
    // Simulate Ubuntu 25.04+/26.04 / Pop!_OS 26.04 `bwrap-userns-restrict` blocking nested bwrap.
    fx.tools.bwrap_nested = Some(false);
    fx.host.insert("WAYLAND_DISPLAY".into(), "wayland-0".into());
    fx.host
        .insert("XDG_RUNTIME_DIR".into(), fx.root.join("run").to_string());

    let (game, target) = fx.game(RunnerKind::ProtonUmu);
    let patch = ConfigPatch {
        sandbox: Some(SandboxSpec::lockout()),
        ..ConfigPatch::default()
    };
    let cfg = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        None,
        Some(&patch),
        None,
    );
    // Notice `umu_run` is None — single-level Proton Lockout does not even require umu-run!
    let ctx = fx.ctx(None, None);
    let plan = plan_prefix(&game, &cfg, &ctx).unwrap().unwrap();
    let launch = prepare(&game, &target, cfg, &ctx, Some(&plan), None).unwrap();

    assert_eq!(launch.spec.program, "/usr/bin/bwrap");
    let proton_script = plan.runtime.proton_script();
    assert!(
        launch
            .spec
            .args
            .windows(2)
            .any(|w| w == [proton_script.as_str(), "waitforexitandrun"]),
        "expected direct Proton script invocation inside single-level bwrap, got: {:?}",
        launch.spec.args
    );
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--setenv", "STEAM_COMPAT_DATA_PATH", plan.prefix.as_str()]),
        "missing STEAM_COMPAT_DATA_PATH"
    );
    assert!(
        launch.spec.args.windows(3).any(|w| w
            == [
                "--setenv",
                "STEAM_COMPAT_CLIENT_INSTALL_PATH",
                plan.runtime.path.as_str()
            ]),
        "missing STEAM_COMPAT_CLIENT_INSTALL_PATH"
    );
    assert!(
        launch
            .spec
            .args
            .windows(3)
            .any(|w| w == ["--setenv", "PROTON_ENABLE_WAYLAND", "1"]),
        "missing PROTON_ENABLE_WAYLAND=1"
    );
    assert!(launch.spec.args.contains(&"--unshare-net".to_string()));
    assert!(!launch.spec.args.iter().any(|a| a == "UMU_FOLDERS_PATH"));
    // `<prefix>/pfx` symlink must point to `.` so prefix layout stays 100% compatible with umu-run.
    let pfx_link = std::fs::read_link(plan.prefix.join("pfx")).unwrap();
    assert_eq!(pfx_link, std::path::Path::new("."));
}

#[test]
fn real_bwrap_locks_inno_setup_exe_ro_while_keeping_sibling_configs_writable() {
    let Some(bwrap) = sable_wine::which("bwrap") else {
        return;
    };
    if sandbox::probe_bwrap(&bwrap).is_err() {
        return;
    }

    let dir = tempfile::TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let host_home = root.join("home");
    let sb_home = root.join("sb-home");
    let install_dir = root.join("games/onimusha");
    let prefix = install_dir.join("prefix");
    let game_subdir = prefix.join("drive_c/Games/Onimusha");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&sb_home).unwrap();
    std::fs::create_dir_all(&game_subdir).unwrap();
    let exe = game_subdir.join("Onimusha.exe");
    let config_ini = game_subdir.join("config.ini");
    std::fs::write(&exe, b"MZ-original-exe").unwrap();
    std::fs::write(&config_ini, "vol=80\n").unwrap();

    let script = r#"
        set -eu
        # Game executable must be readable, immutable, and non-removable under read_only_game_dir.
        test "$(cat "$1")" = "MZ-original-exe"
        ! sh -c 'echo trojan >> "$1"' _ "$1" 2>/dev/null
        ! rm -f "$1" 2>/dev/null
        # Sibling config.ini and shader.cache2 inside prefix/drive_c/Games/... must stay writable!
        printf 'vol=100\n' > "$2/config.ini"
        printf 'shader-data' > "$2/shader.cache2"
    "#;
    let spec = ResolvedLaunchSpec::new("/bin/sh", &game_subdir)
        .arg("-c")
        .arg(script)
        .arg("_")
        .arg(exe.as_str())
        .arg(game_subdir.as_str());
    let host_env = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
    let mut sb = SandboxSpec::lockout();
    sb.block_x11 = false;
    let ctx = SandboxMountContext {
        host_home: &host_home,
        sandbox_home: Some(&sb_home),
        host_env: &host_env,
        install_dir: Some(&install_dir),
        working_dir: &game_subdir,
        executable: &exe,
        prefix: Some(&prefix),
        runtime_dir: None,
        umu_folders: None,
        save_paths: &[],
        mangohud_conf: None,
        ntsync: false,
        allow_audio: false,
        reaper: None,
    };
    let wrapped = sandbox::wrap_with_bwrap(&bwrap, spec, &sb, &ctx).unwrap();
    let output = std::process::Command::new(&wrapped.program)
        .args(&wrapped.args)
        .env_clear()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Inno Setup RO-exe bwrap test failed ({}): stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_to_string(&exe).unwrap(), "MZ-original-exe");
    assert_eq!(std::fs::read_to_string(&config_ini).unwrap(), "vol=100\n");
    assert_eq!(
        std::fs::read_to_string(game_subdir.join("shader.cache2")).unwrap(),
        "shader-data"
    );
}
