//! Sessions sharing one Wine prefix: two games, or a game and a Wine tool. The
//! session that started the prefix's `wineserver` must not stop or kill it while
//! another still runs, tools must not count as play, and stopping the wineserver is
//! refused while the prefix is in use unless forced.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use camino::Utf8PathBuf;
use common::Env;
use sable_core::records::{SessionKind, SnapshotTrigger};
use sable_core::{ConfigPatch, SableError, SessionId, SessionState, WineTool};
use sable_ipc::client::Client;
use sable_ipc::client::ClientError;
use sable_ipc::{AddLocalGame, ConfigScopeRef, Event, LogFilter, Request, Subscription};

/// A Wine build whose `wine` starts one long-lived `wineserver` per prefix (as real
/// Wine does) and then runs the "game" for the number of seconds given after the
/// executable. Its `wineserver -k` stops that server.
fn fake_wine(root: &std::path::Path) {
    let bin = root.join("data/sable/runtimes/wine/fake-wine/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let write = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write(
        "wine",
        r#"#!/bin/bash
pidfile="$WINEPREFIX/wineserver.pid"
if ! { [ -f "$pidfile" ] && kill -0 "$(cat "$pidfile")" 2>/dev/null; }; then
    ( exec -a wineserver sleep 120 ) &
    echo $! > "$pidfile"
fi
exec -a game sleep "${2:-1}"
"#,
    );
    write(
        "wineserver",
        r#"#!/bin/bash
pidfile="$WINEPREFIX/wineserver.pid"
case "$1" in
    -k) [ -f "$pidfile" ] && kill "$(cat "$pidfile")" 2>/dev/null ;;
    -w) while [ -f "$pidfile" ] && kill -0 "$(cat "$pidfile")" 2>/dev/null; do sleep 0.05; done ;;
esac
exit 0
"#,
    );
}

async fn add_wine_game(client: &Client, title: &str, prefix: &Utf8PathBuf, secs: &str) -> String {
    let slug = client
        .add_local_game(AddLocalGame {
            title: title.into(),
            executable: {
                let exe = prefix.parent().unwrap().join(format!("{title}.exe"));
                std::fs::write(&exe, b"MZ").unwrap();
                exe
            },
            runner: "wine".into(),
            platform: None,
            args: vec![secs.into()],
            working_dir: None,
            install_dir: None,
            sandbox: None,
        })
        .await
        .unwrap()
        .game
        .slug;
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Game(slug.clone()),
            patch: ConfigPatch {
                prefix_path: Some(prefix.clone()),
                graceful_drain_ms: Some(500),
                ..ConfigPatch::default()
            },
        })
        .await
        .unwrap();
    slug
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn wait_for(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>,
    id: SessionId,
    state: SessionState,
) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = events.recv().await {
            if let Event::Session(s) = event
                && s.id == id
                && s.state == state
            {
                return;
            }
        }
    })
    .await
    .expect("session did not reach the expected state");
}

#[tokio::test]
async fn wineserver_outlives_the_session_that_started_it_while_shared() {
    let mut env = Env::new();
    fake_wine(&env.root);
    env.start_daemon();
    let client = env.client().await;
    let prefix = Utf8PathBuf::from_path_buf(env.root.join("shared-prefix")).unwrap();
    let first = add_wine_game(&client, "First", &prefix, "1").await;
    let second = add_wine_game(&client, "Second", &prefix, "4").await;
    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::None,
        })
        .await
        .unwrap();

    let a = client.launch(first, None).await.unwrap();
    wait_for(&mut events, a.id, SessionState::Running).await;
    let b = client.launch(second, None).await.unwrap();
    wait_for(&mut events, b.id, SessionState::Running).await;
    let server = server_pid(&prefix);

    // The first game ends after a second; its session ends without touching the
    // wineserver it started, which the second game still uses.
    wait_for(&mut events, a.id, SessionState::Exited).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(alive(server), "the shared wineserver was stopped");
    let sable_ipc::Response::Status(status) = client.call(Request::Status).await.unwrap() else {
        panic!("expected a status report");
    };
    assert!(
        status
            .sessions
            .iter()
            .any(|s| s.id == b.id && s.state == SessionState::Running),
        "the second game stopped with the first"
    );

    // The second game ends normally afterwards, and the orphaned hung wineserver is
    // killed once its drain deadline expires.
    wait_for(&mut events, b.id, SessionState::Exited).await;
    assert_eq!(env.db().session(a.id).await.exit_code, Some(0));
    assert_eq!(env.db().session(b.id).await.exit_code, Some(0));
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while alive(server) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !alive(server),
        "orphaned hung wineserver survived after the last session exited"
    );
}

/// Pid of the fake wineserver, once the fake `wine` has started it.
fn server_pid(prefix: &Utf8PathBuf) -> i32 {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(pid) = std::fs::read_to_string(prefix.join("wineserver.pid"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no wineserver started"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn wine_tools_run_next_to_the_game_without_counting_as_play() {
    let mut env = Env::new();
    fake_wine(&env.root);
    env.start_daemon();
    let client = env.client().await;
    let prefix = Utf8PathBuf::from_path_buf(env.root.join("tool-prefix")).unwrap();
    let game = add_wine_game(&client, "Main", &prefix, "3").await;
    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::None,
        })
        .await
        .unwrap();

    let play = client.launch(game.clone(), None).await.unwrap();
    wait_for(&mut events, play.id, SessionState::Running).await;
    let program = prefix.parent().unwrap().join("Patcher.exe");
    std::fs::write(&program, b"MZ").unwrap();
    let tool = client
        .run_wine_tool(
            game.clone(),
            WineTool::Run {
                path: program,
                args: vec!["1".into()],
            },
        )
        .await
        .unwrap();
    assert_eq!(tool.kind, SessionKind::Tool("run".into()));
    // A second play session is still refused while the game runs.
    assert!(client.launch(game.clone(), None).await.is_err());

    wait_for(&mut events, tool.id, SessionState::Exited).await;
    let sable_ipc::Response::Status(status) = client.call(Request::Status).await.unwrap() else {
        panic!("expected a status report");
    };
    assert!(
        status
            .sessions
            .iter()
            .any(|s| s.id == play.id && s.state == SessionState::Running),
        "the game stopped with the tool"
    );
    wait_for(&mut events, play.id, SessionState::Exited).await;

    let tool_row = env.db().session(tool.id).await;
    assert_eq!(tool_row.kind, SessionKind::Tool("run".into()));
    assert_eq!(tool_row.exit_code, Some(0));
    // Playtime is the game session's duration; the tool's session adds nothing.
    let play_row = env.db().session(play.id).await;
    let detail = client.get_game(game).await.unwrap();
    assert!(play_row.duration_seconds >= 3);
    assert!(tool_row.duration_seconds >= 1);
    assert_eq!(detail.game.playtime_seconds, play_row.duration_seconds);

    // SAFETY: stops the fake server this test started.
    unsafe {
        libc::kill(server_pid(&prefix), libc::SIGKILL);
    }
}

#[tokio::test]
async fn stopping_the_wineserver_is_refused_while_the_prefix_is_in_use() {
    let mut env = Env::new();
    fake_wine(&env.root);
    env.start_daemon();
    let client = env.client().await;
    let prefix = Utf8PathBuf::from_path_buf(env.root.join("busy-prefix")).unwrap();
    let game = add_wine_game(&client, "Busy", &prefix, "60").await;
    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::None,
        })
        .await
        .unwrap();
    let play = client.launch(game.clone(), None).await.unwrap();
    wait_for(&mut events, play.id, SessionState::Running).await;
    let server = server_pid(&prefix);

    let refused = client
        .ack(Request::KillWineServer {
            game: game.clone(),
            force: false,
        })
        .await;
    assert!(
        matches!(
            refused,
            Err(ClientError::Remote(SableError::Conflict { .. }))
        ),
        "{refused:?}"
    );
    assert!(alive(server));

    client
        .ack(Request::KillWineServer { game, force: true })
        .await
        .unwrap();
    wait_for(&mut events, play.id, SessionState::Exited).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!alive(server), "the wineserver survived a forced stop");
}

#[tokio::test]
async fn installer_uses_configured_runtime_and_respects_prefix_lock() {
    let mut env = Env::new();
    fake_wine(&env.root);
    // Second fake wine build that records its own marker when invoked.
    let alt = env.root.join("data/sable/runtimes/wine/alt-wine/bin");
    std::fs::create_dir_all(&alt).unwrap();
    for (name, body) in [
        (
            "wine",
            "#!/bin/bash\nmkdir -p \"$WINEPREFIX\"\necho alt-wine >> \"$WINEPREFIX/ran.log\"\nexit 0\n",
        ),
        ("wineserver", "#!/bin/bash\nexit 0\n"),
    ] {
        let p = alt.join(name);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    env.start_daemon();
    let client = env.client().await;
    let prefix = Utf8PathBuf::from_path_buf(env.root.join("inst-prefix")).unwrap();
    // Pin runner:wine to alt-wine.
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Runner("wine".into()),
            patch: ConfigPatch {
                runtime_id: Some("wine:alt-wine".into()),
                ..ConfigPatch::default()
            },
        })
        .await
        .unwrap();

    // Start a game holding `prefix` with `wine:fake-wine`, then verify an installer
    // targeting the same prefix with `wine:alt-wine` is refused by the prefix lock.
    let holder = add_wine_game(&client, "Holder", &prefix, "30").await;
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Game(holder.clone()),
            patch: ConfigPatch {
                prefix_path: Some(prefix.clone()),
                runtime_id: Some("wine:fake-wine".into()),
                graceful_drain_ms: Some(500),
                ..ConfigPatch::default()
            },
        })
        .await
        .unwrap();
    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::None,
        })
        .await
        .unwrap();
    let run = client.launch(holder.clone(), None).await.unwrap();
    wait_for(&mut events, run.id, SessionState::Running).await;

    let script = Utf8PathBuf::from_path_buf(env.root.join("shared.sable.install.toml")).unwrap();
    std::fs::write(
        &script,
        format!(
            "name = \"Shared Inst\"\nrunner = \"wine\"\n\n[[steps]]\naction = \"create_prefix\"\nprefix = \"{prefix}\"\n\n[[steps]]\naction = \"write_file\"\npath = \"$GAMEDIR/app.exe\"\ncontent = \"MZ\"\n\n[game]\nexe = \"$GAMEDIR/app.exe\"\nprefix = \"{prefix}\"\n"
        ),
    )
    .unwrap();
    let task = client
        .install(sable_ipc::InstallRequest {
            source: sable_ipc::InstallSource::File(script.clone()),
            version: None,
            target_dir: Some(Utf8PathBuf::from_path_buf(env.root.join("lib/shared-1")).unwrap()),
            inputs: Default::default(),
            files: Default::default(),
            sandbox: None,
            display_env: Default::default(),
        })
        .await
        .unwrap();
    let err = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(ev) = events.recv().await {
            if let Event::InstallDone { task_id, error, .. } = ev
                && task_id == task
            {
                return error;
            }
        }
        None
    })
    .await
    .unwrap();
    assert!(
        err.as_deref().is_some_and(|e| e.contains("wine:fake-wine")),
        "expected prefix lock conflict, got {err:?}"
    );

    // Stop the holder and retry: now alt-wine runs the install step.
    client
        .ack(Request::KillWineServer {
            game: holder,
            force: true,
        })
        .await
        .unwrap();
    wait_for(&mut events, run.id, SessionState::Exited).await;
    let task2 = client
        .install(sable_ipc::InstallRequest {
            source: sable_ipc::InstallSource::File(script),
            version: None,
            target_dir: Some(Utf8PathBuf::from_path_buf(env.root.join("lib/shared-2")).unwrap()),
            inputs: Default::default(),
            files: Default::default(),
            sandbox: None,
            display_env: Default::default(),
        })
        .await
        .unwrap();
    let err2 = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(ev) = events.recv().await {
            if let Event::InstallDone { task_id, error, .. } = ev
                && task_id == task2
            {
                return error;
            }
        }
        None
    })
    .await
    .unwrap();
    assert_eq!(err2, None);
    assert!(
        std::fs::read_to_string(prefix.join("ran.log"))
            .unwrap()
            .contains("alt-wine")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn re_attached_session_snapshots_prefix_saves_after_exit() {
    let mut env = Env::new();
    fake_wine(&env.root);
    env.start_daemon();
    let client = env.client().await;
    let prefix = Utf8PathBuf::from_path_buf(env.root.join("prefix")).unwrap();
    std::fs::create_dir_all(prefix.join("drive_c/saves")).unwrap();
    std::fs::write(prefix.join("drive_c/saves/slot1.sav"), b"progress").unwrap();
    let slug = add_wine_game(&client, "Saver", &prefix, "2").await;
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Game(slug.clone()),
            patch: ConfigPatch {
                prefix_path: Some(prefix.clone()),
                graceful_drain_ms: Some(500),
                save_paths: Some(vec!["$PREFIX/drive_c/saves".into()]),
                ..ConfigPatch::default()
            },
        })
        .await
        .unwrap();
    let info = client.launch(slug.clone(), None).await.unwrap();
    drop(client);
    tokio::time::sleep(Duration::from_millis(700)).await;
    env.kill_daemon();
    env.start_daemon();
    let client = env.client().await;

    tokio::time::timeout(Duration::from_secs(20), async {
        while client
            .status()
            .await
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.id == info.id)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("session never completed");
    let detail = client.get_game(slug).await.unwrap();
    let session = env.db().session(info.id).await;
    assert!(
        detail
            .snapshots
            .iter()
            .any(|s| s.trigger == SnapshotTrigger::PostExit),
        "{:?}\n{}",
        detail.snapshots,
        std::fs::read_to_string(&session.log_path).unwrap_or_default()
    );
}

#[tokio::test]
async fn sandboxed_shared_prefix_completes_first_game_while_wineserver_serves_second() {
    let probe = std::process::Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--unshare-pid", "--", "/bin/true"])
        .status();
    if !probe.is_ok_and(|s| s.success()) {
        return;
    }

    let mut env = Env::new();
    let bin = env.root.join("data/sable/runtimes/wine/fake-wine/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let write = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write(
        "wine",
        r#"#!/bin/bash
fifo="$WINEPREFIX/wineserver.fifo"
lockfile="$WINEPREFIX/wineserver.lock"
[ -p "$fifo" ] || mkfifo "$fifo" 2>/dev/null || true
(
    exec 9>"$lockfile"
    flock -n 9 || exit 0
    exec -a wineserver bash -c 'read -t 120 < "$1"' wineserver "$fifo"
) &
# Wait briefly until the lock is acquired so the server is definitely up.
sleep 0.1
if [ -n "${3:-}" ]; then
    printf '%s' "$3" > "$HOME/save.txt"
fi
exec -a game sleep "${2:-1}"
"#,
    );
    write(
        "wineserver",
        r#"#!/bin/bash
fifo="$WINEPREFIX/wineserver.fifo"
lockfile="$WINEPREFIX/wineserver.lock"
case "$1" in
    -k)
        if [ -p "$fifo" ]; then
            timeout 1 bash -c 'printf stop\\n > "$1"' _ "$fifo" 2>/dev/null || true
        fi
        ;;
    -w)
        if [ -f "$lockfile" ]; then
            flock "$lockfile" true 2>/dev/null || true
        fi
        ;;
esac
exit 0
"#,
    );

    env.start_daemon();
    let client = env.client().await;
    let prefix = Utf8PathBuf::from_path_buf(env.root.join("sb-shared-prefix")).unwrap();
    let add_sandboxed = |title: &str, secs: &str, save_val: &str| {
        let client = &client;
        let prefix = prefix.clone();
        let title = title.to_string();
        let secs = secs.to_string();
        let save_val = save_val.to_string();
        async move {
            let game_dir = prefix.parent().unwrap().join("games").join(&title);
            std::fs::create_dir_all(&game_dir).unwrap();
            let exe = game_dir.join(format!("{title}.exe"));
            std::fs::write(&exe, b"MZ").unwrap();
            let slug = client
                .add_local_game(AddLocalGame {
                    title,
                    executable: exe,
                    runner: "wine".into(),
                    platform: None,
                    args: vec![secs, save_val],
                    working_dir: None,
                    install_dir: Some(game_dir),
                    sandbox: None,
                })
                .await
                .unwrap()
                .game
                .slug;
            client
                .ack(Request::SetConfig {
                    scope: ConfigScopeRef::Game(slug.clone()),
                    patch: ConfigPatch {
                        prefix_path: Some(prefix),
                        graceful_drain_ms: Some(500),
                        save_paths: Some(vec!["$HOME/save.txt".into()]),
                        sandbox: Some(sable_core::config::SandboxSpec {
                            enabled: true,
                            isolate_home: true,
                            ..sable_core::config::SandboxSpec::default()
                        }),
                        ..ConfigPatch::default()
                    },
                })
                .await
                .unwrap();
            slug
        }
    };

    let first = add_sandboxed("SandboxedFirst", "1", "first-save").await;
    let second = add_sandboxed("SandboxedSecond", "5", "second-save").await;
    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::None,
        })
        .await
        .unwrap();

    let a = client.launch(first.clone(), None).await.unwrap();
    wait_for(&mut events, a.id, SessionState::Running).await;
    let b = client.launch(second, None).await.unwrap();
    wait_for(&mut events, b.id, SessionState::Running).await;

    let server_alive = || {
        use std::os::fd::AsRawFd;
        let Ok(f) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(prefix.join("wineserver.lock"))
        else {
            return false;
        };
        // SAFETY: flock on an owned file descriptor is safe.
        let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            // SAFETY: unlock before closing.
            unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_UN) };
            false
        } else {
            true
        }
    };
    assert!(server_alive(), "shared wineserver did not start");

    // Game 1 finishes after ~1s and must complete promptly while Game 2 is still Running.
    tokio::time::timeout(
        Duration::from_secs(3),
        wait_for(&mut events, a.id, SessionState::Exited),
    )
    .await
    .expect("first sandboxed game stayed stuck waiting for shared wineserver");

    let first_detail = client.get_game(first).await.unwrap();
    assert!(
        first_detail
            .snapshots
            .iter()
            .any(|s| s.trigger == SnapshotTrigger::PostExit),
        "first game post-exit snapshot was delayed or missing"
    );
    let first_row = env.db().session(a.id).await;
    assert_eq!(first_row.exit_code, Some(0));
    assert!(
        first_row.duration_seconds <= 3,
        "first game accumulated extra playtime: {}s",
        first_row.duration_seconds
    );

    // Shared wineserver and Game 2 must still be alive right after Game 1 finishes.
    assert!(server_alive(), "shared wineserver died when game 1 exited");
    let sable_ipc::Response::Status(status) = client.call(Request::Status).await.unwrap() else {
        panic!("expected a status report");
    };
    assert!(
        status
            .sessions
            .iter()
            .any(|s| s.id == b.id && s.state == SessionState::Running),
        "second sandboxed game did not stay running"
    );

    // Once Game 2 exits, release_and_drain tears down the shared wineserver cleanly.
    wait_for(&mut events, b.id, SessionState::Exited).await;
    assert_eq!(env.db().session(b.id).await.exit_code, Some(0));
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    while server_alive() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !server_alive(),
        "shared wineserver survived after second sandboxed game exited"
    );
}

#[tokio::test]
async fn sandboxed_install_refuses_active_shared_prefix() {
    let mut env = Env::new();
    fake_wine(&env.root);
    env.start_daemon();
    let client = env.client().await;
    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::None,
        })
        .await
        .unwrap();

    let prefix = Utf8PathBuf::from_path_buf(env.root.join("shared-sb-install-pfx")).unwrap();
    let holder = add_wine_game(&client, "SharedHolder", &prefix, "30").await;
    let run = client.launch(holder.clone(), None).await.unwrap();
    wait_for(&mut events, run.id, SessionState::Running).await;

    let script = Utf8PathBuf::from_path_buf(env.root.join("sb-shared.sable.install.toml")).unwrap();
    std::fs::write(
        &script,
        format!(
            "name = \"Sandboxed Shared Inst\"\nrunner = \"wine\"\n\n[[steps]]\naction = \"create_prefix\"\nprefix = \"{prefix}\"\n\n[[steps]]\naction = \"write_file\"\npath = \"$GAMEDIR/app.exe\"\ncontent = \"MZ\"\n\n[game]\nexe = \"$GAMEDIR/app.exe\"\nprefix = \"{prefix}\"\n"
        ),
    )
    .unwrap();
    let mut lockout = sable_core::config::SandboxSpec::lockout();
    lockout.block_x11 = false;
    let task = client
        .install(sable_ipc::InstallRequest {
            source: sable_ipc::InstallSource::File(script),
            version: None,
            target_dir: Some(
                Utf8PathBuf::from_path_buf(env.root.join("lib/sb-shared-inst")).unwrap(),
            ),
            inputs: Default::default(),
            files: Default::default(),
            sandbox: Some(lockout),
            display_env: Default::default(),
        })
        .await
        .unwrap();
    let err = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(ev) = events.recv().await {
            if let Event::InstallDone { task_id, error, .. } = ev
                && task_id == task
            {
                return error;
            }
        }
        None
    })
    .await
    .unwrap();
    assert!(
        err.as_deref()
            .is_some_and(|e| e.contains("currently in use") && e.contains("wineserver")),
        "expected shared-prefix wineserver refusal, got {err:?}"
    );

    client
        .ack(Request::KillWineServer {
            game: holder,
            force: true,
        })
        .await
        .unwrap();
    wait_for(&mut events, run.id, SessionState::Exited).await;
}
