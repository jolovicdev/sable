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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn epic_install_creates_the_launch_target_legendary_recorded() {
    let mut env = Env::new();
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let library = root.join("library");
    let config = root.join("legendary-config");
    env.extra_env = vec![
        ("SABLE_LIBRARY_DIR".into(), library.to_string()),
        ("SABLE_SECRET_STORE".into(), "memory".into()),
        ("LEGENDARY_CONFIG_PATH".into(), config.to_string()),
    ];
    let tools = root.join("data/sable/tools");
    std::fs::create_dir_all(&tools).unwrap();
    // `install <app> -y --game-folder <dir>` writes the game and legendary's record of it.
    std::fs::write(
        tools.join("legendary"),
        format!(
            "#!/bin/sh\ncase \"$1\" in\n  list) echo '[{{\"app_name\":\"Sugar\",\"app_title\":\"Hades\"}}]' ;;\n  \
             install) mkdir -p \"$5/x64\" {config} && echo game > \"$5/x64/Hades.exe\" && \
             printf '{{\"Sugar\": {{\"install_path\": \"%s\", \"executable\": \"x64\\\\\\\\Hades.exe\", \
             \"launch_parameters\": \"-vulkan\"}}}}' \"$5\" > {config}/installed.json ;;\nesac\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        tools.join("legendary"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    env.start_daemon();
    let client = env.client().await;
    client
        .call(Request::StoreSync {
            store: "epic".into(),
        })
        .await
        .unwrap();

    let mut events = client.subscribe(Subscription::default()).await.unwrap();
    let Response::Task(task) = client
        .call(Request::StoreInstall {
            game: "hades".into(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let (game, error) = wait_done(&mut events, &task).await;
    assert_eq!(error, None);
    assert_eq!(game.as_deref(), Some("hades"));

    let detail = client.get_game("hades".into()).await.unwrap();
    let [target] = detail.targets.as_slice() else {
        panic!("{:?}", detail.targets)
    };
    assert_eq!(target.executable, "x64/Hades.exe");
    assert_eq!(target.args, ["-vulkan"]);
    assert_eq!(detail.game.default_target_id, Some(target.id));
    assert!(
        target
            .resolved_executable(detail.game.install_dir.as_deref())
            .is_file()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn services_artwork_metadata_achievements_and_sandbox_end_to_end() {
    let server = MockServer::start().await;
    let png_bytes = {
        let mut buf = Vec::new();
        let img = [
            0x89u8, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d,
            0xb0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        buf.extend_from_slice(&img);
        buf
    };

    Mock::given(path("/api/storesearch/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [{"id": 292030, "name": "The Witcher 3"}]
        })))
        .mount(&server)
        .await;
    Mock::given(path("/steam/apps/292030/library_600x900.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(png_bytes.clone()))
        .mount(&server)
        .await;
    Mock::given(path("/api/appdetails"))
        .and(query_param("appids", "292030"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "292030": {
                "success": true,
                "data": {
                    "short_description": "<p>Monster hunting RPG.</p>",
                    "developers": ["CD PROJEKT RED"],
                    "publishers": ["CD PROJEKT RED"],
                    "genres": [{"description": "RPG"}],
                    "release_date": {"date": "18 May, 2015"},
                    "metacritic": {"score": 93}
                }
            }
        })))
        .mount(&server)
        .await;
    Mock::given(path("/api/v1/reports/summaries/292030.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "tier": "platinum",
            "confidence": "strong"
        })))
        .mount(&server)
        .await;
    Mock::given(path("/saleaction/ajaxgetdeckappcompatibilityreport"))
        .and(query_param("nAppID", "292030"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "success": 1,
            "results": {"resolved_category": 3}
        })))
        .mount(&server)
        .await;
    Mock::given(path(
        "/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/",
    ))
    .and(query_param("gameid", "292030"))
    .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "achievementpercentages": {
            "achievements": [{"name": "ACH_ONE", "percent": 55.5}]
        }
    })))
    .mount(&server)
    .await;

    let mut env = Env::new();
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let steam_root = root.join("home/.local/share/Steam");
    std::fs::create_dir_all(steam_root.join("steamapps")).unwrap();
    let stats_dir = steam_root.join("appcache/stats");
    std::fs::create_dir_all(&stats_dir).unwrap();

    // Minimal Steam binary VDF schema + user stats for appid 292030.
    let schema = sable_providers::vdf::Bin::Map(vec![(
        "292030".into(),
        sable_providers::vdf::Bin::Map(vec![(
            "stats".into(),
            sable_providers::vdf::Bin::Map(vec![(
                "1".into(),
                sable_providers::vdf::Bin::Map(vec![(
                    "bits".into(),
                    sable_providers::vdf::Bin::Map(vec![(
                        "0".into(),
                        sable_providers::vdf::Bin::Map(vec![
                            (
                                "name".into(),
                                sable_providers::vdf::Bin::Str("ACH_ONE".into()),
                            ),
                            (
                                "display".into(),
                                sable_providers::vdf::Bin::Map(vec![(
                                    "name".into(),
                                    sable_providers::vdf::Bin::Map(vec![(
                                        "english".into(),
                                        sable_providers::vdf::Bin::Str(
                                            "Lilac and Gooseberries".into(),
                                        ),
                                    )]),
                                )]),
                            ),
                        ]),
                    )]),
                )]),
            )]),
        )]),
    )]);
    std::fs::write(
        stats_dir.join("UserGameStatsSchema_292030.bin"),
        sable_providers::vdf::write_binary(&schema),
    )
    .unwrap();
    let user_stats = sable_providers::vdf::Bin::Map(vec![(
        "292030".into(),
        sable_providers::vdf::Bin::Map(vec![(
            "stats".into(),
            sable_providers::vdf::Bin::Map(vec![(
                "1".into(),
                sable_providers::vdf::Bin::Map(vec![(
                    "data".into(),
                    sable_providers::vdf::Bin::Int(1),
                )]),
            )]),
        )]),
    )]);
    std::fs::write(
        stats_dir.join("UserGameStats_1_292030.bin"),
        sable_providers::vdf::write_binary(&user_stats),
    )
    .unwrap();

    let game_bin = root.join("home/witcher.sh");
    std::fs::create_dir_all(game_bin.parent().unwrap()).unwrap();
    std::fs::write(&game_bin, "#!/bin/sh\n").unwrap();
    let local_art = root.join("home/cover.png");
    std::fs::write(&local_art, &png_bytes).unwrap();

    env.extra_env = vec![
        ("SABLE_SECRET_STORE".into(), "memory".into()),
        ("SABLE_STEAM_STORE_API".into(), server.uri()),
        ("SABLE_PROTONDB_API".into(), server.uri()),
        ("SABLE_STEAM_CDN".into(), server.uri()),
        ("SABLE_STEAM_WEB_API".into(), server.uri()),
        ("SABLE_GOG_API".into(), server.uri()),
        ("SABLE_GOG_CATALOG_API".into(), server.uri()),
    ];
    env.start_daemon();
    let client = env.client().await;

    // 1. Service login / list / logout.
    client
        .ack(Request::StoreLogin {
            store: "steamgriddb".into(),
            code: "sgdb-key".into(),
        })
        .await
        .unwrap();
    client
        .ack(Request::StoreLogin {
            store: "retroachievements".into(),
            code: "alice:ra-key".into(),
        })
        .await
        .unwrap();
    client
        .ack(Request::StoreLogin {
            store: "steam-web".into(),
            code: "76561198000000000:web-key".into(),
        })
        .await
        .unwrap();
    let services = client.list_services().await.unwrap();
    assert_eq!(services.len(), 7);
    assert!(
        services
            .iter()
            .find(|s| s.id == "steamgriddb")
            .unwrap()
            .connected
    );
    assert_eq!(
        services
            .iter()
            .find(|s| s.id == "retroachievements")
            .unwrap()
            .detail
            .as_deref(),
        Some("alice")
    );
    client.service_logout("steam-web".into()).await.unwrap();
    let services = client.list_services().await.unwrap();
    assert!(
        !services
            .iter()
            .find(|s| s.id == "steam-web")
            .unwrap()
            .connected
    );

    // 2. Add game + search artwork + set manual media + enable sandbox.
    client
        .add_local_game(sable_ipc::AddLocalGame {
            title: "The Witcher 3".into(),
            executable: game_bin,
            runner: "linux-native".into(),
            platform: None,
            args: vec![],
            working_dir: None,
            install_dir: None,
            sandbox: None,
        })
        .await
        .unwrap();

    let candidates = client
        .search_artwork(
            "The Witcher 3".into(),
            sable_core::records::MediaKind::Cover,
            Some("292030".into()),
        )
        .await
        .unwrap();
    assert!(!candidates.is_empty());
    assert!(
        candidates[0]
            .thumb_path
            .as_ref()
            .is_some_and(|p| p.is_file())
    );

    client
        .set_media(
            "the-witcher-3".into(),
            sable_core::records::MediaKind::Cover,
            sable_ipc::MediaInput::LocalFile(local_art),
        )
        .await
        .unwrap();

    // 3. Explicit metadata refresh + achievements sync + sandbox config.
    client
        .refresh_metadata(Some("the-witcher-3".into()))
        .await
        .unwrap();
    client
        .sync_achievements(Some("the-witcher-3".into()))
        .await
        .unwrap();
    client
        .ack(Request::SetConfig {
            scope: sable_ipc::ConfigScopeRef::Global,
            patch: sable_core::ConfigPatch {
                sandbox: Some(sable_core::SandboxSpec {
                    enabled: true,
                    ..sable_core::SandboxSpec::default()
                }),
                ..sable_core::ConfigPatch::default()
            },
        })
        .await
        .unwrap();

    let detail = client.get_game("the-witcher-3".into()).await.unwrap();
    assert_eq!(detail.game.release_year, Some(2015));
    let meta = detail.metadata.unwrap();
    assert_eq!(meta.summary.as_deref(), Some("Monster hunting RPG."));
    assert_eq!(meta.protondb_tier.as_deref(), Some("platinum"));
    assert_eq!(meta.steam_deck_status.as_deref(), Some("verified"));
    assert_eq!(meta.steam_appid.as_deref(), Some("292030"));
    assert_eq!(detail.achievements.len(), 1);
    assert!(detail.achievements[0].unlocked);
    assert_eq!(detail.achievements[0].rarity_percent, Some(55.5));
    assert_eq!(
        detail
            .media
            .iter()
            .find(|m| m.kind == sable_core::records::MediaKind::Cover)
            .unwrap()
            .source,
        "manual"
    );

    let summaries = client.list_games().await.unwrap();
    let sum = summaries
        .iter()
        .find(|g| g.slug == "the-witcher-3")
        .unwrap();
    assert_eq!(sum.protondb_tier.as_deref(), Some("platinum"));
    assert_eq!((sum.achievements_unlocked, sum.achievements_total), (1, 1));
    assert!(sum.sandbox_enabled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn media_hardening_metadata_preservation_ra_automatch_and_concurrent_sync() {
    let server = MockServer::start().await;
    let png_bytes = vec![
        0x89u8, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8,
        0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    // Artwork search with >12 candidates + HTML payload rejection + valid image caching.
    Mock::given(path("/api/storesearch/"))
        .and(query_param("term", "Game 10"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [
                {"id": 10, "name": "Game 10"},
                {"id": 11, "name": "Game 11"},
                {"id": 12, "name": "Game 12"}
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(path("/api/storesearch/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": []
        })))
        .mount(&server)
        .await;
    Mock::given(path("/games/steam/10"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": {"id": 1000}})),
        )
        .mount(&server)
        .await;
    let sgdb_items: Vec<serde_json::Value> = (1..=12)
        .map(|i| {
            serde_json::json!({
                "url": format!("{}/art/{i}.png", server.uri()),
                "thumb": format!("{}/art/{i}.png", server.uri())
            })
        })
        .collect();
    Mock::given(path("/grids/game/1000"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": sgdb_items
        })))
        .mount(&server)
        .await;
    Mock::given(path("/steam/apps/10/library_600x900.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"<html>error</html>".to_vec()))
        .mount(&server)
        .await;
    Mock::given(path("/steam/apps/11/library_600x900.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(png_bytes.clone()))
        .mount(&server)
        .await;
    Mock::given(path("/art/1.png"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(png_bytes.clone()))
        .mount(&server)
        .await;
    Mock::given(path("/bad-manual.png"))
        .respond_with(
            ResponseTemplate::new(200).set_body_bytes(b"<html>not an image</html>".to_vec()),
        )
        .mount(&server)
        .await;
    Mock::given(path("/good-manual.png"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(png_bytes.clone()))
        .mount(&server)
        .await;

    // Metadata 429 while scoped guard is active, then valid response once dropped.
    let rate_limit_guard = Mock::given(path("/api/appdetails"))
        .and(query_param("appids", "10"))
        .respond_with(ResponseTemplate::new(429))
        .mount_as_scoped(&server)
        .await;
    Mock::given(path("/api/appdetails"))
        .and(query_param("appids", "10"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "10": {
                "success": true,
                "data": {
                    "short_description": "Verified summary",
                    "release_date": {"date": "10 Oct, 2022"}
                }
            }
        })))
        .mount(&server)
        .await;
    Mock::given(path("/api/v1/reports/summaries/10.json"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(path("/saleaction/ajaxgetdeckappcompatibilityreport"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    // Steam Web API achievements + rarity.
    Mock::given(path("/ISteamUserStats/GetPlayerAchievements/v1/"))
        .and(query_param("appid", "10"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "playerstats": {
                "success": true,
                "achievements": [{"apiname": "WEB_1", "achieved": 1, "unlocktime": 1_700_000_001}]
            }
        })))
        .mount(&server)
        .await;
    Mock::given(path("/ISteamUserStats/GetSchemaForGame/v2/"))
        .and(query_param("appid", "10"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "game": {
                "availableGameStats": {
                    "achievements": [{
                        "name": "WEB_1",
                        "displayName": "Web Unlocked",
                        "description": "Fetched via Steam Web API"
                    }]
                }
            }
        })))
        .mount(&server)
        .await;
    Mock::given(path(
        "/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/",
    ))
    .and(query_param("gameid", "10"))
    .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "achievementpercentages": {
            "achievements": [{"name": "WEB_1", "percent": 33.25}]
        }
    })))
    .mount(&server)
    .await;

    // RetroAchievements auto-match + progress.
    Mock::given(path("/API/API_GetGameList.php"))
        .and(query_param("i", "21"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"ID": 2701, "Title": "Shadow of the Colossus"}
        ])))
        .mount(&server)
        .await;
    Mock::given(path("/API/API_GetGameInfoAndUserProgress.php"))
        .and(query_param("g", "2701"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "NumDistinctPlayersCasual": 100,
            "Achievements": {
                "55": {
                    "ID": 55,
                    "Title": "First Colossus",
                    "NumAwarded": 40,
                    "DateEarned": "2025-02-01 12:00:00"
                }
            }
        })))
        .mount(&server)
        .await;

    // GOG token + library for concurrent sync test.
    Mock::given(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "tok", "refresh_token": "ref", "expires_in": 3600, "user_id": "4242"
        })))
        .mount(&server)
        .await;
    Mock::given(path("/account/getFilteredProducts"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "totalPages": 1,
            "products": [{"id": 987654, "title": "Concurrent GOG Game", "slug": "concurrent", "isGame": true, "worksOn": {"Linux": true, "Windows": true}}]
        })))
        .mount(&server)
        .await;

    let mut env = Env::new();
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let bin_one = root.join("home/game1.sh");
    let bin_two = root.join("home/game2.sh");
    std::fs::create_dir_all(bin_one.parent().unwrap()).unwrap();
    std::fs::write(&bin_one, "#!/bin/sh\n").unwrap();
    std::fs::write(&bin_two, "#!/bin/sh\n").unwrap();

    env.extra_env = vec![
        ("SABLE_SECRET_STORE".into(), "memory".into()),
        ("SABLE_STEAMGRIDDB_API".into(), server.uri()),
        ("SABLE_STEAM_STORE_API".into(), server.uri()),
        ("SABLE_PROTONDB_API".into(), server.uri()),
        ("SABLE_STEAM_CDN".into(), server.uri()),
        ("SABLE_STEAM_WEB_API".into(), server.uri()),
        ("SABLE_RA_API".into(), server.uri()),
        ("SABLE_GOG_API".into(), server.uri()),
        ("SABLE_GOG_CATALOG_API".into(), server.uri()),
    ];
    env.start_daemon();
    let client = env.client().await;

    client
        .ack(Request::StoreLogin {
            store: "steamgriddb".into(),
            code: "sgdb-key".into(),
        })
        .await
        .unwrap();
    client
        .ack(Request::StoreLogin {
            store: "steam-web".into(),
            code: "76561198000000000:web-key".into(),
        })
        .await
        .unwrap();
    client
        .ack(Request::StoreLogin {
            store: "retroachievements".into(),
            code: "alice:ra-key".into(),
        })
        .await
        .unwrap();
    client
        .ack(Request::StoreLogin {
            store: "gog".into(),
            code: "code123".into(),
        })
        .await
        .unwrap();

    // Concurrent StoreSync must not duplicate the GOG game.
    let (s1, s2) = tokio::join!(
        client.call(Request::StoreSync {
            store: "gog".into()
        }),
        client.call(Request::StoreSync {
            store: "gog".into()
        }),
    );
    let Response::Imported(i1) = s1.unwrap() else {
        panic!();
    };
    let Response::Imported(i2) = s2.unwrap() else {
        panic!();
    };
    assert_eq!(i1.added.len() + i2.added.len(), 1);
    assert_eq!(i1.unchanged + i2.unchanged, 1);

    // Search artwork truncates to 12 and rejects HTML thumbnail bytes.
    let candidates = client
        .search_artwork(
            "Game 10".into(),
            sable_core::records::MediaKind::Cover,
            Some("10".into()),
        )
        .await
        .unwrap();
    assert_eq!(candidates.len(), 12);
    assert!(candidates[0].thumb_path.is_none());
    let thumb_path = candidates[1].thumb_path.as_ref().unwrap();
    assert!(thumb_path.is_file());
    assert_eq!(thumb_path.extension(), Some("png"));
    assert_eq!(
        &std::fs::read(thumb_path).unwrap()[..8],
        b"\x89PNG\r\n\x1a\n"
    );

    // Add a Steam-matched game and check set_media cleanup, metadata non-poisoning, and Steam Web achievements.
    let added = client
        .add_local_game(sable_ipc::AddLocalGame {
            title: "Game 10".into(),
            executable: bin_one,
            runner: "linux-native".into(),
            platform: None,
            args: vec![],
            working_dir: None,
            install_dir: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let media_dir = root
        .join("data/sable/media")
        .join(added.game.id.to_string());

    let bad_media = client
        .set_media(
            "game-10".into(),
            sable_core::records::MediaKind::Cover,
            sable_ipc::MediaInput::Url(format!("{}/bad-manual.png", server.uri())),
        )
        .await;
    assert!(bad_media.is_err());
    assert!(!media_dir.join("manual-src-cover_2x3").exists());

    client
        .set_media(
            "game-10".into(),
            sable_core::records::MediaKind::Cover,
            sable_ipc::MediaInput::Url(format!("{}/good-manual.png", server.uri())),
        )
        .await
        .unwrap();
    assert!(!media_dir.join("manual-src-cover_2x3").exists());

    // First metadata refresh hits 429 -> must propagate the failure AND must NOT poison game_metadata.
    let rate_limited = client.refresh_metadata(Some("game-10".into())).await;
    assert!(
        rate_limited.is_err(),
        "explicit refresh must report provider failure"
    );
    let after_429 = client.get_game("game-10".into()).await.unwrap();
    assert!(after_429.metadata.is_none());
    drop(rate_limit_guard);

    // Mark favorite before second metadata refresh; refresh must preserve favorite while setting release_year.
    client
        .ack(Request::SetFavorite {
            game: "game-10".into(),
            favorite: true,
        })
        .await
        .unwrap();
    client
        .refresh_metadata(Some("game-10".into()))
        .await
        .unwrap();
    let after_ok = client.get_game("game-10".into()).await.unwrap();
    assert!(after_ok.game.favorite);
    assert_eq!(after_ok.game.release_year, Some(2022));
    assert_eq!(
        after_ok.metadata.unwrap().summary.as_deref(),
        Some("Verified summary")
    );

    client
        .sync_achievements(Some("game-10".into()))
        .await
        .unwrap();
    let after_ach = client.get_game("game-10".into()).await.unwrap();
    assert_eq!(after_ach.achievements.len(), 1);
    assert_eq!(after_ach.achievements[0].name, "Web Unlocked");
    assert_eq!(after_ach.achievements[0].rarity_percent, Some(33.25));

    // Add a PS2 game and verify RetroAchievements auto-matching + sync.
    client
        .add_local_game(sable_ipc::AddLocalGame {
            title: "Shadow of the Colossus".into(),
            executable: bin_two,
            runner: "linux-native".into(),
            platform: Some("ps2".into()),
            args: vec![],
            working_dir: None,
            install_dir: None,
            sandbox: None,
        })
        .await
        .unwrap();
    client
        .sync_achievements(Some("shadow-of-the-colossus".into()))
        .await
        .unwrap();
    let sotc = client
        .get_game("shadow-of-the-colossus".into())
        .await
        .unwrap();
    assert!(
        sotc.sources
            .iter()
            .any(|s| s.provider == "retroachievements" && s.external_id == "2701")
    );
    assert_eq!(sotc.achievements.len(), 1);
    assert_eq!(sotc.achievements[0].name, "First Colossus");
    assert!(sotc.achievements[0].unlocked);
}
