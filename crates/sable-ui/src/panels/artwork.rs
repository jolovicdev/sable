//! Artwork picker modal state and update logic.

use std::future::Future;
use std::sync::Arc;

use iced::Task;
use sable_core::GameId;
use sable_core::records::MediaKind;
use sable_ipc::client::Client;
use sable_ipc::{ArtworkCandidate, MediaInput};

use crate::app::{App, Message, err, load_detail_for, load_games};
use crate::panels::pick_file;

fn art_task<T: Send + 'static>(
    fut: impl Future<Output = T> + Send + 'static,
    f: impl FnOnce(T) -> ArtworkMsg + Send + 'static,
) -> Task<Message> {
    Task::perform(fut, move |r| Message::Artwork(f(r)))
}

pub struct ArtworkPickerState {
    pub open: bool,
    pub game_id: Option<GameId>,
    pub game_slug: String,
    pub original_title: String,
    pub steam_appid: Option<String>,
    pub kind: MediaKind,
    pub query: String,
    pub search_seq: u64,
    pub candidates: Vec<ArtworkCandidate>,
    pub loading: bool,
    pub applying: bool,
    pub error: Option<String>,
}

impl Default for ArtworkPickerState {
    fn default() -> Self {
        Self {
            open: false,
            game_id: None,
            game_slug: String::new(),
            original_title: String::new(),
            steam_appid: None,
            kind: MediaKind::Cover,
            query: String::new(),
            search_seq: 0,
            candidates: Vec::new(),
            loading: false,
            applying: false,
            error: None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ArtworkMsg {
    Open,
    Close,
    Kind(MediaKind),
    Query(String),
    Search,
    Results(
        GameId,
        MediaKind,
        u64,
        Result<Vec<ArtworkCandidate>, String>,
    ),
    SelectUrl(String),
    BrowseLocal,
    PickedLocal(GameId, String, MediaKind, Option<String>),
    Applied(GameId, String, Result<(), String>),
}

/// Only binds the game's Steam appid when the user has not typed a custom search query.
pub(crate) fn effective_steam_appid(a: &ArtworkPickerState) -> Option<String> {
    a.query
        .trim()
        .eq_ignore_ascii_case(a.original_title.trim())
        .then(|| a.steam_appid.clone())
        .flatten()
}

fn search_artwork_task(
    client: Arc<Client>,
    game_id: GameId,
    query: String,
    kind: MediaKind,
    seq: u64,
    steam_appid: Option<String>,
) -> Task<Message> {
    art_task(
        async move {
            client
                .search_artwork(query, kind, steam_appid)
                .await
                .map_err(err)
        },
        move |res| ArtworkMsg::Results(game_id, kind, seq, res),
    )
}

pub fn update_artwork(app: &mut App, msg: ArtworkMsg) -> Task<Message> {
    use ArtworkMsg::*;
    match msg {
        Open => {
            let Some(d) = &app.detail else {
                return Task::none();
            };
            let game_id = d.game.id;
            let slug = d.game.slug.clone();
            let title = d.game.title.clone();
            let steam_appid = d
                .metadata
                .as_ref()
                .and_then(|m| m.steam_appid.clone())
                .or_else(|| {
                    d.sources
                        .iter()
                        .find(|s| s.provider == "steam")
                        .map(|s| s.external_id.clone())
                });
            let kind = MediaKind::Cover;
            let seq = app.artwork.search_seq.wrapping_add(1);
            app.artwork = ArtworkPickerState {
                open: true,
                game_id: Some(game_id),
                game_slug: slug,
                original_title: title.clone(),
                steam_appid: steam_appid.clone(),
                kind,
                query: title.clone(),
                search_seq: seq,
                candidates: Vec::new(),
                loading: app.client.is_some(),
                applying: false,
                error: None,
            };
            if let Some(c) = app.client.clone() {
                return search_artwork_task(c, game_id, title, kind, seq, steam_appid);
            }
        }
        Close => app.artwork.open = false,
        Kind(kind) => {
            if app.artwork.applying {
                return Task::none();
            }
            app.artwork.kind = kind;
            app.artwork.candidates.clear();
            app.artwork.error = None;
            app.artwork.search_seq = app.artwork.search_seq.wrapping_add(1);
            let seq = app.artwork.search_seq;
            if let (Some(c), Some(gid)) = (app.client.clone(), app.artwork.game_id) {
                let appid = effective_steam_appid(&app.artwork);
                app.artwork.loading = true;
                return search_artwork_task(c, gid, app.artwork.query.clone(), kind, seq, appid);
            }
        }
        Query(q) => {
            if !app.artwork.applying {
                app.artwork.query = q;
            }
        }
        Search => {
            if app.artwork.applying {
                return Task::none();
            }
            app.artwork.search_seq = app.artwork.search_seq.wrapping_add(1);
            let seq = app.artwork.search_seq;
            if let (Some(c), Some(gid)) = (app.client.clone(), app.artwork.game_id) {
                let appid = effective_steam_appid(&app.artwork);
                app.artwork.loading = true;
                app.artwork.error = None;
                return search_artwork_task(
                    c,
                    gid,
                    app.artwork.query.clone(),
                    app.artwork.kind,
                    seq,
                    appid,
                );
            }
        }
        Results(gid, kind, seq, Ok(items)) => {
            if app.artwork.game_id == Some(gid)
                && app.artwork.kind == kind
                && app.artwork.search_seq == seq
            {
                app.artwork.loading = false;
                app.artwork.candidates = items;
                app.artwork.error = None;
            }
        }
        Results(gid, kind, seq, Err(e)) => {
            if app.artwork.game_id == Some(gid)
                && app.artwork.kind == kind
                && app.artwork.search_seq == seq
            {
                app.artwork.loading = false;
                app.artwork.error = Some(e);
            }
        }
        SelectUrl(url) => {
            if app.artwork.applying {
                return Task::none();
            }
            if let (Some(c), Some(gid)) = (app.client.clone(), app.artwork.game_id) {
                let slug = app.artwork.game_slug.clone();
                let kind = app.artwork.kind;
                app.artwork.applying = true;
                app.artwork.error = None;
                let slug_cb = slug.clone();
                return art_task(
                    async move {
                        c.set_media(slug, kind, MediaInput::Url(url))
                            .await
                            .map_err(err)
                    },
                    move |res| Applied(gid, slug_cb, res),
                );
            }
        }
        BrowseLocal => {
            if app.artwork.applying {
                return Task::none();
            }
            if let Some(gid) = app.artwork.game_id {
                let slug = app.artwork.game_slug.clone();
                let kind = app.artwork.kind;
                return art_task(pick_file("Choose artwork image"), move |p| {
                    PickedLocal(gid, slug, kind, p)
                });
            }
        }
        PickedLocal(gid, slug, kind, Some(path)) => {
            if app.artwork.applying || app.artwork.game_id != Some(gid) || !app.artwork.open {
                return Task::none();
            }
            if let Some(c) = app.client.clone() {
                app.artwork.applying = true;
                app.artwork.error = None;
                let slug_cb = slug.clone();
                return art_task(
                    async move {
                        c.set_media(slug, kind, MediaInput::LocalFile(path.into()))
                            .await
                            .map_err(err)
                    },
                    move |res| Applied(gid, slug_cb, res),
                );
            }
        }
        PickedLocal(_, _, _, None) => {}
        Applied(gid, slug, Ok(())) => {
            if app.artwork.game_id == Some(gid) {
                app.artwork.applying = false;
                app.artwork.open = false;
            }
            app.notice = Some(("Artwork updated".into(), false));
            if let Some(c) = app.client.clone() {
                let mut tasks = vec![load_games(c.clone())];
                if app.detail.as_ref().is_some_and(|d| d.game.id == gid) && !slug.is_empty() {
                    tasks.push(load_detail_for(app, c, slug));
                }
                return Task::batch(tasks);
            }
        }
        Applied(gid, _, Err(e)) => {
            if app.artwork.game_id == Some(gid) {
                app.artwork.applying = false;
                app.artwork.error = Some(e);
            } else {
                app.notice = Some((e, true));
            }
        }
    }
    Task::none()
}
