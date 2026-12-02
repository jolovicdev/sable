//! Background artwork processing, artwork search, and manual artwork assignment.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::records::{MediaAsset, MediaKind};
use sable_core::{GameId, SableError};
use sable_db::repo::{games, media, metadata, sources};
use sable_ipc::{ArtworkCandidate, Event, MediaInput};
use sable_media::fetch::{ArtworkQuery, Fetcher};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

use crate::paths::env_or;
use crate::state::Daemon;

pub const STEAMGRIDDB_SERVICE: &str = "steamgriddb";

async fn game_lock(id: GameId) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<std::sync::Mutex<HashMap<GameId, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(Default::default);
    let mut guard = crate::state::lock(map);
    guard
        .entry(id)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

const ALL_KINDS: [MediaKind; 4] = [
    MediaKind::Cover,
    MediaKind::HeroBanner,
    MediaKind::Logo,
    MediaKind::Icon,
];

async fn make_fetcher(client: &reqwest::Client) -> Fetcher<'_> {
    Fetcher {
        client,
        steamgriddb_api: env_or(
            "SABLE_STEAMGRIDDB_API",
            "https://www.steamgriddb.com/api/v2",
        ),
        steamgriddb_key: crate::stores::secret(STEAMGRIDDB_SERVICE)
            .await
            .ok()
            .flatten(),
        steam_cdn: env_or("SABLE_STEAM_CDN", "https://cdn.cloudflare.steamstatic.com"),
        steam_store_api: env_or("SABLE_STEAM_STORE_API", "https://store.steampowered.com"),
        gog_catalog_api: env_or("SABLE_GOG_CATALOG_API", "https://catalog.gog.com"),
    }
}

/// Copies artwork files into Sable's media directory and returns asset rows ready to upsert.
pub fn import_files<'a>(
    daemon: &Daemon,
    game_id: GameId,
    files: impl IntoIterator<Item = (MediaKind, &'a Utf8Path)>,
    source: &str,
    require_dimensions: bool,
) -> Vec<MediaAsset> {
    let dir = daemon.paths.media().join(game_id.to_string());
    files
        .into_iter()
        .filter_map(|(kind, src)| {
            let size = imagesize::size(src).ok();
            if require_dimensions && size.is_none() {
                return None;
            }
            let dst = dir.join(format!(
                "{}.{}",
                kind.as_str(),
                src.extension().unwrap_or("img")
            ));
            std::fs::create_dir_all(&dir).ok()?;
            std::fs::copy(src, &dst).ok()?;
            let (width, height) = size
                .map(|s| {
                    (
                        u32::try_from(s.width).unwrap_or(0),
                        u32::try_from(s.height).unwrap_or(0),
                    )
                })
                .unwrap_or((0, 0));
            Some(MediaAsset {
                game_id,
                kind,
                local_path: dst,
                width,
                height,
                accent_oklch: None,
                secondary_oklch: None,
                source: source.to_string(),
            })
        })
        .collect()
}

pub fn spawn_refresh(daemon: Arc<Daemon>, only: Option<GameId>) {
    static LOCK: Mutex<()> = Mutex::const_new(());
    tokio::spawn(async move {
        let _guard = LOCK.lock().await;
        if let Err(err) = refresh(&daemon, only).await {
            tracing::warn!(%err, "artwork refresh failed");
        }
    });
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

async fn refresh(daemon: &Arc<Daemon>, only: Option<GameId>) -> Result<(), SableError> {
    let client = sable_wine::download::api_http_client()?;
    let fetcher = make_fetcher(&client).await;
    let single_game = only.is_some();
    let mut dirty_since_emit = false;
    let mut last_emit = std::time::Instant::now();
    for game in daemon
        .db
        .read(games::list)
        .await?
        .into_iter()
        .filter(|g| only.is_none_or(|id| id == g.id))
    {
        let id = game.id;
        let lock = game_lock(id).await;
        let _game_guard = lock.lock().await;
        let Some((assets, srcs, meta)) = daemon
            .db
            .read(move |c| {
                if games::get(c, id)?.is_none() {
                    return Ok(None);
                }
                Ok(Some((
                    media::list_for_game(c, id)?,
                    sources::list_for_game(c, id)?,
                    metadata::get(c, id)?,
                )))
            })
            .await?
        else {
            continue;
        };

        let manual_kinds: HashSet<MediaKind> = assets
            .iter()
            .filter(|a| a.source == "manual")
            .map(|a| a.kind)
            .collect();

        let missing: Vec<MediaKind> = ALL_KINDS
            .into_iter()
            .filter(|kind| {
                !manual_kinds.contains(kind)
                    && !assets
                        .iter()
                        .any(|a| a.kind == *kind && a.local_path.is_file())
            })
            .collect();

        let dir = daemon.paths.media().join(id.to_string());
        let mut raw: Vec<(MediaKind, Utf8PathBuf)> = assets
            .iter()
            .filter(|a| {
                a.source != "manual"
                    && a.local_path.is_file()
                    && (a.local_path.extension() != Some("webp")
                        || (a.accent_oklch.is_none()
                            && matches!(a.kind, MediaKind::Cover | MediaKind::HeroBanner)))
            })
            .map(|a| (a.kind, a.local_path.clone()))
            .collect();

        if !missing.is_empty() {
            let query = ArtworkQuery {
                title: game.title.clone(),
                steam_appid: srcs
                    .iter()
                    .find(|s| s.provider == "steam")
                    .map(|s| s.external_id.clone())
                    .or_else(|| meta.and_then(|m| m.steam_appid)),
                store_cover: srcs
                    .iter()
                    .find_map(|s| s.metadata["cover_url"].as_str().map(str::to_string)),
            };
            for (kind, path) in fetcher.fetch(&query, &dir, &missing).await {
                if !manual_kinds.contains(&kind) && !raw.iter().any(|(k, _)| *k == kind) {
                    raw.push((kind, path));
                }
            }
        }
        if raw.is_empty() {
            continue;
        }
        let process_dir = dir.clone();
        let processed = tokio::task::spawn_blocking(move || {
            raw.into_iter()
                .filter_map(|(kind, src)| {
                    match sable_media::thumbs::process(&src, kind, &process_dir) {
                        Ok(p) => {
                            if src.file_name().is_some_and(|n| n.starts_with("raw-")) {
                                let _ = std::fs::remove_file(&src);
                            }
                            Some((kind, p))
                        }
                        Err(err) => {
                            tracing::debug!(%err, "cannot process artwork");
                            if src.file_name().is_some_and(|n| n.starts_with("raw-")) {
                                let _ = std::fs::remove_file(&src);
                            }
                            None
                        }
                    }
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(SableError::internal)?;
        if processed.is_empty() {
            continue;
        }
        let rows: Vec<MediaAsset> = processed
            .into_iter()
            .filter(|(kind, _)| !manual_kinds.contains(kind))
            .map(|(kind, p)| MediaAsset {
                game_id: id,
                kind,
                local_path: p.path,
                width: p.width,
                height: p.height,
                accent_oklch: p.accent,
                secondary_oklch: p.secondary,
                source: assets
                    .iter()
                    .find(|a| a.kind == kind)
                    .map(|a| a.source.clone())
                    .unwrap_or_else(|| "fetched".into()),
            })
            .collect();
        if rows.is_empty() {
            continue;
        }
        let existing_paths: HashMap<MediaKind, Utf8PathBuf> = assets
            .iter()
            .map(|a| (a.kind, a.local_path.clone()))
            .collect();
        let rows_for_cleanup: Vec<(MediaKind, Utf8PathBuf)> = rows
            .iter()
            .map(|r| (r.kind, r.local_path.clone()))
            .collect();
        match daemon
            .db
            .write(move |tx| {
                if games::get(tx, id)?.is_none() {
                    return Ok(Vec::new());
                }
                let mut committed = Vec::new();
                for r in &rows {
                    if media::get(tx, r.game_id, r.kind)?
                        .is_some_and(|existing| existing.source == "manual")
                    {
                        continue;
                    }
                    media::upsert(tx, r)?;
                    committed.push((r.kind, r.local_path.clone()));
                }
                Ok(committed)
            })
            .await
        {
            Ok(committed) if !committed.is_empty() => {
                for (kind, path) in &committed {
                    sable_media::thumbs::prune_stale(&dir, *kind, path);
                    if let Some(prev) = existing_paths.get(kind)
                        && prev != path
                        && prev.parent() == Some(dir.as_path())
                    {
                        let _ = std::fs::remove_file(prev);
                    }
                }
                for (kind, path) in &rows_for_cleanup {
                    if !committed.iter().any(|(ck, _)| ck == kind)
                        && existing_paths.get(kind) != Some(path)
                    {
                        let _ = std::fs::remove_file(path);
                    }
                }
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
            Ok(_) => {
                for (kind, path) in &rows_for_cleanup {
                    if existing_paths.get(kind) != Some(path) {
                        let _ = std::fs::remove_file(path);
                    }
                }
                continue;
            }
            Err(err) if is_missing_game_db_error(&err) => {
                for (kind, path) in &rows_for_cleanup {
                    if existing_paths.get(kind) != Some(path) {
                        let _ = std::fs::remove_file(path);
                    }
                }
                tracing::debug!(%err, game_id = %id, "skipping artwork update for removed game");
                continue;
            }
            Err(err) => {
                for (kind, path) in &rows_for_cleanup {
                    if existing_paths.get(kind) != Some(path) {
                        let _ = std::fs::remove_file(path);
                    }
                }
                return Err(err.into());
            }
        }
    }
    if dirty_since_emit {
        daemon.emit(Event::LibraryChanged { game: None });
    }
    Ok(())
}

fn find_cached_thumb(cache_dir: &Utf8Path, hash: &str) -> Option<Utf8PathBuf> {
    sable_media::thumbs::THUMB_EXTENSIONS
        .iter()
        .map(|ext| cache_dir.join(format!("{hash}.{ext}")))
        .find(|path| std::fs::metadata(path).is_ok_and(|m| m.len() > 0))
}

pub async fn search_artwork(
    daemon: &Daemon,
    query: String,
    kind: MediaKind,
    steam_appid: Option<String>,
) -> Result<Vec<ArtworkCandidate>, SableError> {
    let client = sable_wine::download::api_http_client()?;
    let fetcher = make_fetcher(&client).await;
    let mut raw = fetcher
        .search_candidates(&query, kind, steam_appid.as_deref())
        .await?;
    raw.truncate(12);

    let cache_dir = daemon.paths.cache.join("artwork-search");
    std::fs::create_dir_all(&cache_dir)?;

    let mut thumb_paths: Vec<Option<Utf8PathBuf>> = vec![None; raw.len()];
    let mut tasks = JoinSet::new();

    for (idx, cand) in raw.iter().enumerate() {
        let hash = format!("{:x}", Sha256::digest(cand.thumb_url.as_bytes()));
        if let Some(existing) = find_cached_thumb(&cache_dir, &hash) {
            thumb_paths[idx] = Some(existing);
            continue;
        }
        let client = client.clone();
        let url = cand.thumb_url.clone();
        let cache_dir = cache_dir.clone();
        tasks.spawn(async move {
            let Ok(resp) = client.get(&url).send().await else {
                return (idx, None);
            };
            let Ok(mut resp) = resp.error_for_status() else {
                return (idx, None);
            };
            if resp
                .content_length()
                .is_some_and(|len| len > sable_media::fetch::MAX_ARTWORK_BYTES as u64)
            {
                return (idx, None);
            }
            let mut bytes = Vec::new();
            loop {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        if bytes.len().saturating_add(chunk.len())
                            > sable_media::fetch::MAX_ARTWORK_BYTES
                        {
                            return (idx, None);
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok(None) => break,
                    Err(_) => return (idx, None),
                }
            }
            let Some(ext) = sable_media::thumbs::guessed_extension(&bytes) else {
                return (idx, None);
            };
            let dest = cache_dir.join(format!("{hash}.{ext}"));
            let tmp = Utf8PathBuf::from(format!("{dest}.{}.part", sable_core::TxId::new()));
            if std::fs::write(&tmp, &bytes).is_ok() && std::fs::rename(&tmp, &dest).is_ok() {
                (idx, Some(dest))
            } else {
                let _ = std::fs::remove_file(&tmp);
                (idx, None)
            }
        });
    }

    while let Some(joined) = tasks.join_next().await {
        if let Ok((idx, path)) = joined
            && let Some(slot) = thumb_paths.get_mut(idx)
        {
            *slot = path;
        }
    }

    Ok(raw
        .into_iter()
        .zip(thumb_paths)
        .map(|(c, thumb_path)| ArtworkCandidate {
            url: c.url,
            thumb_url: c.thumb_url,
            thumb_path,
            source: c.source,
            title: c.title,
            width: c.width,
            height: c.height,
        })
        .collect())
}

pub async fn set_media(
    daemon: &Daemon,
    game_ref: &str,
    kind: MediaKind,
    input: MediaInput,
) -> Result<(), SableError> {
    let game = daemon.find_game(game_ref).await?;
    let lock = game_lock(game.id).await;
    let _game_guard = lock.lock().await;
    let gid = game.id;
    let previous_path = daemon
        .db
        .read(move |c| media::get(c, gid, kind))
        .await?
        .map(|a| a.local_path);
    let dir = daemon.paths.media().join(game.id.to_string());
    let (src, temp_file) = match input {
        MediaInput::Url(url) => {
            let client = sable_wine::download::api_http_client()?;
            let fetcher = Fetcher::new(&client);
            let tmp = dir.join(format!("manual-src-{}", kind.as_str()));
            if let Err(err) = fetcher.download_to(&url, &tmp).await {
                let _ = std::fs::remove_file(&tmp);
                return Err(err);
            }
            (tmp.clone(), Some(tmp))
        }
        MediaInput::LocalFile(path) => {
            if !path.is_file() {
                return Err(SableError::not_found("file", path));
            }
            (path, None)
        }
    };

    let out_dir = dir.clone();
    let process_res =
        tokio::task::spawn_blocking(move || sable_media::thumbs::process(&src, kind, &out_dir))
            .await
            .map_err(SableError::internal);

    if let Some(tmp) = temp_file {
        let _ = std::fs::remove_file(tmp);
    }

    let processed = process_res??;
    let new_path = processed.path.clone();

    let asset = MediaAsset {
        game_id: game.id,
        kind,
        local_path: processed.path,
        width: processed.width,
        height: processed.height,
        accent_oklch: processed.accent,
        secondary_oklch: processed.secondary,
        source: "manual".into(),
    };
    if let Err(err) = daemon.db.write(move |tx| media::upsert(tx, &asset)).await {
        if previous_path.as_ref() != Some(&new_path) {
            let _ = std::fs::remove_file(&new_path);
        }
        return Err(err.into());
    }
    sable_media::thumbs::prune_stale(&dir, kind, &new_path);
    if let Some(prev) = &previous_path
        && prev != &new_path
        && prev.parent() == Some(dir.as_path())
    {
        let _ = std::fs::remove_file(prev);
    }
    daemon.emit(Event::LibraryChanged {
        game: Some(game.id),
    });
    Ok(())
}
