//! Portable bundle export and import through a real `sabled`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::Write;

use camino::Utf8PathBuf;
use common::Env;
use sable_core::{ConfigPatch, EnvOp};
use sable_ipc::{AddLocalGame, ConfigScopeRef, Request, Response};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn export_and_import_round_trip_with_files() {
    let mut env = Env::new();
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    env.extra_env = vec![("SABLE_LIBRARY_DIR".into(), root.join("library").to_string())];
    env.start_daemon();
    let client = env.client().await;

    let game_dir = root.join("games/tux");
    std::fs::create_dir_all(game_dir.join("data")).unwrap();
    std::fs::write(game_dir.join("run.sh"), "#!/bin/sh\necho tux\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        game_dir.join("run.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(game_dir.join("data/level1.dat"), vec![7u8; 4096]).unwrap();
    let added = client
        .add_local_game(AddLocalGame {
            title: "Tux Racer".into(),
            // Absolute paths inside the install dir must follow the files.
            executable: game_dir.join("run.sh"),
            runner: "linux-native".into(),
            platform: None,
            args: vec!["--fullscreen".into()],
            working_dir: Some(game_dir.join("data")),
            install_dir: Some(game_dir.clone()),
            sandbox: None,
        })
        .await
        .unwrap();
    let patch = ConfigPatch {
        gamemode: Some(true),
        env: [("SDL_VIDEODRIVER".to_string(), EnvOp::set("wayland"))].into(),
        ..ConfigPatch::default()
    };
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Game(added.game.slug.clone()),
            patch: patch.clone(),
        })
        .await
        .unwrap();

    let out = root.join("bundles");
    std::fs::create_dir_all(&out).unwrap();
    let Response::Text(path) = client
        .call(Request::Export {
            game: added.game.slug.clone(),
            dest: out.clone(),
            include_files: true,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(path, out.join("tux-racer.sable").as_str());

    client
        .call(Request::RemoveGame {
            game: added.game.slug.clone(),
            delete_files: false,
            keep_in_library: false,
        })
        .await
        .unwrap();
    let Response::Game(detail) = client
        .call(Request::ImportArchive {
            path: path.into(),
            install_dir: Some(root.join("restored/tux")),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(detail.game.title, "Tux Racer");
    assert_eq!(
        detail.game.install_dir.as_deref(),
        Some(root.join("restored/tux").as_path())
    );
    assert_eq!(detail.targets[0].args, ["--fullscreen"]);
    assert_eq!(detail.targets[0].executable, "run.sh");
    assert_eq!(
        detail.targets[0].working_dir.as_deref(),
        Some("data".into())
    );
    // The original files are gone, so the launch below can only use the restored copy.
    std::fs::remove_dir_all(&game_dir).unwrap();
    assert_eq!(
        std::fs::read(root.join("restored/tux/data/level1.dat")).unwrap(),
        vec![7u8; 4096]
    );
    let Response::Config(Some(restored)) = client
        .call(Request::GetConfig {
            scope: ConfigScopeRef::Game(detail.game.slug.clone()),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(restored, patch);

    let mode = std::fs::metadata(root.join("restored/tux/run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111, "executable bit survives the bundle");

    // The restored game launches from its new location.
    let info = client.launch(detail.game.slug.clone(), None).await.unwrap();
    for _ in 0..100 {
        let status = client.status().await.unwrap();
        if !status.sessions.iter().any(|s| s.id == info.id) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let session = env.db().session(info.id).await;
    assert_eq!(session.exit_code, Some(0));
    assert!(
        std::fs::read_to_string(&session.log_path)
            .unwrap()
            .contains("tux")
    );
}

fn append(tar: &mut tar::Builder<impl Write>, name: &str, data: &[u8]) {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append_data(&mut header, name, data).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archive_slug_cannot_name_a_foreign_directory() {
    let mut env = Env::new();
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    env.extra_env = vec![("SABLE_LIBRARY_DIR".into(), root.join("library").to_string())];
    env.start_daemon();
    let client = env.client().await;

    let victim = root.join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::write(victim.join("important.txt"), b"keep").unwrap();
    let archive = root.join("hostile.sable");
    let mut tar =
        tar::Builder::new(zstd::Encoder::new(std::fs::File::create(&archive).unwrap(), 3).unwrap());
    let meta = format!(
        "format = 1\ntitle = \"Hostile\"\nslug = \"{victim}\"\nrunner = \"wine\"\n\
         platform = \"windows\"\nplaytime_seconds = 0\nfavorite = false\nincludes_files = false\n"
    );
    append(&mut tar, "sable-game.toml", meta.as_bytes());
    append(&mut tar, "config.json", b"{}");
    tar.into_inner().unwrap().finish().unwrap();

    let Response::Game(detail) = client
        .call(Request::ImportArchive {
            path: archive,
            install_dir: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(
        !detail.game.slug.contains('/'),
        "slug {:?}",
        detail.game.slug
    );
    client
        .call(Request::RemoveGame {
            game: detail.game.slug.clone(),
            delete_files: true,
            keep_in_library: false,
        })
        .await
        .unwrap();
    assert!(victim.join("important.txt").exists());
}
