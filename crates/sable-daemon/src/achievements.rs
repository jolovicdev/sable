//! Achievement synchronization from Steam local VDF + global rarity, GOG, and RetroAchievements.

use std::collections::HashMap;

use camino::Utf8PathBuf;
use sable_core::records::GameSource;
use sable_core::{GameId, SableError, SourceId};
use sable_db::repo::{achievements, games, metadata, sources, targets};
use sable_ipc::Event;
use sable_providers::achievements::{
    fetch_gog_achievements, fetch_ra_achievements, fetch_ra_game_list, fetch_steam_global_rarity,
    fetch_steam_web_achievements, match_ra_game_id, ra_console_id, read_gse_local_achievements,
    read_steam_local_achievements,
};

use crate::paths::env_or;
use crate::state::Daemon;
use crate::stores;

fn is_missing_game_db_error(err: &sable_db::DbError) -> bool {
    match err {
        sable_db::DbError::Domain(SableError::NotFound { .. }) => true,
        sable_db::DbError::Sqlite(sql_err) => {
            let msg = sql_err.to_string();
            msg.contains("FOREIGN KEY") || msg.contains("NotFound")
        }
        _ => false,
    }
}

fn ignore_missing_game(res: sable_db::Result<bool>, id: GameId) -> Result<bool, SableError> {
    match res {
        Ok(wrote) => Ok(wrote),
        Err(err) if is_missing_game_db_error(&err) => {
            tracing::debug!(%err, game_id = %id, "skipping achievement update for removed game");
            Ok(false)
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn sync(daemon: &Daemon, game_ref: Option<&str>) -> Result<(), SableError> {
    let target_games = match game_ref {
        Some(r) => vec![daemon.find_game(r).await?],
        None => daemon.db.read(games::list).await?,
    };
    if target_games.is_empty() {
        return Ok(());
    }

    let client = sable_wine::download::api_http_client()?;
    let steam_roots = sable_wine::runtime::steam_roots(&daemon.paths.home);
    let steam_web_api = env_or("SABLE_STEAM_WEB_API", "https://api.steampowered.com");
    let gog_gameplay_api = env_or("SABLE_GOG_GAMEPLAY_API", "https://gameplay.gog.com");
    let ra_api = env_or("SABLE_RA_API", "https://retroachievements.org");

    let steam_web_creds = stores::credentials_pair(stores::STEAM_WEB_SERVICE)
        .await
        .ok()
        .flatten();
    let ra_creds = stores::credentials_pair(stores::RETROACHIEVEMENTS_SERVICE)
        .await
        .ok()
        .flatten();
    let gog_creds = stores::gog_credentials(daemon).await.ok().flatten();
    let mut ra_console_cache: HashMap<u32, Vec<(String, String)>> = HashMap::new();

    let single_game = game_ref.is_some();
    let mut dirty_since_emit = false;
    let mut last_emit = std::time::Instant::now();

    for game in target_games {
        let id = game.id;
        let Some((srcs, meta)) = daemon
            .db
            .read(move |c| {
                if games::get(c, id)?.is_none() {
                    return Ok(None);
                }
                Ok(Some((
                    sources::list_for_game(c, id)?,
                    metadata::get(c, id)?,
                )))
            })
            .await?
        else {
            continue;
        };
        let mut changed = false;

        let steam_appid = srcs
            .iter()
            .find(|s| s.provider == "steam")
            .map(|s| s.external_id.clone())
            .or_else(|| meta.and_then(|m| m.steam_appid));

        if let Some(appid) = steam_appid {
            let mut items = Vec::new();
            if let Some((steamid64, api_key)) = &steam_web_creds {
                match fetch_steam_web_achievements(
                    &client,
                    &steam_web_api,
                    steamid64,
                    api_key,
                    &appid,
                    id,
                )
                .await
                {
                    Ok(web_items) => items = web_items,
                    Err(err) => {
                        tracing::warn!(%err, game = %game.slug, "Steam Web API achievements sync failed");
                    }
                }
            }
            if items.is_empty() && !steam_roots.is_empty() {
                let roots = steam_roots.clone();
                let appid_clone = appid.clone();
                items = tokio::task::spawn_blocking(move || {
                    read_steam_local_achievements(&roots, &appid_clone, id)
                })
                .await
                .map_err(SableError::internal)?;
            }
            if items.is_empty() {
                let mut dirs: Vec<Utf8PathBuf> = Vec::new();
                if let Ok(tgts) = daemon.db.read(move |c| targets::list_for_game(c, id)).await {
                    for t in tgts {
                        let exe = t.resolved_executable(game.install_dir.as_deref());
                        if let Some(parent) = exe.parent()
                            && !parent.as_str().is_empty()
                        {
                            let p = parent.to_path_buf();
                            if !dirs.contains(&p) {
                                dirs.push(p);
                            }
                        }
                    }
                }
                if let Some(install_dir) = &game.install_dir
                    && !dirs.contains(install_dir)
                {
                    dirs.push(install_dir.clone());
                }
                let prefix = if game.runner_kind.uses_wine() {
                    daemon
                        .resolve_config(&game, None)
                        .await
                        .ok()
                        .map(|cfg| {
                            cfg.prefix_path
                                .value
                                .unwrap_or_else(|| daemon.paths.prefixes().join(&game.slug))
                        })
                } else {
                    None
                };
                if !dirs.is_empty() {
                    let appid_clone = appid.clone();
                    items = tokio::task::spawn_blocking(move || {
                        read_gse_local_achievements(&dirs, prefix.as_deref(), &appid_clone, id)
                    })
                    .await
                    .map_err(SableError::internal)?;
                }
            }

            if !items.is_empty() {
                match fetch_steam_global_rarity(&client, &steam_web_api, &appid).await {
                    Ok(rarity) => {
                        for item in &mut items {
                            if let Some(&pct) = rarity.get(&item.external_id.to_ascii_lowercase()) {
                                item.rarity_percent = Some(pct);
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!(%err, %appid, "Steam global achievement rarity failed");
                    }
                }
                let wrote = ignore_missing_game(
                    daemon
                        .db
                        .write(move |tx| {
                            if games::get(tx, id)?.is_none() {
                                return Ok(false);
                            }
                            achievements::replace_for_provider(tx, id, "steam", &items)?;
                            Ok(true)
                        })
                        .await,
                    id,
                )?;
                if !wrote {
                    continue;
                }
                changed = true;
            }
        }

        if let Some(gog_src) = srcs.iter().find(|s| s.provider == "gog")
            && let Some(client_id) = gog_src.metadata["client_id"].as_str()
            && let Some((access_token, user_id)) = &gog_creds
        {
            match fetch_gog_achievements(
                &client,
                &gog_gameplay_api,
                access_token,
                client_id,
                user_id,
                id,
            )
            .await
            {
                Ok(items) if !items.is_empty() => {
                    let wrote = ignore_missing_game(
                        daemon
                            .db
                            .write(move |tx| {
                                if games::get(tx, id)?.is_none() {
                                    return Ok(false);
                                }
                                achievements::replace_for_provider(tx, id, "gog", &items)?;
                                Ok(true)
                            })
                            .await,
                        id,
                    )?;
                    if !wrote {
                        continue;
                    }
                    changed = true;
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(%err, game = %game.slug, "GOG achievements sync failed");
                }
            }
        }

        if let Some((ra_user, ra_key)) = &ra_creds {
            let mut ra_game_id = srcs
                .iter()
                .find(|s| s.provider == "retroachievements")
                .map(|s| s.external_id.clone())
                .or_else(|| {
                    srcs.iter().find_map(|s| {
                        s.metadata["ra_game_id"]
                            .as_str()
                            .map(str::to_string)
                            .or_else(|| s.metadata["ra_game_id"].as_u64().map(|n| n.to_string()))
                    })
                });
            if ra_game_id.is_none()
                && let Some(console_id) = ra_console_id(&game.platform, &game.runner_kind)
            {
                let matched = if let Some(list) = ra_console_cache.get(&console_id) {
                    Ok(match_ra_game_id(list, &game.title))
                } else {
                    match fetch_ra_game_list(&client, &ra_api, ra_user, ra_key, console_id).await {
                        Ok(list) => {
                            let hit = match_ra_game_id(&list, &game.title);
                            ra_console_cache.insert(console_id, list);
                            Ok(hit)
                        }
                        Err(err) => Err(err),
                    }
                };
                match matched {
                    Ok(Some(matched_id)) => {
                        let src = GameSource {
                            id: SourceId::new(),
                            game_id: id,
                            provider: "retroachievements".into(),
                            external_id: matched_id.clone(),
                            metadata: serde_json::json!({ "console_id": console_id }),
                        };
                        let wrote = ignore_missing_game(
                            daemon
                                .db
                                .write(move |tx| {
                                    if games::get(tx, id)?.is_none() {
                                        return Ok(false);
                                    }
                                    sources::upsert(tx, &src)?;
                                    Ok(true)
                                })
                                .await,
                            id,
                        )?;
                        if !wrote {
                            continue;
                        }
                        ra_game_id = Some(matched_id);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(%err, game = %game.slug, "RetroAchievements game lookup failed");
                    }
                }
            }
            if let Some(ra_id) = ra_game_id {
                match fetch_ra_achievements(&client, &ra_api, ra_user, ra_key, &ra_id, id).await {
                    Ok(items) if !items.is_empty() => {
                        let wrote = ignore_missing_game(
                            daemon
                                .db
                                .write(move |tx| {
                                    if games::get(tx, id)?.is_none() {
                                        return Ok(false);
                                    }
                                    achievements::replace_for_provider(
                                        tx,
                                        id,
                                        "retroachievements",
                                        &items,
                                    )?;
                                    Ok(true)
                                })
                                .await,
                            id,
                        )?;
                        if !wrote {
                            continue;
                        }
                        changed = true;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(%err, game = %game.slug, "RetroAchievements sync failed");
                    }
                }
            }
        }

        if changed {
            if single_game {
                daemon.emit(Event::LibraryChanged { game: Some(id) });
            } else {
                dirty_since_emit = true;
                if last_emit.elapsed() >= std::time::Duration::from_secs(1) {
                    daemon.emit(Event::LibraryChanged { game: None });
                    dirty_since_emit = false;
                    last_emit = std::time::Instant::now();
                }
            }
        }
    }

    if dirty_since_emit {
        daemon.emit(Event::LibraryChanged { game: None });
    }

    Ok(())
}
