#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::config::{DllOverrideMode, GamescopeSpec};
use sable_core::{
    ConfigPatch, EnvOp, Game, LaunchTarget, RunnerKind, SableError, WineTool, resolve_config,
};
use sable_runners::manifest::{EmulatorRegistry, Installation};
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
