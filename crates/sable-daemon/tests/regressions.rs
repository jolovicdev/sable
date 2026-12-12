//! Daemon end-to-end regression tests for artwork rollback, account-scoped
//! achievements, atomic partial config patches, and explicit metadata failures.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use camino::Utf8PathBuf;
use common::Env;
use sable_core::ConfigPatch;
use sable_core::config::{MangoHudSpec, SandboxPatch};
use sable_core::records::MediaKind;
use sable_ipc::{AddLocalGame, ConfigScopeRef, MediaInput, Request, Response};
use wiremock::matchers::{path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Minimal valid 1x1 RGB PNGs with two distinct colors so processed hashes differ.
fn png_red() -> Vec<u8> {
    // 1x1 #FF0000 PNG
    let mut img = Vec::new();
    // Standard valid 1x1 PNG encoded with pure zlib (deflate stored block for 4 bytes: filter=0, R, G, B).
    fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in tag.iter().chain(data.iter()) {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
    }
    img.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    chunk(&mut img, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut enc, &[0, 255, 0, 0]).unwrap();
    let idat = enc.finish().unwrap();
    chunk(&mut img, b"IDAT", &idat);
    chunk(&mut img, b"IEND", &[]);
    img
}

fn png_blue() -> Vec<u8> {
    let mut img = Vec::new();
    fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in tag.iter().chain(data.iter()) {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
    }
    img.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    chunk(&mut img, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut enc, &[0, 0, 64, 255]).unwrap();
    let idat = enc.finish().unwrap();
    chunk(&mut img, b"IDAT", &idat);
    chunk(&mut img, b"IEND", &[]);
    img
}

#[tokio::test]
async fn failed_artwork_db_commit_preserves_existing_cover_and_cleans_orphan() {
    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let exe = root.join("game.sh");
    std::fs::write(&exe, "#!/bin/sh\n").unwrap();

    let added = client
        .add_local_game(AddLocalGame {
            title: "Cover Test".into(),
            executable: exe,
            runner: "linux-native".into(),
            platform: None,
            args: vec![],
            working_dir: None,
            install_dir: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let slug = added.game.slug.clone();

    let first_png = root.join("cover-1.png");
    let second_png = root.join("cover-2.png");
    std::fs::write(&first_png, png_red()).unwrap();
    std::fs::write(&second_png, png_blue()).unwrap();

    client
        .set_media(
            slug.clone(),
            MediaKind::Cover,
            MediaInput::LocalFile(first_png),
        )
        .await
        .unwrap();

    let before = client.get_game(slug.clone()).await.unwrap();
    let original_cover = before
        .media
        .iter()
        .find(|m| m.kind == MediaKind::Cover)
        .expect("initial cover missing")
        .local_path
        .clone();
    assert!(original_cover.is_file());

    // Force the SQLite media_assets update to fail.
    let db_path = Utf8PathBuf::from_path_buf(env.root.join("data/sable/library.db")).unwrap();
    let db = sable_db::Db::open(&db_path).unwrap();
    db.write(|tx| {
        tx.execute_batch(
            "CREATE TRIGGER fail_media_update BEFORE UPDATE ON media_assets \
             BEGIN SELECT RAISE(ABORT, 'injected db failure'); END;",
        )?;
        Ok(())
    })
    .await
    .unwrap();

    let res = client
        .set_media(
            slug.clone(),
            MediaKind::Cover,
            MediaInput::LocalFile(second_png),
        )
        .await;
    assert!(res.is_err(), "set_media should propagate DB write failure");

    db.write(|tx| {
        tx.execute_batch("DROP TRIGGER fail_media_update;")?;
        Ok(())
    })
    .await
    .unwrap();

    let after = client.get_game(slug).await.unwrap();
    let after_cover = after
        .media
        .iter()
        .find(|m| m.kind == MediaKind::Cover)
        .expect("working cover row disappeared")
        .local_path
        .clone();
    assert_eq!(after_cover, original_cover);
    assert!(
        original_cover.is_file(),
        "working cover file was deleted despite failed DB commit"
    );
    // Only the original working cover should exist in the media directory (no leaked orphan).
    let files: Vec<_> = std::fs::read_dir(original_cover.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, vec![original_cover.file_name().unwrap().to_string()]);
}

#[tokio::test]
async fn steam_account_switch_clears_previous_account_achievement_unlocks() {
    let server = MockServer::start().await;
    Mock::given(path("/ISteamUserStats/GetPlayerAchievements/v1/"))
        .and(query_param("steamid", "76561198000000001"))
        .and(query_param("appid", "420"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "playerstats": {
                "success": true,
                "achievements": [{"apiname": "ACH_1", "achieved": 1, "unlocktime": 1_700_000_500}]
            }
        })))
        .mount(&server)
        .await;
    Mock::given(path("/ISteamUserStats/GetPlayerAchievements/v1/"))
        .and(query_param("steamid", "76561198000000002"))
        .and(query_param("appid", "420"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "playerstats": {
                "success": true,
                "achievements": [{"apiname": "ACH_1", "achieved": 0, "unlocktime": 0}]
            }
        })))
        .mount(&server)
        .await;
    Mock::given(path("/ISteamUserStats/GetSchemaForGame/v2/"))
        .and(query_param("appid", "420"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "game": {
                "availableGameStats": {
                    "achievements": [{
                        "name": "ACH_1",
                        "displayName": "First Steps",
                        "description": "Complete tutorial"
                    }]
                }
            }
        })))
        .mount(&server)
        .await;
    Mock::given(path(
        "/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/",
    ))
    .and(query_param("gameid", "420"))
    .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "achievementpercentages": {
            "achievements": [{"name": "ACH_1", "percent": 50.0}]
        }
    })))
    .mount(&server)
    .await;

    let mut env = Env::new();
    env.extra_env = vec![
        ("SABLE_SECRET_STORE".into(), "memory".into()),
        ("SABLE_STEAM_WEB_API".into(), server.uri()),
    ];
    env.start_daemon();
    let client = env.client().await;
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let exe = root.join("portal.sh");
    std::fs::write(&exe, "#!/bin/sh\n").unwrap();

    let added = client
        .add_local_game(AddLocalGame {
            title: "Portal 2".into(),
            executable: exe,
            runner: "linux-native".into(),
            platform: None,
            args: vec![],
            working_dir: None,
            install_dir: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let gid = added.game.id;
    let slug = added.game.slug;
    let db = sable_db::Db::open(
        Utf8PathBuf::from_path_buf(env.root.join("data/sable/library.db")).unwrap(),
    )
    .unwrap();
    db.write(move |tx| {
        sable_db::repo::sources::upsert(
            tx,
            &sable_core::records::GameSource {
                id: sable_core::SourceId::new(),
                game_id: gid,
                provider: "steam".into(),
                external_id: "420".into(),
                metadata: serde_json::json!({}),
            },
        )
    })
    .await
    .unwrap();

    // Account A has ACH_1 unlocked.
    client
        .ack(Request::StoreLogin {
            store: "steam-web".into(),
            code: "76561198000000001:key-a".into(),
        })
        .await
        .unwrap();
    client.sync_achievements(Some(slug.clone())).await.unwrap();
    let detail_a = client.get_game(slug.clone()).await.unwrap();
    assert_eq!(detail_a.achievements.len(), 1);
    assert!(detail_a.achievements[0].unlocked);
    assert_eq!(detail_a.achievements[0].unlocked_at, Some(1_700_000_500));

    // Switch to Account B: stale achievements from A are cleared immediately,
    // and syncing B records ACH_1 as locked with no timestamp.
    client
        .ack(Request::StoreLogin {
            store: "steam-web".into(),
            code: "76561198000000002:key-b".into(),
        })
        .await
        .unwrap();
    let after_switch = client.get_game(slug.clone()).await.unwrap();
    assert!(
        after_switch.achievements.is_empty(),
        "switching accounts must clear previous account's achievements"
    );

    client.sync_achievements(Some(slug.clone())).await.unwrap();
    let detail_b = client.get_game(slug).await.unwrap();
    assert_eq!(detail_b.achievements.len(), 1);
    assert!(!detail_b.achievements[0].unlocked);
    assert_eq!(detail_b.achievements[0].unlocked_at, None);
}

#[tokio::test]
async fn patch_config_preserves_concurrent_edits_to_other_fields() {
    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;

    // Simulate CLI setting runtime_id and mangohud.fps_limit in Global config.
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Global,
            patch: ConfigPatch {
                runtime_id: Some("ge-proton-9-20".into()),
                mangohud: Some(MangoHudSpec {
                    enabled: false,
                    preset: Some(2),
                    metrics: vec!["fps".into()],
                    fps_limit: Some(60),
                }),
                ..ConfigPatch::default()
            },
        })
        .await
        .unwrap();

    // Simulate UI toggling GameMode, MangoHud enabled, and sandbox.enabled via PatchConfig
    // without knowing about the concurrent CLI runtime_id edit.
    let Response::Config(Some(updated)) = client
        .call(Request::PatchConfig {
            scope: ConfigScopeRef::Global,
            set: ConfigPatch {
                gamemode: Some(true),
                ..ConfigPatch::default()
            },
            clear: vec![],
            sandbox: Some(SandboxPatch {
                enabled: Some(true),
                ..SandboxPatch::default()
            }),
            mangohud_enabled: Some(true),
        })
        .await
        .unwrap()
    else {
        panic!("expected Response::Config(Some(_))");
    };

    assert_eq!(updated.runtime_id.as_deref(), Some("ge-proton-9-20"));
    assert_eq!(updated.gamemode, Some(true));
    assert_eq!(updated.sandbox.as_ref().map(|s| s.enabled), Some(true));
    let mh = updated.mangohud.expect("mangohud preserved");
    assert!(mh.enabled);
    assert_eq!(mh.fps_limit, Some(60));
    assert_eq!(mh.preset, Some(2));
}

#[tokio::test]
async fn metadata_refresh_returns_error_when_provider_unreachable() {
    // Bind and immediately drop a TCP listener to obtain an unused localhost port.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let dead_url = format!("http://127.0.0.1:{port}");

    let mut env = Env::new();
    env.extra_env = vec![
        ("SABLE_STEAM_STORE_API".into(), dead_url.clone()),
        ("SABLE_PROTONDB_API".into(), dead_url.clone()),
        ("SABLE_GOG_API".into(), dead_url),
    ];
    env.start_daemon();
    let client = env.client().await;
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let exe = root.join("fixture.sh");
    std::fs::write(&exe, "#!/bin/sh\n").unwrap();

    let added = client
        .add_local_game(AddLocalGame {
            title: "Fixture".into(),
            executable: exe,
            runner: "linux-native".into(),
            platform: None,
            args: vec![],
            working_dir: None,
            install_dir: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let slug = added.game.slug;

    let single = client.refresh_metadata(Some(slug.clone())).await;
    assert!(
        single.is_err(),
        "explicit single-game refresh must fail when provider is unreachable"
    );
    let all = client.refresh_metadata(None).await;
    assert!(
        all.is_err(),
        "explicit library-wide refresh must fail when provider is unreachable and nothing updated"
    );
    let detail = client.get_game(slug).await.unwrap();
    assert!(detail.metadata.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steam_reimport_refreshes_install_state() {
    let mut env = Env::new();
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let steamapps = root.join("home/.local/share/Steam/steamapps");
    let install_dir = steamapps.join("common/Celeste");
    std::fs::create_dir_all(&install_dir).unwrap();
    let manifest = |flags: u32| {
        std::fs::write(
            steamapps.join("appmanifest_504230.acf"),
            format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\t\"504230\"\n\t\"name\"\t\t\"Celeste\"\n\t\
                 \"installdir\"\t\t\"Celeste\"\n\t\"StateFlags\"\t\t\"{flags}\"\n}}\n"
            ),
        )
        .unwrap();
    };
    env.start_daemon();
    let client = env.client().await;
    let import = || async {
        let Response::Imported(summary) = client
            .call(Request::Import(vec![sable_ipc::ImportSource::Steam]))
            .await
            .unwrap()
        else {
            panic!()
        };
        let game = client.get_game("celeste".into()).await.unwrap().game;
        (summary, game)
    };

    manifest(4);
    let (summary, game) = import().await;
    assert_eq!(summary.added, ["Celeste"]);
    assert_eq!(game.install_state, sable_core::InstallState::Installed);

    // Uninstalled in Steam: StateFlags no longer has the fully-installed bit.
    manifest(1);
    let (summary, game) = import().await;
    assert_eq!(summary.updated, 1);
    assert_eq!(game.install_state, sable_core::InstallState::Uninstalled);
    assert_eq!(game.installed_at, None);

    manifest(4);
    let (summary, game) = import().await;
    assert_eq!(summary.updated, 1);
    assert_eq!(game.install_state, sable_core::InstallState::Installed);
    assert!(game.installed_at.is_some());
    assert_eq!(game.install_dir.as_deref(), Some(install_dir.as_path()));

    let (summary, _) = import().await;
    assert_eq!((summary.updated, summary.unchanged), (0, 1));
}
