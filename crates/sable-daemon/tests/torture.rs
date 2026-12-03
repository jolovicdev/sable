//! Real-process supervision tests: a `sabled` binary is started against
//! temporary XDG directories and driven through the IPC client while the
//! simulator binaries from `tests/bins` play the part of games.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::process::Command;
use std::time::{Duration, Instant};

use camino::Utf8PathBuf;
use common::{Env, bin};
use sable_core::{ConfigPatch, SessionId, SessionState};
use sable_ipc::client::Client;
use sable_ipc::{AddLocalGame, ConfigScopeRef, Event, LogFilter, Request, Subscription};

async fn add_game(client: &Client, title: &str, exe: Utf8PathBuf, args: &[&str]) -> String {
    let detail = client
        .add_local_game(AddLocalGame {
            title: title.into(),
            executable: exe,
            runner: "linux-native".into(),
            platform: None,
            args: args.iter().map(|a| a.to_string()).collect(),
            working_dir: None,
            install_dir: None,
            sandbox: None,
        })
        .await
        .unwrap();
    detail.game.slug
}

/// Session state transitions with the time they were observed, relative to launch.
async fn launch_and_trace(
    client: &Client,
    slug: &str,
    timeout: Duration,
) -> (SessionId, Vec<(SessionState, Duration)>) {
    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::None,
        })
        .await
        .unwrap();
    let start = Instant::now();
    let info = client.launch(slug.to_string(), None).await.unwrap();
    let mut trace = vec![(info.state, start.elapsed())];
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let event = tokio::time::timeout_at(deadline, events.recv())
            .await
            .expect("session did not finish in time")
            .expect("event stream closed");
        if let Event::Session(s) = event
            && s.id == info.id
        {
            if trace.last().map(|(st, _)| *st) != Some(s.state) {
                trace.push((s.state, start.elapsed()));
            }
            if s.state.is_terminal() {
                return (info.id, trace);
            }
        }
    }
}

fn first(trace: &[(SessionState, Duration)], state: SessionState) -> Option<Duration> {
    trace.iter().find(|(s, _)| *s == state).map(|(_, t)| *t)
}

fn read_log(path: &camino::Utf8Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn double_forking_launcher_keeps_session_running() {
    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;
    let slug = add_game(&client, "Double Fork", bin("double-fork"), &[]).await;

    let (id, trace) = launch_and_trace(&client, &slug, Duration::from_secs(10)).await;
    let running = first(&trace, SessionState::Running).expect("never ran");
    let draining = first(&trace, SessionState::Draining).expect("never drained");
    let exited = first(&trace, SessionState::Exited).expect("never exited");
    assert!(running < Duration::from_millis(300), "{trace:?}");
    // The launcher exits at 100 ms; the detached game started at launch keeps it alive for 800 ms.
    assert!(draining >= Duration::from_millis(800), "{trace:?}");
    assert!(exited >= draining, "{trace:?}");

    let session = env.db().session(id).await;
    assert_eq!(session.state, SessionState::Exited);
    assert_eq!(session.exit_code, Some(0));
    assert_eq!(session.duration_seconds, 1);
    let log = read_log(&session.log_path);
    assert!(log.contains("launcher exiting"), "{log}");
    assert!(log.contains("game done"), "{log}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn draining_waits_for_wineserver_to_exit_on_its_own() {
    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;
    let slug = add_game(&client, "Wine Drain", bin("fake-wine"), &["700"]).await;

    let (id, trace) = launch_and_trace(&client, &slug, Duration::from_secs(10)).await;
    let draining = first(&trace, SessionState::Draining).expect("never drained");
    let exited = first(&trace, SessionState::Exited).expect("never exited");
    assert!(draining >= Duration::from_millis(180), "{trace:?}");
    assert!(draining < Duration::from_millis(600), "{trace:?}");
    // wineserver starts with the game and lives 700 ms, outlasting the 200 ms foreground.
    assert!(exited >= Duration::from_millis(680), "{trace:?}");
    assert!(exited - draining >= Duration::from_millis(100), "{trace:?}");
    assert!(exited < Duration::from_millis(3000), "{trace:?}");

    let session = env.db().session(id).await;
    assert_eq!(session.exit_code, Some(0));
    let log = read_log(&session.log_path);
    assert!(!log.contains("drain period"), "{log}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hung_wineserver_is_killed_after_drain_deadline() {
    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;
    let slug = add_game(&client, "Wine Hang", bin("fake-wine"), &["60000"]).await;
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Game(slug.clone()),
            patch: ConfigPatch {
                graceful_drain_ms: Some(1000),
                ..ConfigPatch::default()
            },
        })
        .await
        .unwrap();

    let (id, trace) = launch_and_trace(&client, &slug, Duration::from_secs(10)).await;
    let draining = first(&trace, SessionState::Draining).unwrap();
    let exited = first(&trace, SessionState::Exited).unwrap();
    assert!(
        exited - draining >= Duration::from_millis(1000),
        "{trace:?}"
    );
    assert!(exited < Duration::from_millis(3000), "{trace:?}");

    let session = env.db().session(id).await;
    let log = read_log(&session.log_path);
    assert!(log.contains("after the 1000 ms drain period"), "{log}");
    let leftover = Command::new("pgrep")
        .args(["-f", "fake-wine --server 60000"])
        .output()
        .unwrap();
    assert!(leftover.stdout.is_empty(), "wineserver simulator survived");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restarted_daemon_reattaches_and_records_completion() {
    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;
    let slug = add_game(&client, "Timed", bin("timed-game"), &["2000"]).await;

    let start = Instant::now();
    let info = client.launch(slug.clone(), None).await.unwrap();
    drop(client);
    tokio::time::sleep(Duration::from_millis(500).saturating_sub(start.elapsed())).await;
    env.kill_daemon();
    tokio::time::sleep(Duration::from_millis(700).saturating_sub(start.elapsed())).await;
    env.start_daemon();
    let client = env.client().await;

    let status = client.status().await.unwrap();
    let live = status
        .sessions
        .iter()
        .find(|s| s.id == info.id)
        .expect("session was not re-attached");
    assert!(matches!(
        live.state,
        SessionState::Running | SessionState::Bootstrapping
    ));

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = client.status().await.unwrap();
        if !status.sessions.iter().any(|s| s.id == info.id) {
            break;
        }
        assert!(Instant::now() < deadline, "session never completed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let session = env.db().session(info.id).await;
    assert_eq!(session.state, SessionState::Exited);
    assert_eq!(session.exit_code, Some(0));
    assert_eq!(session.duration_seconds, 2);
    assert!(session.failure_reason.is_none());
    let log = read_log(&session.log_path);
    assert!(log.contains("re-attached"), "{log}");
    assert!(log.contains("tick 19"), "{log}");
}

fn rss_kib(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn log_flood_keeps_daemon_bounded_and_responsive() {
    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;
    let slug = add_game(&client, "Flood", bin("log-flood"), &["200000"]).await;
    let pid = env.daemon_pid();
    let baseline = rss_kib(pid);

    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::All,
        })
        .await
        .unwrap();
    let info = client.launch(slug, None).await.unwrap();

    let mut latencies = Vec::new();
    let mut peak_rss = baseline;
    let mut finished = false;
    let deadline = Instant::now() + Duration::from_secs(30);
    while !finished {
        assert!(Instant::now() < deadline, "flood session never finished");
        let t = Instant::now();
        let status = client.status().await.unwrap();
        latencies.push(t.elapsed());
        peak_rss = peak_rss.max(rss_kib(pid));
        finished = !status.sessions.iter().any(|s| s.id == info.id);
        while let Ok(event) = events.try_recv() {
            if let Event::Session(s) = event
                && s.id == info.id
                && s.state.is_terminal()
            {
                finished = true;
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    assert!(
        latencies.len() > 5,
        "too few status samples ({})",
        latencies.len()
    );
    latencies.sort();
    let p95 = latencies[(latencies.len() * 95 / 100).min(latencies.len() - 1)];
    let worst = *latencies.last().unwrap();
    assert!(
        p95 < Duration::from_millis(15) && worst < Duration::from_millis(100),
        "status latency degraded during flood: p95={p95:?}, worst={worst:?}"
    );
    assert!(
        peak_rss < baseline + 64 * 1024,
        "daemon RSS grew from {baseline} KiB to {peak_rss} KiB"
    );

    let session = env.db().session(info.id).await;
    let log = read_log(&session.log_path);
    let flood_lines = log.lines().filter(|l| l.starts_with("fixme:")).count();
    assert_eq!(flood_lines, 200_000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn socket_activation_stays_out_of_games_and_survives_shutdown() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let mut env = Env::new();
    let listener = env.start_daemon_activated();
    let socket_inode = std::fs::metadata(&env.socket).unwrap().ino();
    let client = env.client().await;
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let probe = root.join("probe.sh");
    let report = root.join("probe.txt");
    std::fs::write(
        &probe,
        format!("#!/bin/sh\n{{ env; ls -l /proc/$$/fd; }} > {report}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let slug = add_game(&client, "Probe", probe, &[]).await;
    let (_, trace) = launch_and_trace(&client, &slug, Duration::from_secs(20)).await;
    assert_eq!(trace.last().unwrap().0, SessionState::Exited, "{trace:?}");

    let seen = std::fs::read_to_string(&report).unwrap();
    assert!(!seen.contains("LISTEN_"), "{seen}");
    // The listening socket and anything accepted from it share one inode.
    let listener_inode = std::fs::metadata(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        std::os::fd::AsRawFd::as_raw_fd(&listener)
    ))
    .unwrap()
    .ino();
    assert!(
        !seen.contains(&format!("socket:[{listener_inode}]")),
        "{seen}"
    );

    client.ack(Request::Shutdown).await.unwrap();
    assert!(env.wait_daemon().success());
    assert_eq!(
        std::fs::metadata(&env.socket).unwrap().ino(),
        socket_inode,
        "the socket file systemd created must outlive the daemon"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_during_preparation_cancels_the_launch() {
    use std::os::unix::fs::PermissionsExt;

    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let marker = root.join("launched");
    let game = root.join("game.sh");
    std::fs::write(&game, format!("#!/bin/sh\ntouch {marker}\n")).unwrap();
    std::fs::set_permissions(&game, std::fs::Permissions::from_mode(0o755)).unwrap();
    let slug = add_game(&client, "Slow Start", game, &[]).await;
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Game(slug.clone()),
            patch: ConfigPatch {
                pre_launch_cmd: Some(sable_core::config::HookCommand {
                    program: "sleep".into(),
                    args: vec!["1".into()],
                    working_dir: None,
                    timeout_ms: None,
                }),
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
    let info = client.launch(slug.clone(), None).await.unwrap();
    assert_eq!(info.state, SessionState::Preparing);
    client.ack(Request::Stop { game: slug }).await.unwrap();
    let state = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(Event::Session(s)) = events.recv().await
                && s.id == info.id
                && s.state.is_terminal()
            {
                return s.state;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(state, SessionState::Failed);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!marker.exists(), "the game started after it was stopped");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restarted_daemon_snapshots_launch_time_sandbox_home_after_config_change() {
    use std::os::unix::fs::PermissionsExt;

    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let home_a = root.join("sandbox-home-a");
    let home_b = root.join("sandbox-home-b");
    std::fs::create_dir_all(&home_a).unwrap();
    std::fs::create_dir_all(&home_b).unwrap();
    std::fs::write(home_a.join("slot.sav"), "initial-A").unwrap();
    std::fs::write(home_b.join("slot.sav"), "stale-B").unwrap();

    let game_script = root.join("save-home.sh");
    std::fs::write(
        &game_script,
        "#!/bin/sh\nsleep 1.4\nprintf 'updated-A' > \"$HOME/slot.sav\"\nsleep 0.3\n",
    )
    .unwrap();
    std::fs::set_permissions(&game_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let slug = add_game(&client, "Home Snap", game_script, &[]).await;
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Game(slug.clone()),
            patch: ConfigPatch {
                sandbox_home: Some(home_a.clone()),
                save_paths: Some(vec!["$HOME/slot.sav".into()]),
                ..ConfigPatch::default()
            },
        })
        .await
        .unwrap();

    let info = client.launch(slug.clone(), None).await.unwrap();
    // Wait until the game is running, then repoint sandbox_home to B and restart sabled.
    tokio::time::sleep(Duration::from_millis(350)).await;
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Game(slug.clone()),
            patch: ConfigPatch {
                sandbox_home: Some(home_b.clone()),
                save_paths: Some(vec!["$HOME/slot.sav".into()]),
                ..ConfigPatch::default()
            },
        })
        .await
        .unwrap();
    drop(client);
    env.kill_daemon();
    env.start_daemon();
    let client = env.client().await;

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = client.status().await.unwrap();
        if !status.sessions.iter().any(|s| s.id == info.id) {
            break;
        }
        assert!(Instant::now() < deadline, "session never completed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(
        std::fs::read_to_string(home_a.join("slot.sav")).unwrap(),
        "updated-A"
    );
    let detail = client.get_game(slug).await.unwrap();
    let post_exit = detail
        .snapshots
        .iter()
        .find(|s| s.trigger == sable_core::records::SnapshotTrigger::PostExit)
        .expect("missing PostExit snapshot after daemon restart");

    // Corrupt home_a, restore the PostExit snapshot, and verify it captured home_a's updated save.
    std::fs::write(home_a.join("slot.sav"), "wiped").unwrap();
    client
        .ack(Request::RestoreSnapshot {
            snapshot: post_exit.id,
        })
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(home_a.join("slot.sav")).unwrap(),
        "updated-A"
    );
    assert_eq!(
        std::fs::read_to_string(home_b.join("slot.sav")).unwrap(),
        "stale-B"
    );
}
