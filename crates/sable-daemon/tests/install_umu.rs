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
