//! GOG end to end through a real `sabled`: sign-in, library sync, depot install,
//! launch, and cloud save conflict protection, against a mock GOG service.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use camino::Utf8PathBuf;
use common::Env;
use md5::{Digest, Md5};
use sable_core::records::SnapshotTrigger;
use sable_core::{SableError, SessionState};
use sable_ipc::client::ClientError;
use sable_ipc::{Event, Request, Response, Subscription};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn md5_hex(data: &[u8]) -> String {
    format!("{:x}", Md5::digest(data))
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

async fn mock_gog(server: &MockServer) {
    let token = |access: &str| {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": access, "refresh_token": "refresh", "expires_in": 3600, "user_id": "4242"
        }))
    };
    Mock::given(path("/token"))
        .and(query_param("grant_type", "authorization_code"))
        .respond_with(token("account"))
        .mount(server)
        .await;
    Mock::given(path("/token"))
        .and(query_param("without_new_session", "1"))
        .respond_with(token("game"))
        .mount(server)
        .await;
    Mock::given(path("/account/getFilteredProducts")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "totalPages": 1,
        "products": [{"id": 1207664663, "title": "Tiny Linux Game", "slug": "tiny", "isGame": true, "image": "//images/x", "worksOn": {"Linux": true, "Windows": true}}]
    }))).mount(server).await;

    let script = b"#!/bin/sh\necho \"tiny game running\"\n".to_vec();
    let chunk = zlib(&script);
    let (md5, cmd5) = (md5_hex(&script), md5_hex(&chunk));
    Mock::given(path(format!("/cdn/{}/{}/{cmd5}", &cmd5[..2], &cmd5[2..4])))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(chunk.clone()))
        .mount(server)
        .await;
    let depot = serde_json::json!({"depot": {"items": [{"type": "DepotFile", "path": "start.sh", "flags": ["executable"],
        "chunks": [{"md5": md5, "size": script.len(), "compressedMd5": cmd5, "compressedSize": chunk.len()}]}]}});
    let hash = "0123456789abcdef0123456789abcdef";
    Mock::given(path(format!("/content-system/v2/meta/01/23/{hash}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_bytes(zlib(&serde_json::to_vec(&depot).unwrap())),
        )
        .mount(server)
        .await;
    let build = serde_json::json!({"installDirectory": "Tiny", "clientId": "5555", "clientSecret": "s3cret", "depots": [{"manifest": hash, "languages": ["*"]}]});
    Mock::given(path("/build/tiny"))
        .respond_with(
            ResponseTemplate::new(200).set_body_bytes(zlib(&serde_json::to_vec(&build).unwrap())),
        )
        .mount(server)
        .await;
    Mock::given(path("/products/1207664663/os/linux/builds"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"items": [
                {"build_id": "b1", "generation": 2, "link": format!("{}/build/tiny", server.uri())}
            ]})),
        )
        .mount(server)
        .await;
    Mock::given(path("/products/1207664663/secure_link"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"urls": [
                {"url_format": "{b}/cdn", "parameters": {"b": server.uri()}}
            ]})),
        )
        .mount(server)
        .await;

    Mock::given(path("/components/galaxy_client/clients/5555")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "content": {"Linux": {"cloudStorage": {"enabled": true, "locations": [{"name": "saves", "location": "<?INSTALL?>/saves"}]}}}
    }))).mount(server).await;
    Mock::given(method("GET")).and(path("/v1/4242/5555")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
        {"name": "saves/slot.sav", "hash": md5_hex(b"cloud copy"), "last_modified": "2026-01-01T00:00:00+00:00"}
    ]))).mount(server).await;
    Mock::given(method("GET"))
        .and(path("/v1/4242/5555/saves/slot.sav"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"cloud copy".to_vec()))
        .mount(server)
        .await;
}

async fn wait_done(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>,
    task: &str,
) -> (Option<String>, Option<String>) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::InstallDone {
            task_id,
            game,
            error,
        } = event
            && task_id == task
        {
            return (game, error);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gog_sign_in_sync_install_launch_and_cloud_conflict() {
    let server = MockServer::start().await;
    mock_gog(&server).await;
    let mut env = Env::new();
    let library = env.root.join("library");
    env.extra_env = vec![
        ("SABLE_GOG_API".into(), server.uri()),
        ("SABLE_SECRET_STORE".into(), "memory".into()),
        (
            "SABLE_LIBRARY_DIR".into(),
            library.to_string_lossy().into_owned(),
        ),
    ];
    env.start_daemon();
    let client = env.client().await;

    let url = client
        .call(Request::StoreLoginUrl {
            store: "gog".into(),
        })
        .await
        .unwrap();
    assert!(matches!(url, Response::LoginUrl(Some(u)) if u.contains("client_id=")));
    client
        .ack(Request::StoreLogin {
            store: "gog".into(),
            code: "https://embed.gog.com/on_login_success?origin=client&code=xyz".into(),
        })
        .await
        .unwrap();
    let Response::Imported(summary) = client
        .call(Request::StoreSync {
            store: "gog".into(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(summary.added, ["Tiny Linux Game"]);
    let Response::Imported(again) = client
        .call(Request::StoreSync {
            store: "gog".into(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!((again.added.len(), again.unchanged), (0, 1));

    let mut events = client.subscribe(Subscription::default()).await.unwrap();
    let Response::Task(task) = client
        .call(Request::StoreInstall {
            game: "tiny-linux-game".into(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let (game, error) = wait_done(&mut events, &task).await;
    assert_eq!(error, None);
    assert_eq!(game.as_deref(), Some("tiny-linux-game"));
    let install_dir = library.join("tiny-linux-game");
    assert!(install_dir.join("start.sh").is_file());

    // A local save that differs from the cloud copy, with no sync history: a conflict.
    std::fs::create_dir_all(install_dir.join("saves")).unwrap();
    std::fs::write(install_dir.join("saves/slot.sav"), b"local copy").unwrap();

    let info = client.launch("tiny-linux-game".into(), None).await.unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::Session(s) = event
            && s.id == info.id
            && s.state.is_terminal()
        {
            assert_eq!(s.state, SessionState::Exited);
            break;
        }
    }
    let session = env.db().session(info.id).await;
    let log = std::fs::read_to_string(&session.log_path).unwrap();
    assert!(log.contains("tiny game running"), "{log}");
    assert!(log.contains("kept the local copies"), "{log}");
    assert_eq!(
        std::fs::read(install_dir.join("saves/slot.sav")).unwrap(),
        b"local copy"
    );

    let detail = client.get_game("tiny-linux-game".into()).await.unwrap();
    assert!(
        detail
            .snapshots
            .iter()
            .any(|s| s.trigger == SnapshotTrigger::CloudConflict),
        "{:?}",
        detail.snapshots
    );
    let source = detail.sources.iter().find(|s| s.provider == "gog").unwrap();
    assert_eq!(source.metadata["client_id"], "5555");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn store_install_refuses_an_existing_folder() {
    let mut env = Env::new();
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let library = root.join("library");
    env.extra_env = vec![
        ("SABLE_LIBRARY_DIR".into(), library.to_string()),
        ("SABLE_SECRET_STORE".into(), "memory".into()),
    ];
    let tools = root.join("data/sable/tools");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::write(
        tools.join("legendary"),
        "#!/bin/sh\ncase \"$1\" in\n  list) echo '[{\"app_name\":\"Hades\",\"app_title\":\"Hades\"}]' ;;\n  \
         install) mkdir -p \"$5\" && echo game > \"$5/Hades.exe\" ;;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(
        tools.join("legendary"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let existing = library.join("hades");
    std::fs::create_dir_all(&existing).unwrap();
    std::fs::write(existing.join("my-mods.txt"), b"user data").unwrap();
    env.start_daemon();
    let client = env.client().await;
    client
        .call(Request::StoreSync {
            store: "epic".into(),
        })
        .await
        .unwrap();

    let refused = client
        .call(Request::StoreInstall {
            game: "hades".into(),
        })
        .await;
    assert!(
        matches!(
            refused,
            Err(ClientError::Remote(SableError::AlreadyExists { .. }))
        ),
        "{refused:?}"
    );
    let detail = client.get_game("hades".into()).await.unwrap();
    assert!(!detail.game.install_dir_managed);
    assert_eq!(
        std::fs::read(existing.join("my-mods.txt")).unwrap(),
        b"user data"
    );
}
