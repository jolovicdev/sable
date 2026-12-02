//! Game metadata enrichment: Steam AppDetails, ProtonDB, Steam Deck compat, and GOG v2.

use std::sync::Arc;

use sable_core::SableError;
use sable_core::records::GameMetadata;
use sable_core::time::unix_now;
use sable_db::repo::{games, metadata, sources};
use sable_ipc::Event;
use sable_media::fetch::Fetcher;
use sable_providers::metadata::{
    SteamAppMetadata, fetch_gog_metadata, fetch_protondb, fetch_steam_appdetails,
    fetch_steam_deck_compat, gog_api, protondb_api, steam_store_api,
};
use tokio::sync::Mutex;

use crate::state::Daemon;

static REFRESH_LOCK: Mutex<()> = Mutex::const_new(());

pub fn spawn_refresh(daemon: Arc<Daemon>, game_ref: Option<String>) {
    tokio::spawn(async move {
        let _guard = REFRESH_LOCK.lock().await;
        let skip_existing = game_ref.is_none();
        if let Err(err) = refresh_inner(&daemon, game_ref.as_deref(), skip_existing).await {
            tracing::warn!(%err, "metadata refresh failed");
        }
    });
}

pub async fn refresh(daemon: &Daemon, game_ref: Option<&str>) -> Result<(), SableError> {
    let _guard = REFRESH_LOCK.lock().await;
    refresh_inner(daemon, game_ref, false).await
}

fn is_rate_limited(err: &SableError) -> bool {
    err.to_string().contains("429")
}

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

async fn refresh_inner(
    daemon: &Daemon,
    game_ref: Option<&str>,
    skip_existing: bool,
) -> Result<(), SableError> {
    let target_games = match game_ref {
        Some(r) => vec![daemon.find_game(r).await?],
        None => daemon.db.read(games::list).await?,
    };
    if target_games.is_empty() {
        return Ok(());
    }

    let client = sable_wine::download::api_http_client()?;
    let steam_store = steam_store_api();
    let protondb = protondb_api();
    let gog = gog_api();
    let fetcher = Fetcher {
        client: &client,
        steam_store_api: steam_store.clone(),
        ..Fetcher::new(&client)
    };
    let mut steam_rate_limited = false;
    let explicit = !skip_existing;
    let single_game = game_ref.is_some();
    let mut updated_any = false;
    let mut dirty_since_emit = false;
    let mut last_emit = std::time::Instant::now();
    let mut first_provider_err: Option<SableError> = None;

    for game in target_games {
        let id = game.id;
        let Some((existing_meta, srcs)) = daemon
            .db
            .read(move |c| {
                if games::get(c, id)?.is_none() {
                    return Ok(None);
                }
                Ok(Some((
                    metadata::get(c, id)?,
                    sources::list_for_game(c, id)?,
                )))
            })
            .await?
        else {
            continue;
        };

        if skip_existing
            && existing_meta
                .as_ref()
                .is_some_and(|m| m.summary.is_some() || !m.developers.is_empty())
        {
            continue;
        }

        let mut game_err: Option<SableError> = None;
        let mut record_err = |err: SableError| {
            if game_err.is_none() {
                game_err = Some(err);
            }
        };

        let steam_appid = match srcs
            .iter()
            .find(|s| s.provider == "steam")
            .map(|s| s.external_id.clone())
            .or_else(|| existing_meta.as_ref().and_then(|m| m.steam_appid.clone()))
        {
            Some(id) => Some(id),
            None if !steam_rate_limited => match fetcher.try_resolve_steam_appid(&game.title).await
            {
                Ok(id) => id,
                Err(err) => {
                    if is_rate_limited(&err) {
                        tracing::warn!(
                            "Steam Store rate-limited metadata refresh; pausing Steam requests for this batch"
                        );
                        steam_rate_limited = true;
                    } else {
                        tracing::debug!(%err, title = %game.title, "Steam store title search failed");
                    }
                    record_err(err);
                    None
                }
            },
            None => None,
        };

        let mut steam_meta: Option<SteamAppMetadata> = None;
        let mut protondb_res: Option<(String, Option<String>)> = None;
        let mut deck_status: Option<String> = None;

        if let Some(appid) = &steam_appid {
            if steam_rate_limited {
                match fetch_protondb(&client, &protondb, appid).await {
                    Ok(p) => protondb_res = p,
                    Err(err) => {
                        tracing::debug!(%err, %appid, "ProtonDB lookup failed");
                        record_err(err);
                    }
                }
            } else {
                let (app_r, pdb_r, deck_r) = tokio::join!(
                    fetch_steam_appdetails(&client, &steam_store, appid),
                    fetch_protondb(&client, &protondb, appid),
                    fetch_steam_deck_compat(&client, &steam_store, appid),
                );
                match app_r {
                    Ok(m) => steam_meta = m,
                    Err(err) => {
                        if is_rate_limited(&err) {
                            tracing::warn!(%appid, "Steam Store rate-limited metadata refresh; pausing Steam requests for this batch");
                            steam_rate_limited = true;
                        } else {
                            tracing::debug!(%err, %appid, "Steam appdetails lookup failed");
                        }
                        record_err(err);
                    }
                }
                match pdb_r {
                    Ok(p) => protondb_res = p,
                    Err(err) => {
                        tracing::debug!(%err, %appid, "ProtonDB lookup failed");
                        record_err(err);
                    }
                }
                match deck_r {
                    Ok(d) => deck_status = d,
                    Err(err) => {
                        if is_rate_limited(&err) {
                            steam_rate_limited = true;
                        }
                        tracing::debug!(%err, %appid, "Steam Deck compat lookup failed");
                        record_err(err);
                    }
                }
            }
        }

        let mut gog_meta: Option<SteamAppMetadata> = None;
        if let Some(gog_src) = srcs.iter().find(|s| s.provider == "gog") {
            match fetch_gog_metadata(&client, &gog, &gog_src.external_id).await {
                Ok(m) => gog_meta = m,
                Err(err) => {
                    tracing::debug!(%err, product = %gog_src.external_id, "GOG metadata lookup failed");
                    record_err(err);
                }
            }
        }

        if steam_meta.is_none()
            && gog_meta.is_none()
            && protondb_res.is_none()
            && deck_status.is_none()
        {
            if let Some(err) = game_err {
                if explicit && single_game {
                    return Err(err);
                }
                if first_provider_err.is_none() {
                    first_provider_err = Some(err);
                }
            }
            continue;
        }

        let release_year = steam_meta
            .as_ref()
            .and_then(|m| m.release_year)
            .or_else(|| gog_meta.as_ref().and_then(|m| m.release_year));
        let now = unix_now();

        match daemon
            .db
            .write(move |tx| {
                if games::get(tx, id)?.is_none() {
                    return Ok(false);
                }
                let current = metadata::get(tx, id)?;
                let source_label = if steam_meta.is_some() {
                    "steam".to_string()
                } else if gog_meta.is_some() {
                    "gog".to_string()
                } else if protondb_res.is_some() || deck_status.is_some() || steam_appid.is_some() {
                    "steam".to_string()
                } else {
                    current
                        .as_ref()
                        .map(|m| m.source.clone())
                        .unwrap_or_else(|| "unknown".into())
                };
                let pick_vec = |a: Option<&Vec<String>>,
                                b: Option<&Vec<String>>,
                                prev: Option<&Vec<String>>| {
                    if let Some(v) = a.filter(|v| !v.is_empty()) {
                        return v.clone();
                    }
                    if let Some(v) = b.filter(|v| !v.is_empty()) {
                        return v.clone();
                    }
                    prev.cloned().unwrap_or_default()
                };
                let meta = GameMetadata {
                    game_id: id,
                    summary: steam_meta
                        .as_ref()
                        .and_then(|m| m.summary.clone())
                        .or_else(|| gog_meta.as_ref().and_then(|m| m.summary.clone()))
                        .or_else(|| current.as_ref().and_then(|m| m.summary.clone())),
                    developers: pick_vec(
                        steam_meta.as_ref().map(|m| &m.developers),
                        gog_meta.as_ref().map(|m| &m.developers),
                        current.as_ref().map(|m| &m.developers),
                    ),
                    publishers: pick_vec(
                        steam_meta.as_ref().map(|m| &m.publishers),
                        gog_meta.as_ref().map(|m| &m.publishers),
                        current.as_ref().map(|m| &m.publishers),
                    ),
                    genres: pick_vec(
                        steam_meta.as_ref().map(|m| &m.genres),
                        gog_meta.as_ref().map(|m| &m.genres),
                        current.as_ref().map(|m| &m.genres),
                    ),
                    metacritic_score: steam_meta
                        .as_ref()
                        .and_then(|m| m.metacritic_score)
                        .or_else(|| gog_meta.as_ref().and_then(|m| m.metacritic_score))
                        .or_else(|| current.as_ref().and_then(|m| m.metacritic_score)),
                    protondb_tier: protondb_res
                        .as_ref()
                        .map(|(t, _)| t.clone())
                        .or_else(|| current.as_ref().and_then(|m| m.protondb_tier.clone())),
                    protondb_confidence: protondb_res
                        .as_ref()
                        .and_then(|(_, c)| c.clone())
                        .or_else(|| current.as_ref().and_then(|m| m.protondb_confidence.clone())),
                    steam_deck_status: deck_status
                        .or_else(|| current.as_ref().and_then(|m| m.steam_deck_status.clone())),
                    steam_appid: steam_appid
                        .or_else(|| current.as_ref().and_then(|m| m.steam_appid.clone())),
                    source: source_label,
                    updated_at: now,
                };
                metadata::upsert(tx, &meta)?;
                if let Some(year) = release_year {
                    games::set_release_year_if_unset(tx, id, year, now)?;
                }
                Ok(true)
            })
            .await
        {
            Ok(true) => {
                updated_any = true;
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
            Ok(false) => continue,
            Err(err) if is_missing_game_db_error(&err) => {
                tracing::debug!(%err, game_id = %id, "skipping metadata update for removed game");
                continue;
            }
            Err(err) => return Err(err.into()),
        }
    }

    if dirty_since_emit {
        daemon.emit(Event::LibraryChanged { game: None });
    }
    if explicit
        && !updated_any
        && let Some(err) = first_provider_err
    {
        return Err(err);
    }

    Ok(())
}
