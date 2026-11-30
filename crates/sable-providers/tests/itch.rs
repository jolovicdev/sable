#![allow(clippy::unwrap_used, clippy::expect_used)]

use sable_installer::plan::{FileSource, Step};
use sable_installer::template::{Part, Template, Var};
use sable_providers::itch::Itch;
use sable_providers::secrets::MemoryStore;
use sable_providers::store::{StoreInstall, StoreProvider};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn library_pages_and_install_plans_never_embed_the_key() {
    let server = MockServer::start().await;
    let key = |id: u64, title: &str, traits: &[&str]| serde_json::json!({"id": id * 10, "game": {"id": id, "title": title, "classification": "game", "traits": traits, "cover_url": format!("https://img/{id}.png")}});
    Mock::given(path("/profile/owned-keys")).and(query_param("page", "1")).and(header("authorization", "Bearer secret-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"per_page": 2, "owned_keys": [key(1, "Celeste Classic", &["p_linux", "p_windows"]), key(2, "Win Only", &["p_windows"])]})))
        .mount(&server).await;
    Mock::given(path("/profile/owned-keys"))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"per_page": 2, "owned_keys": [key(3, "Third", &[])]}),
        ))
        .mount(&server)
        .await;
    Mock::given(path("/games/1/uploads"))
        .and(query_param("download_key_id", "10"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"uploads": [
                {"id": 77, "filename": "celeste-win.zip", "traits": ["p_windows"]},
                {"id": 78, "filename": "celeste-linux.tar.gz", "traits": ["p_linux"], "build_id": 5}
            ]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/uploads/78/download"))
        .respond_with(ResponseTemplate::new(302).insert_header(
            "location",
            "https://cdn.itch.example/signed/celeste-linux.tar.gz?exp=1",
        ))
        .mount(&server)
        .await;

    let secrets = MemoryStore::default();
    let client = reqwest::Client::new();
    let itch = Itch {
        api: server.uri(),
        client: &client,
        secrets: &secrets,
    };
    itch.exchange_code(" secret-key\n").await.unwrap();
    let games = itch.sync_library().await.unwrap();
    assert_eq!(games.len(), 3);
    assert_eq!(games[0].external_id, "1:10");
    assert!(games[0].linux && games[0].windows);
    assert!(!games[1].linux);

    let StoreInstall::Plan(plan) = itch.plan_install("1:10", "/games/x".into()).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(plan.runner, "linux-native");
    match &plan.files[0].source {
        FileSource::Url { url, filename, .. } => {
            assert_eq!(
                url,
                "https://cdn.itch.example/signed/celeste-linux.tar.gz?exp=1"
            );
            assert_eq!(filename, "celeste-linux.tar.gz");
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(plan.steps[1], Step::ExtractArchive { .. }));
    assert!(
        !serde_json::to_string(&*plan)
            .unwrap()
            .contains("secret-key")
    );
}

#[tokio::test]
async fn upload_filenames_cannot_leave_the_game_dir() {
    let server = MockServer::start().await;
    Mock::given(path("/games/1/uploads"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"uploads": [
                {"id": 78, "filename": "../../.config/autostart/game.desktop", "traits": ["p_linux"]}
            ]})),
        )
        .mount(&server)
        .await;
    Mock::given(path("/uploads/78/download"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "https://cdn.itch.example/f"),
        )
        .mount(&server)
        .await;
    let secrets = MemoryStore::default();
    let client = reqwest::Client::new();
    let itch = Itch {
        api: server.uri(),
        client: &client,
        secrets: &secrets,
    };
    itch.exchange_code("secret-key").await.unwrap();
    let StoreInstall::Plan(plan) = itch.plan_install("1:10", "/games/x".into()).await.unwrap()
    else {
        panic!()
    };
    let FileSource::Url { filename, .. } = &plan.files[0].source else {
        panic!()
    };
    assert_eq!(filename, "game.desktop");
    let Step::CopyOrMerge { dst, .. } = &plan.steps[1] else {
        panic!("{:?}", plan.steps[1])
    };
    assert_eq!(
        dst,
        &Template(vec![
            Part::Var(Var::GameDir),
            Part::Text("/game.desktop".into())
        ])
    );
}
