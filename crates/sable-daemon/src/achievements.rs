//! Achievement synchronization from Steam local VDF + global rarity, GOG, and RetroAchievements.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::records::{Achievement, GameSource};
use sable_core::{Game, GameId, SableError, SourceId};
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

const WATCH_POLL_INTERVAL: Duration = Duration::from_millis(1500);
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(2);

async fn resolve_gse_target(
    daemon: &Daemon,
    game: &Game,
) -> Option<(String, Vec<Utf8PathBuf>, Utf8PathBuf)> {
    if !game.runner_kind.uses_wine() {
        return None;
    }
    let id = game.id;
    let (srcs, meta, tgts) = daemon
        .db
        .read(move |c| {
            Ok((
                sources::list_for_game(c, id)?,
                metadata::get(c, id)?,
                targets::list_for_game(c, id)?,
            ))
        })
        .await
        .ok()?;
    let appid = srcs
        .iter()
        .find(|s| s.provider == "steam")
        .map(|s| s.external_id.clone())
        .or_else(|| meta.and_then(|m| m.steam_appid))?;

    let mut dirs: Vec<Utf8PathBuf> = Vec::new();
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
    if let Some(install_dir) = &game.install_dir
        && !dirs.contains(install_dir)
    {
        dirs.push(install_dir.clone());
    }
    if !dirs
        .iter()
        .any(|d| d.join("steam_settings/achievements.json").is_file())
    {
        return None;
    }
    let prefix = daemon
        .resolve_config(game, None)
        .await
        .ok()
        .map(|cfg| {
            cfg.prefix_path
                .value
                .unwrap_or_else(|| daemon.paths.prefixes().join(&game.slug))
        })?;
    Some((appid, dirs, prefix))
}

fn gse_save_fingerprint(prefix: &Utf8Path, appid: &str) -> Vec<(Utf8PathBuf, SystemTime, u64)> {
    let mut out = Vec::new();
    let Ok(users) = prefix.join("drive_c/users").read_dir_utf8() else {
        return out;
    };
    for user in users.flatten() {
        let roaming = user.path().join("AppData/Roaming");
        for emu_dir in ["GSE Saves", "Goldberg SteamEmu Saves"] {
            let path = roaming.join(emu_dir).join(appid).join("achievements.json");
            if let Ok(meta) = std::fs::metadata(&path) {
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                out.push((path, mtime, meta.len()));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn collect_newly_unlocked(
    items: &[Achievement],
    seen: &mut HashSet<String>,
) -> Vec<Achievement> {
    let mut fresh = Vec::new();
    for ach in items {
        if ach.unlocked && seen.insert(ach.external_id.to_ascii_lowercase()) {
            fresh.push(ach.clone());
        }
    }
    fresh
}

async fn send_desktop_notification(game_title: &str, ach: &Achievement) {
    let summary = format!("Achievement Unlocked: {}", ach.name);
    let body = match &ach.description {
        Some(desc) if !desc.is_empty() => format!("{game_title}\n{desc}"),
        _ => game_title.to_string(),
    };
    let send = async {
        let conn = zbus::Connection::session().await?;
        let proxy = crate::leases::dbus_proxy(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await?;
        let actions: Vec<&str> = Vec::new();
        let hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
        let _: u32 = proxy
            .call(
                "Notify",
                &(
                    "Sable",
                    0u32,
                    "dev.sable.Launcher",
                    summary.as_str(),
                    body.as_str(),
                    actions,
                    hints,
                    5000i32,
                ),
            )
            .await?;
        Ok::<(), zbus::Error>(())
    };
    match tokio::time::timeout(NOTIFY_TIMEOUT, send).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => tracing::debug!(%err, "desktop achievement notification unavailable"),
        Err(_) => tracing::debug!("desktop achievement notification timed out"),
    }
}

/// Watches local GSE/Goldberg achievement files during an active game session,
/// persists new unlocks to SQLite, notifies the UI, and sends desktop popups.
pub fn spawn_session_watcher(daemon: Arc<Daemon>, game: Game) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some((appid, dirs, prefix)) = resolve_gse_target(&daemon, &game).await else {
            return;
        };
        let id = game.id;

        // Baseline: record already-unlocked achievements so existing unlocks never re-notify.
        let mut seen: HashSet<String> = daemon
            .db
            .read(move |c| achievements::list_for_game(c, id))
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|a| a.unlocked)
            .map(|a| a.external_id.to_ascii_lowercase())
            .collect();

        let initial_dirs = dirs.clone();
        let initial_prefix = prefix.clone();
        let initial_appid = appid.clone();
        let initial = tokio::task::spawn_blocking(move || {
            let fp = gse_save_fingerprint(&initial_prefix, &initial_appid);
            let items = read_gse_local_achievements(
                &initial_dirs,
                Some(initial_prefix.as_path()),
                &initial_appid,
                id,
            );
            (fp, items)
        })
        .await;
        let Ok((mut last_fp, initial_items)) = initial else {
            return;
        };
        for ach in initial_items {
            if ach.unlocked {
                seen.insert(ach.external_id.to_ascii_lowercase());
            }
        }

        let mut tick = tokio::time::interval(WATCH_POLL_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await;

        loop {
            tick.tick().await;
            let p = prefix.clone();
            let a = appid.clone();
            let Ok(fp) = tokio::task::spawn_blocking(move || gse_save_fingerprint(&p, &a)).await
            else {
                break;
            };
            if fp == last_fp {
                continue;
            }
            last_fp = fp;

            let d = dirs.clone();
            let p = prefix.clone();
            let a = appid.clone();
            let Ok(mut items) = tokio::task::spawn_blocking(move || {
                read_gse_local_achievements(&d, Some(p.as_path()), &a, id)
            })
            .await
            else {
                break;
            };
            if items.is_empty() {
                continue;
            }

            let fresh = collect_newly_unlocked(&items, &mut seen);
            if fresh.is_empty() {
                continue;
            }

            // Preserve any previously fetched global rarity percentages.
            if let Ok(existing) = daemon
                .db
                .read(move |c| achievements::list_for_game(c, id))
                .await
            {
                let rarity: HashMap<String, f32> = existing
                    .into_iter()
                    .filter_map(|a| Some((a.external_id.to_ascii_lowercase(), a.rarity_percent?)))
                    .collect();
                for item in &mut items {
                    if let Some(&pct) = rarity.get(&item.external_id.to_ascii_lowercase()) {
                        item.rarity_percent = Some(pct);
                    }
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
            );
            if matches!(wrote, Ok(true)) {
                daemon.emit(Event::LibraryChanged { game: Some(id) });
            }
            for ach in &fresh {
                send_desktop_notification(&game.title, ach).await;
            }
        }
    })
}

/// Triggers a best-effort background achievement sync (used after a game session exits).
pub fn spawn_post_exit_sync(daemon: Arc<Daemon>, slug: String) {
    tokio::spawn(async move {
        if let Err(err) = sync(&daemon, Some(&slug)).await {
            tracing::debug!(%err, game = %slug, "post-exit achievement sync failed");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ach(id: &str, unlocked: bool) -> Achievement {
        Achievement {
            game_id: GameId::new(),
            provider: "steam".into(),
            external_id: id.into(),
            name: id.into(),
            description: None,
            icon_url: None,
            unlocked,
            unlocked_at: unlocked.then_some(1_796_200_000),
            rarity_percent: None,
            hidden: false,
        }
    }

    #[test]
    fn collect_newly_unlocked_skips_baseline_and_deduplicates() {
        let mut seen = HashSet::from(["ach_1".to_string()]);
        let batch1 = vec![
            sample_ach("ACH_1", true),
            sample_ach("ACH_2", true),
            sample_ach("ACH_3", false),
        ];
        let fresh1 = collect_newly_unlocked(&batch1, &mut seen);
        assert_eq!(fresh1.len(), 1);
        assert_eq!(fresh1[0].external_id, "ACH_2");

        let fresh2 = collect_newly_unlocked(&batch1, &mut seen);
        assert!(fresh2.is_empty());

        let batch2 = vec![
            sample_ach("ACH_1", true),
            sample_ach("ACH_2", true),
            sample_ach("ACH_3", true),
        ];
        let fresh3 = collect_newly_unlocked(&batch2, &mut seen);
        assert_eq!(fresh3.len(), 1);
        assert_eq!(fresh3[0].external_id, "ACH_3");
    }

    #[test]
    fn gse_save_fingerprint_detects_new_file_and_modification() {
        let tmp = tempfile::tempdir().ok();
        let Some(tmp) = tmp else {
            panic!("tempdir failed");
        };
        let prefix = Utf8PathBuf::try_from(tmp.path().to_path_buf()).ok();
        let Some(prefix) = prefix else {
            panic!("utf8 path failed");
        };
        assert!(gse_save_fingerprint(&prefix, "2638890").is_empty());

        let dir = prefix.join("drive_c/users/steamuser/AppData/Roaming/GSE Saves/2638890");
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let file = dir.join("achievements.json");
        assert!(std::fs::write(&file, "{}").is_ok());
        let fp1 = gse_save_fingerprint(&prefix, "2638890");
        assert_eq!(fp1.len(), 1);

        assert!(
            std::fs::write(&file, r#"{"ACH_1":{"earned":true,"earned_time":123}}"#).is_ok()
        );
        let fp2 = gse_save_fingerprint(&prefix, "2638890");
        assert_ne!(fp1, fp2);
    }
}
