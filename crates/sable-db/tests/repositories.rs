#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use camino::Utf8PathBuf;
use sable_core::records::*;
use sable_core::*;
use sable_db::Db;
use sable_db::repo::config_layers::ConfigScope;
use sable_db::repo::*;

fn temp_db() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().join("library.db")).unwrap();
    let db = Db::open(&path).unwrap();
    (dir, db)
}

fn sample_game(title: &str) -> Game {
    Game::new(title, RunnerKind::ProtonUmu, "windows", 1_700_000_000)
}

fn sample_session(game_id: GameId, started_at: i64) -> Session {
    Session {
        id: SessionId::new(),
        game_id,
        kind: SessionKind::Game,
        target_id: None,
        state: SessionState::Preparing,
        cgroup_unit: None,
        shim_pid: None,
        boot_id: "boot".into(),
        started_at,
        ended_at: None,
        duration_seconds: 0,
        exit_code: None,
        failure_reason: None,
        log_path: "/tmp/x.log".into(),
        effective_home: None,
    }
}

#[tokio::test]
async fn connection_uses_wal_and_foreign_keys() {
    let (_dir, db) = temp_db();
    let (mode, fk): (String, i64) = db
        .read(|c| {
            Ok((
                c.pragma_query_value(None, "journal_mode", |r| r.get(0))?,
                c.pragma_query_value(None, "foreign_keys", |r| r.get(0))?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(mode, "wal");
    assert_eq!(fk, 1);
}

#[tokio::test]
async fn strict_tables_reject_wrong_types() {
    let (_dir, db) = temp_db();
    let err = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO categories (id, name, sort_order) VALUES ('x', 'y', 'not a number')",
                [],
            )?;
            Ok(())
        })
        .await;
    assert!(err.is_err());
}

#[tokio::test]
async fn game_and_target_round_trip() {
    let (_dir, db) = temp_db();
    let mut game = sample_game("Hades II");
    game.install_dir = Some("/games/hades".into());
    game.release_year = Some(2024);
    game.umu_id = Some("umu-1145350".into());
    let mut target = LaunchTarget::new(game.id, "Primary", "Hades2.exe");
    target.args = vec!["-windowed".into(), "two words".into()];
    target
        .env_patch
        .insert("DXVK_HUD".into(), EnvOp::set("fps"));
    game.default_target_id = Some(target.id);

    let (g, t) = (game.clone(), target.clone());
    db.write(move |tx| {
        games::insert(tx, &g)?;
        targets::insert(tx, &t)?;
        Ok(())
    })
    .await
    .unwrap();

    let id = game.id;
    let (by_id, by_slug, listed) = db
        .read(move |c| {
            Ok((
                games::get(c, id)?,
                games::get_by_slug(c, "hades-ii")?,
                targets::list_for_game(c, id)?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(by_id.as_ref(), Some(&game));
    assert_eq!(by_slug.as_ref(), Some(&game));
    assert_eq!(listed, vec![target]);

    db.write(move |tx| {
        games::add_playtime(tx, id, 3600, 1_700_000_500)?;
        games::add_playtime(tx, id, 60, 1_700_000_100)?;
        games::set_install_state(tx, id, InstallState::Installed, 1_700_000_600)?;
        Ok(())
    })
    .await
    .unwrap();
    let updated = db.read(move |c| games::get(c, id)).await.unwrap().unwrap();
    assert_eq!(updated.playtime_seconds, 3660);
    assert_eq!(updated.last_played_at, Some(1_700_000_500));
    assert_eq!(updated.install_state, InstallState::Installed);
    assert_eq!(updated.installed_at, Some(1_700_000_600));
}

#[tokio::test]
async fn unique_slug_appends_counter() {
    let (_dir, db) = temp_db();
    db.write(|tx| {
        games::insert(tx, &sample_game("Doom"))?;
        let mut second = sample_game("Doom");
        second.slug = games::unique_slug(tx, "doom")?;
        games::insert(tx, &second)?;
        assert_eq!(games::unique_slug(tx, "doom")?, "doom-3");
        assert_eq!(games::unique_slug(tx, "quake")?, "quake");
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn config_layers_store_and_clear() {
    let (_dir, db) = temp_db();
    let game = sample_game("Celeste");
    let gid = game.id;
    db.write(move |tx| {
        games::insert(tx, &game)?;
        let patch = ConfigPatch {
            gamemode: Some(true),
            ..ConfigPatch::default()
        };
        config_layers::put(tx, &ConfigScope::Game(gid), &patch, 1)?;
        config_layers::put(tx, &ConfigScope::Runner("proton-umu".into()), &patch, 1)?;
        config_layers::put(tx, &ConfigScope::Global, &ConfigPatch::default(), 1)?;
        Ok(())
    })
    .await
    .unwrap();
    let (game_layer, global_layer) = db
        .read(move |c| {
            Ok((
                config_layers::get(c, &ConfigScope::Game(gid))?,
                config_layers::get(c, &ConfigScope::Global)?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(game_layer.unwrap().gamemode, Some(true));
    assert!(global_layer.is_none(), "empty patches are not stored");

    db.write(move |tx| config_layers::put(tx, &ConfigScope::Game(gid), &ConfigPatch::default(), 2))
        .await
        .unwrap();
    let cleared = db
        .read(move |c| config_layers::get(c, &ConfigScope::Game(gid)))
        .await
        .unwrap();
    assert!(cleared.is_none());
}

#[tokio::test]
async fn sessions_leases_and_unfinished_queries() {
    let (_dir, db) = temp_db();
    let game = sample_game("Outer Wilds");
    let gid = game.id;
    let s1 = sample_session(gid, 100);
    let s2 = sample_session(gid, 200);
    let (s1_id, s2_id) = (s1.id, s2.id);
    let lease = Lease {
        id: LeaseId::new(),
        session_id: s2_id,
        kind: LeaseKind::TempFile,
        payload: serde_json::json!({"path": "/tmp/mangohud.conf"}),
        created_at: 201,
    };
    let lease_clone = lease.clone();
    db.write(move |tx| {
        games::insert(tx, &game)?;
        sessions::insert(tx, &s1)?;
        sessions::insert(tx, &s2)?;
        leases::insert(tx, &lease_clone)?;
        sessions::set_supervision(tx, s2_id, Some("app-sable-game-x.scope"), Some(4242))?;
        sessions::set_state(tx, s2_id, SessionState::Running)?;
        sessions::finish(
            tx,
            s1_id,
            &sessions::Completion {
                state: SessionState::Exited,
                ended_at: 160,
                duration_seconds: 60,
                exit_code: Some(0),
                failure_reason: None,
            },
        )?;
        Ok(())
    })
    .await
    .unwrap();

    let (unfinished, history, leases_for) = db
        .read(move |c| {
            Ok((
                sessions::list_unfinished(c)?,
                sessions::list_for_game(c, gid, 10)?,
                leases::list_for_session(c, s2_id)?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(unfinished.len(), 1);
    assert_eq!(unfinished[0].id, s2_id);
    assert_eq!(unfinished[0].state, SessionState::Running);
    assert_eq!(unfinished[0].shim_pid, Some(4242));
    assert_eq!(
        history.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![s2_id, s1_id]
    );
    assert_eq!(history[1].duration_seconds, 60);
    assert_eq!(leases_for, vec![lease]);
}

#[tokio::test]
async fn library_records_round_trip() {
    let (_dir, db) = temp_db();
    let game = sample_game("Disco Elysium");
    let gid = game.id;
    let media = MediaAsset {
        game_id: gid,
        kind: MediaKind::Cover,
        local_path: "/media/disco/cover.webp".into(),
        width: 600,
        height: 900,
        accent_oklch: Some([0.72, 0.14, 40.0]),
        secondary_oklch: None,
        source: "steamgriddb".into(),
    };
    let snapshot = SaveSnapshot {
        id: SnapshotId::new(),
        game_id: gid,
        session_id: None,
        archive_path: "/snap/a.tar.zst".into(),
        byte_size: 1024,
        sha256: "ab".repeat(32),
        trigger: SnapshotTrigger::Manual,
        created_at: 9,
    };
    let source = GameSource {
        id: SourceId::new(),
        game_id: gid,
        provider: "gog".into(),
        external_id: "1771589310".into(),
        metadata: serde_json::json!({"title": "Disco Elysium"}),
    };
    let txn = InstallTransaction {
        id: TxId::new(),
        game_slug: "disco-elysium".into(),
        state: InstallTxState::Downloading,
        plan: serde_json::json!({"steps": []}),
        current_step: 1,
        staging_dir: "/lib/.sable-staging/x".into(),
        target_dir: "/lib/disco-elysium".into(),
        error_text: None,
        created_at: 1,
        updated_at: 1,
    };
    let (md, sn, so, tx_rec) = (media.clone(), snapshot.clone(), source.clone(), txn.clone());
    let category_names = db
        .write(move |tx| {
            games::insert(tx, &game)?;
            media::upsert(tx, &md)?;
            snapshots::insert(tx, &sn)?;
            sources::upsert(tx, &so)?;
            install_tx::insert(tx, &tx_rec)?;
            let rpg = categories::ensure(tx, "RPG")?;
            let again = categories::ensure(tx, "RPG")?;
            assert_eq!(rpg.id, again.id);
            let fav = categories::ensure(tx, "Detective")?;
            categories::assign(tx, gid, rpg.id)?;
            categories::assign(tx, gid, fav.id)?;
            categories::assign(tx, gid, fav.id)?;
            Ok(categories::list_for_game(tx, gid)?
                .into_iter()
                .map(|c| c.name)
                .collect::<Vec<_>>())
        })
        .await
        .unwrap();
    assert_eq!(category_names, ["RPG", "Detective"]);

    let txn_id = txn.id;
    let got = db
        .read(move |c| {
            Ok((
                media::get(c, gid, MediaKind::Cover)?,
                snapshots::list_for_game(c, gid)?,
                sources::find(c, "gog", "1771589310")?,
                install_tx::list_unfinished(c)?,
                install_tx::get(c, txn_id)?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(got.0, Some(media));
    assert_eq!(got.1, vec![snapshot]);
    assert_eq!(got.2, Some(source));
    assert_eq!(got.3, vec![txn.clone()]);
    assert_eq!(got.4, Some(txn));

    db.write(move |tx| {
        install_tx::update_progress(tx, txn_id, InstallTxState::Completed, 5, None, 2)
    })
    .await
    .unwrap();
    let unfinished = db.read(install_tx::list_unfinished).await.unwrap();
    assert!(unfinished.is_empty());
}

#[tokio::test]
async fn deleting_a_game_cascades_to_dependent_rows() {
    let (_dir, db) = temp_db();
    let game = sample_game("Baldur's Gate 3");
    let gid = game.id;
    let target = LaunchTarget::new(gid, "Primary", "bg3.exe");
    let tid = target.id;
    let session = Session {
        target_id: Some(tid),
        ..sample_session(gid, 10)
    };
    let sid = session.id;
    db.write(move |tx| {
        games::insert(tx, &game)?;
        targets::insert(tx, &target)?;
        sessions::insert(tx, &session)?;
        leases::insert(
            tx,
            &Lease {
                id: LeaseId::new(),
                session_id: sid,
                kind: LeaseKind::Gamemode,
                payload: serde_json::json!({}),
                created_at: 11,
            },
        )?;
        let cat = categories::ensure(tx, "RPG")?;
        categories::assign(tx, gid, cat.id)?;
        sources::upsert(
            tx,
            &GameSource {
                id: SourceId::new(),
                game_id: gid,
                provider: "steam".into(),
                external_id: "1086940".into(),
                metadata: serde_json::json!({}),
            },
        )?;
        snapshots::insert(
            tx,
            &SaveSnapshot {
                id: SnapshotId::new(),
                game_id: gid,
                session_id: Some(sid),
                archive_path: "/s.tar.zst".into(),
                byte_size: 1,
                sha256: "00".into(),
                trigger: SnapshotTrigger::PreLaunch,
                created_at: 10,
            },
        )?;
        Ok(())
    })
    .await
    .unwrap();

    let deleted = db.write(move |tx| games::delete(tx, gid)).await.unwrap();
    assert!(deleted);

    let counts: BTreeMap<&str, i64> = db
        .read(|c| {
            let mut out = BTreeMap::new();
            for table in [
                "launch_targets",
                "sessions",
                "active_leases",
                "game_categories",
                "game_sources",
                "save_snapshots",
            ] {
                let n: i64 =
                    c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
                out.insert(table, n);
            }
            let cats: i64 = c.query_row("SELECT COUNT(*) FROM categories", [], |r| r.get(0))?;
            out.insert("categories", cats);
            Ok(out)
        })
        .await
        .unwrap();
    for (table, n) in &counts {
        let expected = if *table == "categories" { 1 } else { 0 };
        assert_eq!(*n, expected, "{table}");
    }
}

#[tokio::test]
async fn failed_write_rolls_back_the_whole_transaction() {
    let (_dir, db) = temp_db();
    let game = sample_game("Rollback");
    let result = db
        .write(move |tx| {
            games::insert(tx, &game)?;
            games::insert(tx, &game)?;
            Ok(())
        })
        .await;
    assert!(result.is_err());
    assert_eq!(db.read(games::count).await.unwrap(), 0);
}

#[tokio::test]
async fn tool_sessions_keep_their_kind() {
    let (_dir, db) = temp_db();
    let game = sample_game("Tools");
    let gid = game.id;
    let tool = Session {
        kind: SessionKind::Tool("winecfg".into()),
        ..sample_session(gid, 20)
    };
    let play = sample_session(gid, 10);
    let (tid, pid) = (tool.id, play.id);
    db.write(move |tx| {
        games::insert(tx, &game)?;
        sessions::insert(tx, &play)?;
        sessions::insert(tx, &tool)
    })
    .await
    .unwrap();
    let (tool, play) = db
        .read(move |c| Ok((sessions::get(c, tid)?, sessions::get(c, pid)?)))
        .await
        .unwrap();
    assert_eq!(tool.unwrap().kind, SessionKind::Tool("winecfg".into()));
    assert_eq!(play.unwrap().kind, SessionKind::Game);
    assert!("tool:".parse::<SessionKind>().is_err());
}

#[tokio::test]
async fn metadata_and_achievements_round_trip() {
    let (_dir, db) = temp_db();
    let game = sample_game("Hollow Knight");
    let gid = game.id;
    let meta = GameMetadata {
        game_id: gid,
        summary: Some("Forge your own path in Hallownest.".into()),
        developers: vec!["Team Cherry".into()],
        publishers: vec!["Team Cherry".into()],
        genres: vec!["Action".into(), "Indie".into()],
        metacritic_score: Some(87),
        protondb_tier: Some("platinum".into()),
        protondb_confidence: Some("strong".into()),
        steam_deck_status: Some("verified".into()),
        steam_appid: Some("367520".into()),
        source: "steam".into(),
        updated_at: 1_700_001_000,
    };
    let achs = vec![
        Achievement {
            game_id: gid,
            provider: "steam_local".into(),
            external_id: "FIRST_CHARM".into(),
            name: "Charmed".into(),
            description: Some("Acquire your first Charm".into()),
            icon_url: Some("https://cdn.example/charmed.jpg".into()),
            unlocked: true,
            unlocked_at: Some(1_700_000_500),
            rarity_percent: Some(72.5),
            hidden: false,
        },
        Achievement {
            game_id: gid,
            provider: "steam_local".into(),
            external_id: "STEEL_SOUL".into(),
            name: "Steel Soul".into(),
            description: Some("Finish in Steel Soul mode".into()),
            icon_url: None,
            unlocked: false,
            unlocked_at: None,
            rarity_percent: Some(3.25),
            hidden: true,
        },
    ];
    let m2 = meta.clone();
    let a2 = achs.clone();
    db.write(move |tx| {
        games::insert(tx, &game)?;
        metadata::upsert(tx, &m2)?;
        achievements::replace_for_provider(tx, gid, "steam_local", &a2)?;
        Ok(())
    })
    .await
    .unwrap();

    let (got_meta, tiers, got_achs, counts) = db
        .read(move |c| {
            Ok((
                metadata::get(c, gid)?,
                metadata::list_all_tiers(c)?,
                achievements::list_for_game(c, gid)?,
                achievements::counts_by_game(c)?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(got_meta.as_ref(), Some(&meta));
    assert_eq!(tiers.get(&gid).map(String::as_str), Some("platinum"));
    assert_eq!(got_achs.len(), 2);
    assert_eq!(got_achs[0].external_id, "FIRST_CHARM");
    assert_eq!(counts.get(&gid), Some(&(1, 2)));

    db.write(move |tx| {
        assert!(metadata::delete(tx, gid)?);
        Ok(())
    })
    .await
    .unwrap();
    assert!(
        db.read(move |c| metadata::get(c, gid))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn replace_for_provider_reflects_locked_state_and_ignores_empty() {
    let (_dir, db) = temp_db();
    let game = sample_game("Celeste");
    let gid = game.id;
    let initial = vec![
        Achievement {
            game_id: gid,
            provider: "steam".into(),
            external_id: "FIRST".into(),
            name: "First Chapter".into(),
            description: Some("Complete Chapter 1".into()),
            icon_url: Some("https://cdn/1.png".into()),
            unlocked: true,
            unlocked_at: Some(1_700_000_100),
            rarity_percent: Some(68.5),
            hidden: false,
        },
        Achievement {
            game_id: gid,
            provider: "steam".into(),
            external_id: "OLD".into(),
            name: "Deprecated".into(),
            description: None,
            icon_url: None,
            unlocked: false,
            unlocked_at: None,
            rarity_percent: None,
            hidden: false,
        },
    ];
    db.write(move |tx| {
        games::insert(tx, &game)?;
        achievements::replace_for_provider(tx, gid, "steam", &initial)
    })
    .await
    .unwrap();

    // Empty sync must not wipe existing achievements.
    db.write(move |tx| achievements::replace_for_provider(tx, gid, "steam", &[]))
        .await
        .unwrap();
    let after_empty = db
        .read(move |c| achievements::list_for_game(c, gid))
        .await
        .unwrap();
    assert_eq!(after_empty.len(), 2);

    // Same-account unlocked update without timestamp preserves prior unlocked_at and metadata.
    let same_account_unlocked = vec![
        Achievement {
            game_id: gid,
            provider: "steam".into(),
            external_id: "FIRST".into(),
            name: "First Chapter (Updated)".into(),
            description: None,
            icon_url: None,
            unlocked: true,
            unlocked_at: None,
            rarity_percent: None,
            hidden: false,
        },
        Achievement {
            game_id: gid,
            provider: "steam".into(),
            external_id: "NEW".into(),
            name: "Summit".into(),
            description: Some("Reach the summit".into()),
            icon_url: None,
            unlocked: false,
            unlocked_at: None,
            rarity_percent: Some(25.0),
            hidden: false,
        },
    ];
    db.write(move |tx| {
        achievements::replace_for_provider(tx, gid, "steam", &same_account_unlocked)
    })
    .await
    .unwrap();
    let got = db
        .read(move |c| achievements::list_for_game(c, gid))
        .await
        .unwrap();
    assert_eq!(got.len(), 2);
    let first = got.iter().find(|a| a.external_id == "FIRST").unwrap();
    assert!(first.unlocked);
    assert_eq!(first.unlocked_at, Some(1_700_000_100));
    assert_eq!(first.rarity_percent, Some(68.5));
    assert_eq!(first.name, "First Chapter (Updated)");
    assert_eq!(first.description.as_deref(), Some("Complete Chapter 1"));
    assert_eq!(first.icon_url.as_deref(), Some("https://cdn/1.png"));
    assert!(got.iter().any(|a| a.external_id == "NEW"));
    assert!(!got.iter().any(|a| a.external_id == "OLD"));

    // Switching to another account where FIRST is locked must clear unlocked and unlocked_at.
    let other_account_locked = vec![Achievement {
        game_id: gid,
        provider: "steam".into(),
        external_id: "FIRST".into(),
        name: "First Chapter".into(),
        description: None,
        icon_url: None,
        unlocked: false,
        unlocked_at: None,
        rarity_percent: None,
        hidden: false,
    }];
    db.write(move |tx| achievements::replace_for_provider(tx, gid, "steam", &other_account_locked))
        .await
        .unwrap();
    let after_switch = db
        .read(move |c| achievements::list_for_game(c, gid))
        .await
        .unwrap();
    assert_eq!(after_switch.len(), 1);
    assert!(!after_switch[0].unlocked);
    assert_eq!(after_switch[0].unlocked_at, None);

    // clear_for_provider wipes all rows for that provider only.
    let ra = vec![Achievement {
        game_id: gid,
        provider: "retroachievements".into(),
        external_id: "RA1".into(),
        name: "RA".into(),
        description: None,
        icon_url: None,
        unlocked: true,
        unlocked_at: Some(1_700_000_200),
        rarity_percent: None,
        hidden: false,
    }];
    db.write(move |tx| {
        achievements::replace_for_provider(tx, gid, "retroachievements", &ra)?;
        achievements::clear_for_provider(tx, "steam")
    })
    .await
    .unwrap();
    let remaining = db
        .read(move |c| achievements::list_for_game(c, gid))
        .await
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].provider, "retroachievements");
}

#[tokio::test]
async fn session_persists_effective_home_and_config_layers_list_all_batches_scopes() {
    let (_dir, db) = temp_db();
    let game = sample_game("Hollow Knight");
    let gid = game.id;
    let mut sess = sample_session(gid, 1_700_000_000);
    sess.effective_home = Some("/tmp/sandbox-home-a".into());
    let sid = sess.id;

    db.write(move |tx| {
        games::insert(tx, &game)?;
        sessions::insert(tx, &sess)?;
        config_layers::put(
            tx,
            &ConfigScope::Global,
            &ConfigPatch {
                gamemode: Some(true),
                ..ConfigPatch::default()
            },
            1_700_000_001,
        )?;
        config_layers::put(
            tx,
            &ConfigScope::Runner("proton-umu".into()),
            &ConfigPatch {
                esync: Some(false),
                ..ConfigPatch::default()
            },
            1_700_000_001,
        )?;
        config_layers::put(
            tx,
            &ConfigScope::Game(gid),
            &ConfigPatch {
                sandbox_home: Some("/tmp/sandbox-home-b".into()),
                ..ConfigPatch::default()
            },
            1_700_000_001,
        )
    })
    .await
    .unwrap();

    let loaded = db
        .read(move |c| sessions::get(c, sid))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        loaded.effective_home.as_deref(),
        Some(camino::Utf8Path::new("/tmp/sandbox-home-a"))
    );

    let all = db.read(config_layers::list_all).await.unwrap();
    assert_eq!(all.global.as_ref().and_then(|p| p.gamemode), Some(true));
    assert_eq!(
        all.runners.get("proton-umu").and_then(|p| p.esync),
        Some(false)
    );
    assert_eq!(
        all.games.get(&gid).and_then(|p| p.sandbox_home.as_deref()),
        Some(camino::Utf8Path::new("/tmp/sandbox-home-b"))
    );
}
