#![allow(clippy::unwrap_used, clippy::expect_used)]

use camino::Utf8PathBuf;
use sable_core::{GameId, RunnerKind};
use sable_providers::achievements::{
    fetch_gog_achievements, fetch_ra_achievements, fetch_steam_global_rarity,
    fetch_steam_web_achievements, find_ra_game_id, parse_timestamp, ra_console_id,
    read_steam_local_achievements,
};
use sable_providers::metadata::{
    fetch_gog_metadata, fetch_protondb, fetch_steam_appdetails, fetch_steam_deck_compat,
};
use sable_providers::vdf::{Bin, parse_binary, write_binary};
use wiremock::matchers::{header, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn steam_appdetails_protondb_and_deck_compat() {
    let server = MockServer::start().await;
    Mock::given(path("/api/appdetails"))
        .and(query_param("appids", "292030"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "292030": {
                "success": true,
                "data": {
                    "short_description": "<p>You are <strong>Geralt</strong> of Rivia &amp; monster slayer.</p><br>Explore the Northern Realms.",
                    "developers": ["CD PROJEKT RED"],
                    "publishers": ["CD PROJEKT RED"],
                    "genres": [{"id": "3", "description": "RPG"}],
                    "release_date": {"date": "18 May, 2015"},
                    "metacritic": {"score": 93}
                }
            }
        })))
        .mount(&server)
        .await;
    Mock::given(path("/api/appdetails"))
        .and(query_param("appids", "999999"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "999999": { "success": false }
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
    Mock::given(path("/api/v1/reports/summaries/999999.json"))
        .respond_with(ResponseTemplate::new(404))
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
    Mock::given(path("/saleaction/ajaxgetdeckappcompatibilityreport"))
        .and(query_param("nAppID", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "success": 1,
            "results": {"resolved_category": 2}
        })))
        .mount(&server)
        .await;

    let client = reqwest::Client::new();
    let meta = fetch_steam_appdetails(&client, &server.uri(), "292030")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        meta.summary.as_deref(),
        Some("You are Geralt of Rivia & monster slayer.\nExplore the Northern Realms.")
    );
    assert_eq!(meta.developers, ["CD PROJEKT RED"]);
    assert_eq!(meta.publishers, ["CD PROJEKT RED"]);
    assert_eq!(meta.genres, ["RPG"]);
    assert_eq!(meta.release_year, Some(2015));
    assert_eq!(meta.metacritic_score, Some(93));

    assert!(
        fetch_steam_appdetails(&client, &server.uri(), "999999")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fetch_protondb(&client, &server.uri(), "292030")
            .await
            .unwrap(),
        Some(("platinum".into(), Some("strong".into())))
    );
    assert_eq!(
        fetch_protondb(&client, &server.uri(), "999999")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        fetch_steam_deck_compat(&client, &server.uri(), "292030")
            .await
            .unwrap()
            .as_deref(),
        Some("verified")
    );
    assert_eq!(
        fetch_steam_deck_compat(&client, &server.uri(), "100")
            .await
            .unwrap()
            .as_deref(),
        Some("playable")
    );
}

#[tokio::test]
async fn gog_metadata_extracts_embedded_fields() {
    let server = MockServer::start().await;
    Mock::given(path("/v2/games/1207664663"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "_embedded": {
                "product": {
                    "globalReleaseDate": "2020-09-17T16:00:00+00:00",
                    "description": {"lead": "<p>Battle out of hell.</p>"}
                },
                "developers": [{"name": "Supergiant Games"}],
                "publishers": [{"name": "Supergiant Games"}],
                "genres": [{"name": "Action"}, {"name": "Roguelike"}]
            }
        })))
        .mount(&server)
        .await;

    let client = reqwest::Client::new();
    let meta = fetch_gog_metadata(&client, &server.uri(), "1207664663")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(meta.summary.as_deref(), Some("Battle out of hell."));
    assert_eq!(meta.developers, ["Supergiant Games"]);
    assert_eq!(meta.publishers, ["Supergiant Games"]);
    assert_eq!(meta.genres, ["Action", "Roguelike"]);
    assert_eq!(meta.release_year, Some(2020));
}

#[test]
fn steam_local_achievements_reads_schema_and_user_stats() {
    let tmp = tempfile::tempdir().unwrap();
    let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    let stats_dir = root.join("appcache/stats");
    std::fs::create_dir_all(&stats_dir).unwrap();

    let schema = Bin::Map(vec![(
        "440".into(),
        Bin::Map(vec![(
            "stats".into(),
            Bin::Map(vec![(
                "1".into(),
                Bin::Map(vec![
                    ("type".into(), Bin::Int(4)),
                    (
                        "bits".into(),
                        Bin::Map(vec![
                            (
                                "0".into(),
                                Bin::Map(vec![
                                    ("name".into(), Bin::Str("ACH_FIRST".into())),
                                    (
                                        "display".into(),
                                        Bin::Map(vec![
                                            (
                                                "name".into(),
                                                Bin::Map(vec![(
                                                    "english".into(),
                                                    Bin::Str("First Blood".into()),
                                                )]),
                                            ),
                                            (
                                                "desc".into(),
                                                Bin::Map(vec![(
                                                    "english".into(),
                                                    Bin::Str("Win once".into()),
                                                )]),
                                            ),
                                            ("hidden".into(), Bin::Str("0".into())),
                                            ("icon".into(), Bin::Str("icon0.jpg".into())),
                                        ]),
                                    ),
                                ]),
                            ),
                            (
                                "1".into(),
                                Bin::Map(vec![
                                    ("name".into(), Bin::Str("ACH_SECRET".into())),
                                    (
                                        "display".into(),
                                        Bin::Map(vec![
                                            (
                                                "name".into(),
                                                Bin::Map(vec![(
                                                    "english".into(),
                                                    Bin::Str("Secret".into()),
                                                )]),
                                            ),
                                            ("hidden".into(), Bin::Int(1)),
                                        ]),
                                    ),
                                ]),
                            ),
                        ]),
                    ),
                ]),
            )]),
        )]),
    )]);
    std::fs::write(
        stats_dir.join("UserGameStatsSchema_440.bin"),
        write_binary(&schema),
    )
    .unwrap();

    let user_stats = Bin::Map(vec![(
        "440".into(),
        Bin::Map(vec![(
            "stats".into(),
            Bin::Map(vec![(
                "1".into(),
                Bin::Map(vec![
                    ("data".into(), Bin::Int(1)),
                    (
                        "achievement_times".into(),
                        Bin::Map(vec![("0".into(), Bin::Int(1_700_000_000))]),
                    ),
                ]),
            )]),
        )]),
    )]);
    std::fs::write(
        stats_dir.join("UserGameStats_12345_440.bin"),
        write_binary(&user_stats),
    )
    .unwrap();

    let gid = GameId::new();
    let list = read_steam_local_achievements(std::slice::from_ref(&root), "440", gid);
    assert_eq!(list.len(), 2);
    let first = list.iter().find(|a| a.external_id == "ACH_FIRST").unwrap();
    assert_eq!(first.name, "First Blood");
    assert_eq!(first.description.as_deref(), Some("Win once"));
    assert!(first.unlocked);
    assert_eq!(first.unlocked_at, Some(1_700_000_000));
    assert!(!first.hidden);
    assert_eq!(
        first.icon_url.as_deref(),
        Some("https://steamcdn-a.akamaihd.net/steamcommunity/public/images/apps/440/icon0.jpg")
    );

    let secret = list.iter().find(|a| a.external_id == "ACH_SECRET").unwrap();
    assert!(secret.hidden);
    assert!(!secret.unlocked);

    assert!(read_steam_local_achievements(&[root], "999", gid).is_empty());
}

#[tokio::test]
async fn steam_rarity_gog_and_retroachievements() {
    let server = MockServer::start().await;
    Mock::given(path(
        "/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/",
    ))
    .and(query_param("gameid", "440"))
    .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "achievementpercentages": {
            "achievements": [
                {"name": "ACH_FIRST", "percent": 64.5}
            ]
        }
    })))
    .mount(&server)
    .await;

    Mock::given(path("/clients/cid/users/uid/achievements"))
        .and(header("authorization", "Bearer tok"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [{
                "achievement_key": "GOG_1",
                "name": "GOG Winner",
                "description": "Win on GOG",
                "visible": true,
                "image_url_unlocked": "https://cdn/unlocked.png",
                "rarity": 12.5,
                "date_unlocked": "2025-01-01T00:00:00+00:00"
            }]
        })))
        .mount(&server)
        .await;

    Mock::given(path("/API/API_GetGameInfoAndUserProgress.php"))
        .and(query_param("z", "alice"))
        .and(query_param("y", "secret"))
        .and(query_param("g", "777"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "NumDistinctPlayersCasual": 200,
            "Achievements": {
                "101": {
                    "ID": 101,
                    "Title": "Boss Down",
                    "Description": "Beat boss 1",
                    "NumAwarded": 50,
                    "BadgeName": "999",
                    "DateEarned": "2025-02-01 12:30:00"
                },
                "102": {
                    "ID": 102,
                    "Title": "Locked",
                    "Description": "Not yet",
                    "NumAwarded": 10,
                    "BadgeName": "1000"
                }
            }
        })))
        .mount(&server)
        .await;

    let client = reqwest::Client::new();
    let gid = GameId::new();

    let rarity = fetch_steam_global_rarity(&client, &server.uri(), "440")
        .await
        .unwrap();
    assert_eq!(rarity.get("ach_first").copied(), Some(64.5));

    let gog = fetch_gog_achievements(&client, &server.uri(), "tok", "cid", "uid", gid)
        .await
        .unwrap();
    assert_eq!(gog.len(), 1);
    assert!(gog[0].unlocked);
    assert_eq!(
        gog[0].unlocked_at,
        parse_timestamp("2025-01-01T00:00:00+00:00")
    );
    assert_eq!(gog[0].rarity_percent, Some(12.5));

    let ra = fetch_ra_achievements(&client, &server.uri(), "alice", "secret", "777", gid)
        .await
        .unwrap();
    assert_eq!(ra.len(), 2);
    let earned = ra.iter().find(|a| a.external_id == "101").unwrap();
    assert!(earned.unlocked);
    assert_eq!(earned.rarity_percent, Some(25.0));
    assert_eq!(
        earned.icon_url.as_deref(),
        Some("https://media.retroachievements.org/Badge/999.png")
    );
    let locked = ra.iter().find(|a| a.external_id == "102").unwrap();
    assert!(!locked.unlocked);
}

#[test]
fn binary_vdf_0x03_and_0x07_with_achievements() {
    let tmp = tempfile::tempdir().unwrap();
    let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    let stats_dir = root.join("appcache/stats");
    std::fs::create_dir_all(&stats_dir).unwrap();

    let schema = Bin::Map(vec![(
        "730".into(),
        Bin::Map(vec![
            ("version".into(), Bin::U64(42)),
            ("scale".into(), Bin::Float(0x3f80_0000)),
            (
                "stats".into(),
                Bin::Map(vec![(
                    "1".into(),
                    Bin::Map(vec![
                        ("avg".into(), Bin::Float(0x4040_0000)),
                        ("ptr".into(), Bin::Ptr(0x1234)),
                        ("color".into(), Bin::Color(0xff00_ff00)),
                        (
                            "bits".into(),
                            Bin::Map(vec![(
                                "0".into(),
                                Bin::Map(vec![
                                    ("name".into(), Bin::Str("ACH_U64".into())),
                                    (
                                        "display".into(),
                                        Bin::Map(vec![(
                                            "name".into(),
                                            Bin::Map(vec![(
                                                "english".into(),
                                                Bin::WStr("Wide Title".into()),
                                            )]),
                                        )]),
                                    ),
                                ]),
                            )]),
                        ),
                    ]),
                )]),
            ),
        ]),
    )]);
    let schema_bytes = write_binary(&schema);
    assert_eq!(parse_binary(&schema_bytes).unwrap(), schema);
    std::fs::write(stats_dir.join("UserGameStatsSchema_730.bin"), schema_bytes).unwrap();

    let user_stats = Bin::Map(vec![(
        "730".into(),
        Bin::Map(vec![(
            "stats".into(),
            Bin::Map(vec![(
                "1".into(),
                Bin::Map(vec![
                    ("progress".into(), Bin::Float(0x3f00_0000)),
                    (
                        "achievement_times".into(),
                        Bin::Map(vec![("0".into(), Bin::U64(1_710_000_000))]),
                    ),
                ]),
            )]),
        )]),
    )]);
    let user_bytes = write_binary(&user_stats);
    assert_eq!(parse_binary(&user_bytes).unwrap(), user_stats);
    std::fs::write(stats_dir.join("UserGameStats_99_730.bin"), user_bytes).unwrap();

    let list = read_steam_local_achievements(&[root], "730", GameId::new());
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].external_id, "ACH_U64");
    assert_eq!(list[0].name, "Wide Title");
    assert!(list[0].unlocked);
    assert_eq!(list[0].unlocked_at, Some(1_710_000_000));
}

#[test]
fn parse_timestamp_rejects_non_ascii_without_panicking() {
    assert_eq!(parse_timestamp("2025-01-01T00:00:00éé"), None);
    assert_eq!(
        parse_timestamp("🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉"),
        None
    );
    assert_eq!(parse_timestamp("2025-01-01T00:00:00+02é00"), None);
    assert!(parse_timestamp("2025-01-01T00:00:00Z").is_some());
}

#[tokio::test]
async fn steam_web_achievements_ra_lookup_and_key_redaction() {
    let server = MockServer::start().await;

    Mock::given(path("/ISteamUserStats/GetPlayerAchievements/v1/"))
        .and(query_param("appid", "440"))
        .and(query_param("key", "web-secret"))
        .and(query_param("steamid", "76561198000000000"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "playerstats": {
                "success": true,
                "achievements": [
                    {"apiname": "ACH_ONE", "achieved": 1, "unlocktime": 1_700_000_123},
                    {"apiname": "ACH_TWO", "achieved": 0, "unlocktime": 0}
                ]
            }
        })))
        .mount(&server)
        .await;

    Mock::given(path("/ISteamUserStats/GetSchemaForGame/v2/"))
        .and(query_param("appid", "440"))
        .and(query_param("key", "web-secret"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "game": {
                "availableGameStats": {
                    "achievements": [
                        {
                            "name": "ACH_ONE",
                            "displayName": "First Step",
                            "description": "Take a step",
                            "icon": "https://cdn/1.png",
                            "icongray": "https://cdn/1g.png",
                            "hidden": 0
                        },
                        {
                            "name": "ACH_TWO",
                            "displayName": "Hidden Boss",
                            "description": "Beat the boss",
                            "icon": "https://cdn/2.png",
                            "icongray": "https://cdn/2g.png",
                            "hidden": 1
                        }
                    ]
                }
            }
        })))
        .mount(&server)
        .await;

    Mock::given(path("/API/API_GetGameList.php"))
        .and(query_param("z", "alice"))
        .and(query_param("y", "ra-ok-key"))
        .and(query_param("i", "21"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"ID": 2701, "Title": "Shadow of the Colossus"},
            {"ID": 2702, "Title": "Ico"}
        ])))
        .mount(&server)
        .await;

    Mock::given(path("/API/API_GetGameInfoAndUserProgress.php"))
        .and(query_param("y", "super-secret-ra-key-999"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    Mock::given(path("/API/API_GetGameList.php"))
        .and(query_param("y", "super-secret-ra-key-999"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    Mock::given(path("/ISteamUserStats/GetPlayerAchievements/v1/"))
        .and(query_param("key", "super-secret-web-key-999"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    Mock::given(path("/ISteamUserStats/GetSchemaForGame/v2/"))
        .and(query_param("key", "super-secret-web-key-999"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;

    let client = reqwest::Client::new();
    let gid = GameId::new();

    let web = fetch_steam_web_achievements(
        &client,
        &server.uri(),
        "76561198000000000",
        "web-secret",
        "440",
        gid,
    )
    .await
    .unwrap();
    assert_eq!(web.len(), 2);
    assert_eq!(web[0].provider, "steam");
    assert_eq!(web[0].name, "First Step");
    assert!(web[0].unlocked);
    assert_eq!(web[0].unlocked_at, Some(1_700_000_123));
    assert_eq!(web[0].icon_url.as_deref(), Some("https://cdn/1.png"));
    assert!(!web[1].unlocked);
    assert!(web[1].hidden);
    assert_eq!(web[1].icon_url.as_deref(), Some("https://cdn/2g.png"));

    assert_eq!(ra_console_id("ps2", &RunnerKind::LinuxNative), Some(21));
    assert_eq!(
        ra_console_id("unknown", &RunnerKind::Emulator("pcsx2".into())),
        Some(21)
    );
    assert_eq!(
        ra_console_id("3ds", &RunnerKind::Emulator("azahar".into())),
        Some(62)
    );
    assert_eq!(ra_console_id("windows", &RunnerKind::ProtonUmu), None);

    let matched = find_ra_game_id(
        &client,
        &server.uri(),
        "alice",
        "ra-ok-key",
        21,
        "Shadow of the Colossus!",
    )
    .await
    .unwrap();
    assert_eq!(matched.as_deref(), Some("2701"));

    let ra_err = fetch_ra_achievements(
        &client,
        &server.uri(),
        "alice",
        "super-secret-ra-key-999",
        "2701",
        gid,
    )
    .await
    .unwrap_err();
    assert!(!ra_err.to_string().contains("super-secret-ra-key-999"));

    let list_err = find_ra_game_id(
        &client,
        &server.uri(),
        "alice",
        "super-secret-ra-key-999",
        21,
        "Ico",
    )
    .await
    .unwrap_err();
    assert!(!list_err.to_string().contains("super-secret-ra-key-999"));

    let web_err = fetch_steam_web_achievements(
        &client,
        &server.uri(),
        "76561198000000000",
        "super-secret-web-key-999",
        "440",
        gid,
    )
    .await
    .unwrap_err();
    assert!(!web_err.to_string().contains("super-secret-web-key-999"));
}

#[tokio::test]
async fn metadata_and_achievements_edge_cases() {
    use sable_providers::achievements::{fetch_ra_game_list, match_ra_game_id};

    let server = MockServer::start().await;

    // Steam Web API returns 200 with playerstats.success == false -> must return Err.
    Mock::given(path("/ISteamUserStats/GetPlayerAchievements/v1/"))
        .and(query_param("appid", "9999"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "playerstats": {
                "success": false,
                "error": "Profile is not public"
            }
        })))
        .mount(&server)
        .await;

    // GOG v2 top-level summary + blank publisher filtered out.
    Mock::given(path("/v2/games/4242"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "summary": "<p>Top-level GOG summary</p>",
            "_embedded": {
                "publisher": {"name": "   "},
                "developers": [{"name": "Indie Studio"}]
            },
            "publishers": ["Fallback Pub"],
            "releaseDate": "2023-06-15T00:00:00+00:00"
        })))
        .mount(&server)
        .await;

    // RA game list requires f=1 and returns list matchable offline; RA achievements uses NumDistinctPlayers fallback.
    Mock::given(path("/API/API_GetGameList.php"))
        .and(query_param("i", "21"))
        .and(query_param("f", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"ID": 5001, "Title": "Silent Hill 2"}
        ])))
        .mount(&server)
        .await;
    Mock::given(path("/API/API_GetGameInfoAndUserProgress.php"))
        .and(query_param("g", "5001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "NumDistinctPlayersCasual": 0,
            "NumDistinctPlayers": 200,
            "Achievements": {
                "1": {
                    "ID": 1,
                    "Title": "Letter",
                    "Description": "Read Mary's letter",
                    "NumAwarded": 50,
                    "BadgeName": "b1",
                    "DateEarned": "2025-03-01 10:00:00"
                }
            }
        })))
        .mount(&server)
        .await;

    let client = reqwest::Client::new();
    let gid = GameId::new();

    let priv_err = fetch_steam_web_achievements(
        &client,
        &server.uri(),
        "76561198000000000",
        "secret-key",
        "9999",
        gid,
    )
    .await
    .unwrap_err();
    assert!(priv_err.to_string().contains("Profile is not public"));
    assert!(!priv_err.to_string().contains("secret-key"));

    let gog = fetch_gog_metadata(&client, &server.uri(), "4242")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(gog.summary.as_deref(), Some("Top-level GOG summary"));
    assert_eq!(gog.publishers, vec!["Fallback Pub"]);
    assert_eq!(gog.release_year, Some(2023));

    let list = fetch_ra_game_list(&client, &server.uri(), "alice", "ra-key", 21)
        .await
        .unwrap();
    assert_eq!(
        match_ra_game_id(&list, "Silent Hill 2").as_deref(),
        Some("5001")
    );

    let ra = fetch_ra_achievements(&client, &server.uri(), "alice", "ra-key", "5001", gid)
        .await
        .unwrap();
    assert_eq!(ra.len(), 1);
    assert_eq!(ra[0].rarity_percent, Some(25.0));

    // Local Steam VDF with UserGameStats + AchievementTimes + 0x0A (I64) timestamp.
    let tmp = tempfile::tempdir().unwrap();
    let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    let stats_dir = root.join("appcache/stats");
    std::fs::create_dir_all(&stats_dir).unwrap();

    let mut schema = Vec::new();
    schema.push(0x00);
    schema.extend_from_slice(b"555\0");
    schema.push(0x00);
    schema.extend_from_slice(b"stats\0");
    schema.push(0x00);
    schema.extend_from_slice(b"1\0");
    schema.push(0x00);
    schema.extend_from_slice(b"bits\0");
    schema.push(0x00);
    schema.extend_from_slice(b"0\0");
    schema.push(0x01);
    schema.extend_from_slice(b"name\0ACH_I64\0");
    schema.push(0x00);
    schema.extend_from_slice(b"display\0");
    schema.push(0x00);
    schema.extend_from_slice(b"name\0");
    schema.push(0x01);
    schema.extend_from_slice(b"english\0I64 Unlock\0");
    schema.push(0x08);
    schema.push(0x08);
    schema.push(0x08);
    schema.push(0x08);
    schema.push(0x08);
    schema.push(0x08);
    schema.push(0x08);
    schema.push(0x08);
    std::fs::write(stats_dir.join("UserGameStatsSchema_555.bin"), &schema).unwrap();

    let mut user = Vec::new();
    user.push(0x00);
    user.extend_from_slice(b"UserGameStats\0");
    user.push(0x00);
    user.extend_from_slice(b"AchievementTimes\0");
    user.push(0x0A); // Bin::I64
    user.extend_from_slice(b"ACH_I64\0");
    user.extend_from_slice(&1_700_000_555i64.to_le_bytes());
    user.push(0x08);
    user.push(0x08);
    user.push(0x08);
    std::fs::write(stats_dir.join("UserGameStats_12345_555.bin"), &user).unwrap();

    let local = read_steam_local_achievements(&[root], "555", gid);
    assert_eq!(local.len(), 1);
    assert_eq!(local[0].external_id, "ACH_I64");
    assert!(local[0].unlocked);
    assert_eq!(local[0].unlocked_at, Some(1_700_000_555));
}
