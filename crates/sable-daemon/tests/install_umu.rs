//! Automatic umu-launcher installation during Proton setup and launch.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use camino::Utf8PathBuf;
use common::Env;
use sable_ipc::{Event, InstallRequest, InstallSource, Request, Subscription};
use sha2::Digest;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fake_ge_proton(root: &std::path::Path) {
    let dir = root.join("data/sable/runtimes/ge-proton/GE-Proton10-1");
    let bin = dir.join("files/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(dir.join("proton"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(dir.join("version"), "1 GE-Proton10-1\n").unwrap();
    for name in ["wine", "wineserver"] {
        let p = bin.join(name);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn umu_zipapp_tar(script: &[u8]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(script.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder
        .append_data(&mut header, "umu/umu-run", script)
        .unwrap();
    builder.into_inner().unwrap()
}

#[tokio::test]
async fn setup_install_downloads_missing_umu_launcher_automatically() {
    let server = MockServer::start().await;
    let script = br#"#!/bin/sh
set -eu
mkdir -p "$WINEPREFIX/drive_c/Games/MockGame"
: > "$WINEPREFIX/system.reg"
: > "$WINEPREFIX/user.reg"
case "${1:-}" in
    wineboot) exit 0 ;;
    *)
        printf 'MZ\0\0mockgame' > "$WINEPREFIX/drive_c/Games/MockGame/MockGame.exe"
        exit 0
        ;;
esac
"#;
    let tarball = umu_zipapp_tar(script);
    let digest = format!("sha256:{:x}", sha2::Sha256::digest(&tarball));
    let release = serde_json::json!({
        "tag_name": "1.4.4",
        "assets": [
            {
                "name": "umu-launcher-1.4.4-zipapp.tar",
                "browser_download_url": format!("{}/dl/umu-launcher-1.4.4-zipapp.tar", server.uri()),
                "digest": digest,
            }
        ]
    });
    Mock::given(method("GET"))
        .and(path(
            "/repos/Open-Wine-Components/umu-launcher/releases/latest",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(&release))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/dl/umu-launcher-1.4.4-zipapp.tar"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(tarball))
        .mount(&server)
        .await;

    let mut env = Env::new();
    fake_ge_proton(&env.root);
    env.extra_env
        .push(("SABLE_GITHUB_API".into(), server.uri()));
    let lib_dir = env.root.join("games");
    std::fs::create_dir_all(&lib_dir).unwrap();
    env.extra_env.push((
        "SABLE_LIBRARY_DIR".into(),
        lib_dir.to_string_lossy().into_owned(),
    ));
    env.start_daemon();

    let setup_exe = env.root.join("MockSetup.exe");
    std::fs::write(&setup_exe, b"MZ\0\0Inno Setup Setup Data (6.0)").unwrap();

    let client = env.client().await;
    let mut events = client.subscribe(Subscription::default()).await.unwrap();
    let task_id = client
        .install(InstallRequest {
            source: InstallSource::Setup {
                path: Utf8PathBuf::from_path_buf(setup_exe).unwrap(),
                title: Some("Mock Game".into()),
                runner: Some("proton-umu".into()),
            },
            version: None,
            target_dir: None,
            inputs: Default::default(),
            files: Default::default(),
            sandbox: None,
            display_env: Default::default(),
        })
        .await
        .unwrap();

    let (game, error) = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(ev) = events.recv().await {
            if let Event::InstallDone {
                task_id: id,
                game,
                error,
            } = ev
                && id == task_id
            {
                return (game, error);
            }
        }
        panic!("event stream closed before InstallDone");
    })
    .await
    .unwrap();

    assert_eq!(error, None, "install failed unexpectedly");
    assert_eq!(game.as_deref(), Some("mock-game"));
    assert!(
        env.root
            .join("data/sable/runtimes/umu/1.4.4/umu-run")
            .is_file()
    );
    let detail = match client
        .call(Request::GetGame {
            game: "mock-game".into(),
        })
        .await
        .unwrap()
    {
        sable_ipc::Response::Game(d) => d,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        detail.targets[0].executable,
        "prefix/drive_c/Games/MockGame/MockGame.exe"
    );
}

#[tokio::test]
async fn setup_install_with_lockout_sandboxes_setup_exe_and_persists_game_lockout() {
    let Some(bwrap) = sable_wine::which("bwrap") else {
        return;
    };
    if sable_runners::sandbox::probe_bwrap(&bwrap).is_err() {
        return;
    }

    let mut env = Env::new();
    fake_ge_proton(&env.root);

    // Pre-install a mock umu-run binary that:
    // 1. Provisions steamrt3/ when invoked on the host with "" (GAMEID=0, UMU_RUNTIME_UPDATE=1) (#12).
    // 2. Verifies Lockout containment inside bwrap when running wineboot / setup.exe.
    // 3. Spawns a background child writing to user.reg while setup.exe exits immediately (#10),
    //    proving sable-shim --reap keeps the sandbox alive until child processes finish.
    let umu_dir = env.root.join("data/sable/runtimes/umu/1.4.4/umu");
    std::fs::create_dir_all(&umu_dir).unwrap();
    let umu_bin = umu_dir.join("umu-run");
    let script = br#"#!/bin/sh
set -eu
# Host-side UMU runtime provisioning call (ensure_umu_runtime runs `umu-run ""`).
if [ "${1:-}" = "" ]; then
    if [ "${UMU_RUNTIME_UPDATE:-}" != "1" ] || [ "${GAMEID:-}" != "0" ]; then
        echo "BAD PROVISION ENV: UMU_RUNTIME_UPDATE=${UMU_RUNTIME_UPDATE:-} GAMEID=${GAMEID:-}" >&2
        exit 90
    fi
    mkdir -p "$UMU_FOLDERS_PATH/steamrt3/var"
    printf 'legit-steamrt' > "$UMU_FOLDERS_PATH/steamrt3/entry"
    exit 0
fi
# Host secret in real $HOME must NOT be visible inside Lockout!
if [ -e "$HOME/host-secret.txt" ]; then
    echo "LEAK: host secret visible inside installer sandbox" >&2
    exit 91
fi
# Offline UMU env must be set.
if [ "${UMU_RUNTIME_UPDATE:-}" != "0" ]; then
    echo "LEAK: UMU_RUNTIME_UPDATE was not 0" >&2
    exit 92
fi
# Host D-Bus, SSH agent, and arbitrary daemon secrets must all be stripped via --clearenv.
if [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ] || [ -n "${SSH_AUTH_SOCK:-}" ] || [ -n "${OPENAI_API_KEY:-}" ]; then
    echo "LEAK: host secret env leaked" >&2
    exit 93
fi
# Shared UMU runtime entry must be readable (populated on host before sandboxing) and read-only.
if [ "$(cat "$UMU_FOLDERS_PATH/steamrt3/entry")" != "legit-steamrt" ]; then
    echo "MISSING: shared steamrt3 entry not visible" >&2
    exit 95
fi
if sh -c 'echo trojan > "$1/steamrt3/entry"' _ "$UMU_FOLDERS_PATH" 2>/dev/null; then
    echo "LEAK: shared UMU runtime was writable" >&2
    exit 96
fi
# Runtime var/ overlay and PRESSURE_VESSEL_VARIABLE_DIR must be writable scratch tmpfs (#12).
if [ "${PRESSURE_VESSEL_VARIABLE_DIR:-}" != "/tmp/sable-pv-var" ]; then
    echo "MISSING: PRESSURE_VESSEL_VARIABLE_DIR not set" >&2
    exit 89
fi
printf 'pv-ok' > "$UMU_FOLDERS_PATH/steamrt3/var/runtime-scratch"
# Host audio devices must NOT be mounted into untrusted installers.
if [ -e /dev/snd ]; then
    echo "LEAK: /dev/snd exposed to installer" >&2
    exit 97
fi
mkdir -p "$WINEPREFIX/drive_c/Games/LockedGame"
: > "$WINEPREFIX/system.reg"
case "${1:-}" in
    wineboot)
        : > "$WINEPREFIX/user.reg"
        exit 0
        ;;
    *)
        setup_dir=$(dirname "$1")
        # Unrelated personal files in ~/Downloads must be completely invisible!
        if [ -e "$setup_dir/bank-statement.pdf" ]; then
            echo "LEAK: unrelated file in Downloads visible inside installer sandbox" >&2
            exit 98
        fi
        # Companion installer payload (*.bin) must remain readable and read-only!
        if [ "$(cat "$setup_dir/fg-01.bin")" != "repack-payload" ]; then
            echo "MISSING: fg-01.bin companion payload unreadable" >&2
            exit 99
        fi
        if sh -c 'echo corrupt > "$1/fg-01.bin"' _ "$setup_dir" 2>/dev/null; then
            echo "LEAK: fg-01.bin was writable" >&2
            exit 94
        fi
        printf 'MZ\0\0locked' > "$WINEPREFIX/drive_c/Games/LockedGame/LockedGame.exe"
        # Simulate an Inno/NSIS stub installer that spawns a child and exits immediately (#10).
        (
            sleep 0.3
            printf '[Software\\SableTest]\n"Persisted"="yes"\n' >> "$WINEPREFIX/user.reg"
        ) &
        exit 0
        ;;
esac
"#;
    std::fs::write(&umu_bin, script).unwrap();
    std::fs::set_permissions(&umu_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Intentionally leave data/sable/umu empty so ensure_umu_runtime must provision steamrt3
    // on the host before entering the offline Lockout installer sandbox (#12).
    let shared_steamrt = env.root.join("data/sable/umu/steamrt3");

    // Plant host secrets in daemon's real HOME and ~/Downloads.
    let home_dir = env.root.join("home");
    let downloads_dir = home_dir.join("Downloads");
    std::fs::create_dir_all(&downloads_dir).unwrap();
    std::fs::write(home_dir.join("host-secret.txt"), "wallet-seed").unwrap();
    std::fs::write(downloads_dir.join("bank-statement.pdf"), "private-bank-pdf").unwrap();
    std::fs::write(downloads_dir.join("fg-01.bin"), "repack-payload").unwrap();
    let setup_exe = downloads_dir.join("setup.exe");
    std::fs::write(&setup_exe, b"MZ\0\0Inno Setup Setup Data (6.0)").unwrap();

    let lib_dir = env.root.join("games");
    std::fs::create_dir_all(&lib_dir).unwrap();
    env.extra_env.push((
        "SABLE_LIBRARY_DIR".into(),
        lib_dir.to_string_lossy().into_owned(),
    ));
    env.extra_env
        .push(("OPENAI_API_KEY".into(), "sk-daemon-secret".into()));
    env.start_daemon();

    let mut lockout = sable_core::config::SandboxSpec::lockout();
    // Headless test env has no WAYLAND_DISPLAY.
    lockout.block_x11 = false;

    let client = env.client().await;
    let mut events = client.subscribe(Subscription::default()).await.unwrap();
    let task_id = client
        .install(InstallRequest {
            source: InstallSource::Setup {
                path: Utf8PathBuf::from_path_buf(setup_exe).unwrap(),
                title: Some("Locked Game".into()),
                runner: Some("proton-umu".into()),
            },
            version: None,
            target_dir: None,
            inputs: Default::default(),
            files: Default::default(),
            sandbox: Some(lockout.clone()),
            display_env: Default::default(),
        })
        .await
        .unwrap();

    let (game, error) = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(ev) = events.recv().await {
            if let Event::InstallDone {
                task_id: id,
                game,
                error,
            } = ev
                && id == task_id
            {
                return (game, error);
            }
        }
        panic!("event stream closed before InstallDone");
    })
    .await
    .unwrap();

    assert_eq!(error, None, "Lockout setup install failed unexpectedly");
    assert_eq!(game.as_deref(), Some("locked-game"));
    assert_eq!(
        std::fs::read_to_string(shared_steamrt.join("entry")).unwrap(),
        "legit-steamrt"
    );
    // Scratch write to steamrt3/var inside the sandbox must NOT have touched the host directory.
    assert!(!shared_steamrt.join("var/runtime-scratch").exists());
    // Child installer process spawned by setup.exe must have been waited on by sable-shim --reap
    // and persisted its registry write before InstallDone (#10).
    let user_reg = std::fs::read_to_string(lib_dir.join("locked-game/prefix/user.reg")).unwrap();
    assert!(
        user_reg.contains("\"Persisted\"=\"yes\""),
        "background installer child registry write was lost: {user_reg:?}"
    );

    // The newly installed game must have Lockout persisted on its game config layer.
    let resolved = match client
        .call(Request::ResolveConfig {
            game: "locked-game".into(),
            target: None,
        })
        .await
        .unwrap()
    {
        sable_ipc::Response::ResolvedConfig(cfg) => cfg,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(resolved.sandbox.value.as_ref(), Some(&lockout));
    assert_eq!(
        resolved.sandbox.source,
        sable_core::config::ConfigSource::Game
    );
}
