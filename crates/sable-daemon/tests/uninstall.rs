//! Removing games and deleting their files: only what Sable created, never what
//! another game uses, never while running.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use common::Env;
use sable_core::{SableError, SessionState};
use sable_ipc::client::{Client, ClientError};
use sable_ipc::{
    AddLocalGame, Event, InstallRequest, InstallSource, LogFilter, Request, Response, Subscription,
    UninstallPlan,
};

fn root(env: &Env) -> Utf8PathBuf {
    Utf8PathBuf::from_path_buf(env.root.clone()).unwrap()
}

fn started(lib: &Utf8Path) -> Env {
    let mut env = Env::new();
    env.extra_env
        .push(("SABLE_LIBRARY_DIR".into(), lib.to_string()));
    env
}

/// Installs a native game whose program runs for `secs` seconds. Returns its slug.
async fn install(env: &Env, client: &Client, name: &str, secs: u32) -> String {
    let script = root(env).join(format!("{name}.sable.install.toml"));
    std::fs::write(
        &script,
        format!(
            r##"
name = "{name}"
runner = "linux-native"

[[steps]]
action = "write_file"
path = "$GAMEDIR/run"
content = "#!/bin/sh\nsleep {secs}\n"

[[steps]]
action = "chmodx"
path = "$GAMEDIR/run"

[game]
exe = "$GAMEDIR/run"
"##
        ),
    )
    .unwrap();
    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::None,
        })
        .await
        .unwrap();
    let task = client
        .install(InstallRequest {
            source: InstallSource::File(script),
            version: None,
            target_dir: None,
            inputs: Default::default(),
            files: Default::default(),
            sandbox: None,
            display_env: Default::default(),
        })
        .await
        .unwrap();
    loop {
        if let Some(Event::InstallDone {
            task_id,
            game,
            error,
        }) = events.recv().await
            && task_id == task
        {
            assert_eq!(error, None);
            return game.unwrap();
        }
    }
}

async fn add_local(client: &Client, title: &str, exe: &Utf8Path, runner: &str) -> String {
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(exe, "#!/bin/sh\nsleep 1\n").unwrap();
    std::fs::set_permissions(exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    client
        .add_local_game(AddLocalGame {
            title: title.into(),
            executable: exe.to_path_buf(),
            runner: runner.into(),
            platform: None,
            args: vec![],
            working_dir: None,
            install_dir: None,
            sandbox: None,
        })
        .await
        .unwrap()
        .game
        .slug
}

async fn plan(client: &Client, game: &str) -> UninstallPlan {
    match client
        .call(Request::InspectUninstall { game: game.into() })
        .await
        .unwrap()
    {
        Response::UninstallPlan(plan) => plan,
        other => panic!("unexpected {other:?}"),
    }
}

async fn remove(client: &Client, game: &str, delete_files: bool) -> Result<Response, ClientError> {
    client
        .call(Request::RemoveGame {
            game: game.into(),
            delete_files,
            keep_in_library: false,
        })
        .await
}

async fn gone(path: &Utf8Path) {
    for _ in 0..100 {
        if !path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{path} was not deleted");
}

fn no_trash(dir: &Utf8Path) -> bool {
    dir.read_dir_utf8()
        .map(|e| {
            e.flatten()
                .all(|e| !e.file_name().starts_with(".sable-trash-"))
        })
        .unwrap_or(true)
}

#[tokio::test]
async fn files_sable_installed_are_deleted_with_the_entry() {
    let lib = Utf8PathBuf::from_path_buf(tempfile::tempdir().unwrap().keep()).unwrap();
    let mut env = started(&lib);
    env.start_daemon();
    let client = env.client().await;
    let slug = install(&env, &client, "Native Thing", 1).await;
    let dir = lib.join("native-thing");
    assert!(dir.join("run").is_file());

    let plan = plan(&client, &slug).await;
    let files = plan.files.unwrap();
    assert_eq!(files.path, dir);
    assert!(files.removable, "{:?}", files.reason);
    assert!(files.bytes > 0);

    remove(&client, &slug, true).await.unwrap();
    gone(&dir).await;
    // The moved-aside copy is deleted in the background.
    for _ in 0..100 {
        if no_trash(&lib) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(no_trash(&lib));
    assert!(client.list_games().await.unwrap().is_empty());
    std::fs::remove_dir_all(&lib).unwrap();
}

#[tokio::test]
async fn files_sable_did_not_install_are_never_deleted() {
    let lib = Utf8PathBuf::from_path_buf(tempfile::tempdir().unwrap().keep()).unwrap();
    let mut env = started(&lib);
    env.start_daemon();
    let client = env.client().await;
    let exe = root(&env).join("elsewhere/mine/run");
    let slug = add_local(&client, "Mine", &exe, "linux-native").await;

    let files = plan(&client, &slug).await.files.unwrap();
    assert!(!files.removable);
    assert!(files.reason.unwrap().contains("did not install"));

    let refused = remove(&client, &slug, true).await;
    assert!(
        matches!(
            refused,
            Err(ClientError::Remote(SableError::Conflict { .. }))
        ),
        "{refused:?}"
    );
    assert!(exe.is_file());
    remove(&client, &slug, false).await.unwrap();
    assert!(exe.is_file());
    assert!(client.list_games().await.unwrap().is_empty());
    std::fs::remove_dir_all(&lib).unwrap();
}

#[tokio::test]
async fn a_directory_another_game_uses_is_kept() {
    let lib = Utf8PathBuf::from_path_buf(tempfile::tempdir().unwrap().keep()).unwrap();
    let mut env = started(&lib);
    env.start_daemon();
    let client = env.client().await;
    let slug = install(&env, &client, "Shared Base", 1).await;
    let dir = lib.join("shared-base");
    add_local(
        &client,
        "Mod Tool",
        &dir.join("tools/modtool"),
        "linux-native",
    )
    .await;

    let files = plan(&client, &slug).await.files.unwrap();
    assert!(!files.removable);
    assert!(files.reason.unwrap().contains("Mod Tool"));
    assert!(remove(&client, &slug, true).await.is_err());
    assert!(dir.join("run").is_file());
    std::fs::remove_dir_all(&lib).unwrap();
}

#[tokio::test]
async fn running_games_are_not_removed() {
    let lib = Utf8PathBuf::from_path_buf(tempfile::tempdir().unwrap().keep()).unwrap();
    let mut env = started(&lib);
    env.start_daemon();
    let client = env.client().await;
    let slug = install(&env, &client, "Long Run", 30).await;
    let watcher = env.client().await;
    let mut events = watcher
        .subscribe(Subscription {
            logs: LogFilter::None,
        })
        .await
        .unwrap();
    let session = client.launch(slug.clone(), None).await.unwrap();
    loop {
        if let Some(Event::Session(s)) = events.recv().await
            && s.id == session.id
            && s.state == SessionState::Running
        {
            break;
        }
    }
    assert!(plan(&client, &slug).await.running);
    let refused = remove(&client, &slug, true).await;
    assert!(
        matches!(
            refused,
            Err(ClientError::Remote(SableError::AlreadyRunning { .. }))
        ),
        "{refused:?}"
    );
    assert!(lib.join("long-run/run").is_file());
    client.ack(Request::Stop { game: slug }).await.unwrap();
    std::fs::remove_dir_all(&lib).ok();
}

#[tokio::test]
async fn a_prefix_sable_created_goes_while_the_game_files_stay() {
    let lib = Utf8PathBuf::from_path_buf(tempfile::tempdir().unwrap().keep()).unwrap();
    let mut env = started(&lib);
    let wine = env.root.join("data/sable/runtimes/wine/fake/bin");
    std::fs::create_dir_all(&wine).unwrap();
    for (name, body) in [
        ("wine", "#!/bin/sh\nexit 0\n"),
        ("wineserver", "#!/bin/sh\nexit 0\n"),
    ] {
        std::fs::write(wine.join(name), body).unwrap();
        std::fs::set_permissions(wine.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    env.start_daemon();
    let client = env.client().await;
    let exe = root(&env).join("elsewhere/wingame/Game.exe");
    let slug = add_local(&client, "Win Game", &exe, "wine").await;
    let prefix = root(&env).join("data/sable/prefixes").join(&slug);
    // The prefix appears when the game first runs.
    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::None,
        })
        .await
        .unwrap();
    let session = client.launch(slug.clone(), None).await.unwrap();
    loop {
        if let Some(Event::Session(s)) = events.recv().await
            && s.id == session.id
            && s.state.is_terminal()
        {
            break;
        }
    }
    assert!(prefix.is_dir());

    let plan = plan(&client, &slug).await;
    assert!(!plan.files.unwrap().removable);
    let p = plan.prefix.unwrap();
    assert_eq!(p.path, prefix);
    assert!(p.removable, "{:?}", p.reason);

    remove(&client, &slug, true).await.unwrap();
    gone(&prefix).await;
    assert!(exe.is_file());
    std::fs::remove_dir_all(&lib).unwrap();
}

#[tokio::test]
async fn trash_left_by_an_interrupted_uninstall_is_cleaned_up() {
    let lib = Utf8PathBuf::from_path_buf(tempfile::tempdir().unwrap().keep()).unwrap();
    let trash = lib.join(".sable-trash-01abc-old-game");
    std::fs::create_dir_all(trash.join("data")).unwrap();
    std::fs::write(trash.join("data/big.pak"), b"x").unwrap();
    let keep = lib.join("other-game");
    std::fs::create_dir_all(&keep).unwrap();
    let mut env = started(&lib);
    env.start_daemon();
    let _client = env.client().await;
    gone(&trash).await;
    assert!(keep.is_dir());
    std::fs::remove_dir_all(&lib).unwrap();
}

#[tokio::test]
async fn deleting_files_forgets_cloud_sync_state() {
    let lib = Utf8PathBuf::from_path_buf(tempfile::tempdir().unwrap().keep()).unwrap();
    let mut env = started(&lib);
    env.start_daemon();
    let client = env.client().await;
    let slug = install(&env, &client, "Cloudy", 1).await;
    let id = client.list_games().await.unwrap()[0].id;
    let state = root(&env).join(format!("data/sable/cloud/{id}.json"));
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, "{\"files\":{}}").unwrap();

    remove(&client, &slug, true).await.unwrap();
    assert!(!state.exists());
    std::fs::remove_dir_all(&lib).unwrap();
}
