//! Background artwork processing: converts imported artwork to cached WebP,
//! fetches missing artwork, and records OKLCH palettes for the UI.

use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::records::{MediaAsset, MediaKind};
use sable_core::{GameId, SableError};
use sable_db::repo::{games, media, sources};
use sable_ipc::Event;
use sable_media::fetch::{ArtworkQuery, Fetcher};
use tokio::sync::Mutex;

use crate::paths::env_or;
use crate::state::Daemon;

pub const STEAMGRIDDB_SERVICE: &str = "steamgriddb";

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

async fn refresh(daemon: &Arc<Daemon>, only: Option<GameId>) -> Result<(), SableError> {
    let client = sable_wine::download::http_client()?;
    let fetcher = Fetcher {
        client: &client,
        steamgriddb_api: env_or(
            "SABLE_STEAMGRIDDB_API",
            "https://www.steamgriddb.com/api/v2",
        ),
        steamgriddb_key: crate::stores::secret(STEAMGRIDDB_SERVICE)
            .await
            .ok()
            .flatten(),
        steam_cdn: env_or("SABLE_STEAM_CDN", "https://cdn.cloudflare.steamstatic.com"),
    };
    for game in daemon
        .db
        .read(games::list)
        .await?
        .into_iter()
        .filter(|g| only.is_none_or(|id| id == g.id))
    {
        let id = game.id;
        let (assets, srcs) = daemon
            .db
            .read(move |c| Ok((media::list_for_game(c, id)?, sources::list_for_game(c, id)?)))
            .await?;
        let dir = daemon.paths.media().join(id.to_string());
        let mut raw: Vec<(MediaKind, Utf8PathBuf)> = assets
            .iter()
            .filter(|a| {
                a.local_path.extension() != Some("webp")
                    || a.accent_oklch.is_none()
                        && matches!(a.kind, MediaKind::Cover | MediaKind::HeroBanner)
            })
            .map(|a| (a.kind, a.local_path.clone()))
            .collect();
        if !assets.iter().any(|a| a.kind == MediaKind::Cover) {
            let query = ArtworkQuery {
                title: game.title.clone(),
                steam_appid: srcs
                    .iter()
                    .find(|s| s.provider == "steam")
                    .map(|s| s.external_id.clone()),
                store_cover: srcs
                    .iter()
                    .find_map(|s| s.metadata["cover_url"].as_str().map(str::to_string)),
            };
            raw.extend(fetcher.fetch(&query, &dir).await);
        }
        if raw.is_empty() {
            continue;
        }
        let processed = tokio::task::spawn_blocking(move || {
            raw.into_iter()
                .filter_map(
                    |(kind, src)| match sable_media::thumbs::process(&src, kind, &dir) {
                        Ok(p) => {
                            if !src.as_str().ends_with(".webp") {
                                let _ = std::fs::remove_file(&src);
                            }
                            Some((kind, p))
                        }
                        Err(err) => {
                            tracing::debug!(%err, "cannot process artwork");
                            None
                        }
                    },
                )
                .collect::<Vec<_>>()
        })
        .await
        .map_err(SableError::internal)?;
        if processed.is_empty() {
            continue;
        }
        let rows: Vec<MediaAsset> = processed
            .into_iter()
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
        daemon
            .db
            .write(move |tx| rows.iter().try_for_each(|r| media::upsert(tx, r)))
            .await?;
        daemon.emit(Event::LibraryChanged { game: Some(id) });
    }
    Ok(())
}
