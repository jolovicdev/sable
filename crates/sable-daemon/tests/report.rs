//! Diagnostic reports through a real `sabled`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::Env;
use sable_core::config::{ConfigPatch, EnvOp};
use sable_ipc::{AddLocalGame, ConfigScopeRef, Request, Response};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn report_hides_secret_environment_values() {
    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;
    let slug = client
        .add_local_game(AddLocalGame {
            title: "Reported".into(),
            executable: common::bin("timed-game"),
            runner: "linux-native".into(),
            platform: None,
            args: vec![],
            working_dir: None,
            install_dir: None,
            sandbox: None,
        })
        .await
        .unwrap()
        .game
        .slug;
    let mut patch = ConfigPatch::default();
    patch
        .env
        .insert("GOG_TOKEN".into(), EnvOp::set("gog-secret"));
    patch.env.insert("DXVK_HUD".into(), EnvOp::set("fps"));
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Game(slug.clone()),
            patch,
        })
        .await
        .unwrap();

    let Response::Text(report) = client
        .call(Request::DiagnosticReport { game: slug })
        .await
        .unwrap()
    else {
        panic!("unexpected response");
    };
    assert!(!report.contains("gog-secret"), "{report}");
    assert!(report.contains("GOG_TOKEN"), "{report}");
    assert!(report.contains("\"fps\""), "{report}");
}
