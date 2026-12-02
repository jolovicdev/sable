//! Artwork sources: Steam Store, SteamGridDB, GOG catalog and store CDNs.

use std::collections::HashSet;
use std::io::Write;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::SableError;
use sable_core::records::MediaKind;
use serde::Deserialize;
use serde_json::Value;

pub const MAX_ARTWORK_BYTES: usize = 25 * 1024 * 1024;

fn valid_steam_appid(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim)
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

fn net(e: impl std::fmt::Display) -> SableError {
    SableError::Network {
        message: e.to_string(),
    }
}

fn url_encode(input: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push_str("%20"),
            b => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

fn normalize_alnum(input: &str) -> String {
    input
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn normalize_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else {
        trimmed.to_string()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ArtworkQuery {
    pub title: String,
    pub steam_appid: Option<String>,
    pub store_cover: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SteamSearchItem {
    #[serde(alias = "id")]
    pub appid: u64,
    pub name: String,
    #[serde(default)]
    pub tiny_image: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawArtworkCandidate {
    pub url: String,
    pub thumb_url: String,
    pub source: String,
    pub title: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

pub struct Fetcher<'a> {
    pub client: &'a reqwest::Client,
    pub steamgriddb_api: String,
    pub steamgriddb_key: Option<String>,
    pub steam_cdn: String,
    pub steam_store_api: String,
    pub gog_catalog_api: String,
}

impl<'a> Fetcher<'a> {
    pub fn new(client: &'a reqwest::Client) -> Self {
        Self {
            client,
            steamgriddb_api: "https://www.steamgriddb.com/api/v2".into(),
            steamgriddb_key: None,
            steam_cdn: "https://cdn.cloudflare.steamstatic.com".into(),
            steam_store_api: "https://store.steampowered.com".into(),
            gog_catalog_api: "https://catalog.gog.com".into(),
        }
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response, SableError> {
        req.send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(net)
    }

    async fn download(&self, url: &str, dest: &Utf8Path) -> Result<Utf8PathBuf, SableError> {
        let trimmed = url.trim();
        if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
            return Err(SableError::invalid(format!(
                "unsupported artwork URL scheme: {url}"
            )));
        }
        let mut resp = self.send(self.client.get(trimmed)).await?;
        if resp
            .content_length()
            .is_some_and(|len| len > MAX_ARTWORK_BYTES as u64)
        {
            return Err(SableError::invalid(format!(
                "artwork download exceeds {MAX_ARTWORK_BYTES} bytes"
            )));
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = Utf8PathBuf::from(format!("{dest}.part"));
        let write_res: Result<(), SableError> = async {
            let mut file = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            let mut total = 0usize;
            let mut header = Vec::with_capacity(64);
            while let Some(chunk) = resp.chunk().await.map_err(net)? {
                total = total.saturating_add(chunk.len());
                if total > MAX_ARTWORK_BYTES {
                    return Err(SableError::invalid(format!(
                        "artwork download exceeds {MAX_ARTWORK_BYTES} bytes"
                    )));
                }
                if header.len() < 64 {
                    let take = (64 - header.len()).min(chunk.len());
                    header.extend_from_slice(&chunk[..take]);
                }
                file.write_all(&chunk)?;
            }
            if total == 0 || !crate::thumbs::is_supported_image(&header) {
                return Err(SableError::invalid(format!(
                    "artwork download from {trimmed} is not a supported image"
                )));
            }
            file.flush()?;
            Ok(())
        }
        .await;
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = std::fs::rename(&tmp, dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(dest.to_path_buf())
    }

    /// Downloads `url` atomically into `dest`.
    pub async fn download_to(&self, url: &str, dest: &Utf8Path) -> Result<Utf8PathBuf, SableError> {
        self.download(url, dest).await
    }

    /// Queries Steam's public store search endpoint.
    pub async fn search_steam_store(
        &self,
        query: &str,
    ) -> Result<Vec<SteamSearchItem>, SableError> {
        let encoded = url_encode(query.trim());
        if encoded.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!(
            "{}/api/storesearch/?term={encoded}&l=english&cc=US",
            self.steam_store_api.trim_end_matches('/')
        );
        #[derive(Deserialize)]
        struct SearchResponse {
            #[serde(default)]
            items: Vec<SteamSearchItem>,
        }
        let doc: SearchResponse = self
            .send(self.client.get(url))
            .await?
            .json()
            .await
            .map_err(net)?;
        Ok(doc.items)
    }

    /// Resolves a Steam appid from a game title using normalized alphanumeric comparison,
    /// propagating network/HTTP errors from the Steam Store API.
    pub async fn try_resolve_steam_appid(&self, title: &str) -> Result<Option<String>, SableError> {
        let target = normalize_alnum(title);
        if target.is_empty() {
            return Ok(None);
        }
        let items = self.search_steam_store(title).await?;
        Ok(items
            .into_iter()
            .find(|item| normalize_alnum(&item.name) == target)
            .map(|item| item.appid.to_string()))
    }

    /// Resolves a Steam appid from a game title using normalized alphanumeric comparison.
    pub async fn resolve_steam_appid(&self, title: &str) -> Option<String> {
        self.try_resolve_steam_appid(title).await.ok().flatten()
    }

    async fn sgdb(&self, path: &str) -> Result<Value, SableError> {
        let key = self
            .steamgriddb_key
            .as_deref()
            .ok_or_else(|| SableError::Keyring {
                message: "no SteamGridDB API key".into(),
            })?;
        self.send(
            self.client
                .get(format!(
                    "{}{path}",
                    self.steamgriddb_api.trim_end_matches('/')
                ))
                .bearer_auth(key),
        )
        .await?
        .json()
        .await
        .map_err(net)
    }

    async fn sgdb_game_id(
        &self,
        title: &str,
        steam_appid: Option<&str>,
    ) -> Result<Option<u64>, SableError> {
        if let Some(appid) = valid_steam_appid(steam_appid) {
            match self.sgdb(&format!("/games/steam/{appid}")).await {
                Ok(doc) => {
                    if let Some(id) = doc["data"]["id"].as_u64() {
                        return Ok(Some(id));
                    }
                }
                Err(err) => {
                    tracing::debug!(
                        %err,
                        %appid,
                        "SteamGridDB steam appid lookup failed, falling back to title search"
                    );
                }
            }
        }
        let term: String = title
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect();
        let cleaned = term.split_whitespace().collect::<Vec<_>>().join(" ");
        if cleaned.is_empty() {
            return Ok(None);
        }
        let query = url_encode(&cleaned);
        let doc = self.sgdb(&format!("/search/autocomplete/{query}")).await?;
        Ok(doc["data"][0]["id"].as_u64())
    }

    /// Downloads missing artwork kinds into `dir` as raw files, keyed by kind.
    pub async fn fetch(
        &self,
        q: &ArtworkQuery,
        dir: &Utf8Path,
        missing: &[MediaKind],
    ) -> Vec<(MediaKind, Utf8PathBuf)> {
        if missing.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let has =
            |out: &[(MediaKind, Utf8PathBuf)], kind: MediaKind| out.iter().any(|(k, _)| *k == kind);
        let wants = |out: &[(MediaKind, Utf8PathBuf)], kind: MediaKind| {
            missing.contains(&kind) && !has(out, kind)
        };

        let resolved_appid = match valid_steam_appid(q.steam_appid.as_deref()) {
            Some(id) => Some(id.to_string()),
            None if !q.title.trim().is_empty() => self.resolve_steam_appid(&q.title).await,
            None => None,
        };

        if let Some(appid) = &resolved_appid {
            let cdn = self.steam_cdn.trim_end_matches('/');
            if wants(&out, MediaKind::Cover) {
                for file in [
                    "library_600x900_2x.jpg",
                    "library_600x900.jpg",
                    "header.jpg",
                ] {
                    let url = format!("{cdn}/steam/apps/{appid}/{file}");
                    if let Ok(p) = self
                        .download(&url, &dir.join(format!("raw-cover-{file}")))
                        .await
                    {
                        out.push((MediaKind::Cover, p));
                        break;
                    }
                }
            }
            for (kind, file) in [
                (MediaKind::HeroBanner, "library_hero.jpg"),
                (MediaKind::Logo, "logo.png"),
            ] {
                if !wants(&out, kind) {
                    continue;
                }
                let url = format!("{cdn}/steam/apps/{appid}/{file}");
                if let Ok(p) = self
                    .download(&url, &dir.join(format!("raw-{}-{file}", kind.as_str())))
                    .await
                {
                    out.push((kind, p));
                }
            }
        }

        if wants(&out, MediaKind::Cover)
            && let Some(url) = &q.store_cover
            && let Ok(p) = self.download(url, &dir.join("raw-cover")).await
        {
            out.push((MediaKind::Cover, p));
        }

        let still_missing = missing.iter().any(|k| !has(&out, *k));
        if still_missing && self.steamgriddb_key.is_some() {
            match self.sgdb_game_id(&q.title, resolved_appid.as_deref()).await {
                Ok(Some(id)) => {
                    for (kind, ep) in [
                        (
                            MediaKind::Cover,
                            format!("/grids/game/{id}?dimensions=600x900"),
                        ),
                        (MediaKind::HeroBanner, format!("/heroes/game/{id}")),
                        (MediaKind::Logo, format!("/logos/game/{id}")),
                        (MediaKind::Icon, format!("/icons/game/{id}")),
                    ] {
                        if !wants(&out, kind) {
                            continue;
                        }
                        if let Ok(doc) = self.sgdb(&ep).await
                            && let Some(url) = doc["data"][0]["url"].as_str()
                            && let Ok(p) = self
                                .download(url, &dir.join(format!("raw-sgdb-{}", kind.as_str())))
                                .await
                        {
                            out.push((kind, p));
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => tracing::debug!(%err, title = %q.title, "SteamGridDB lookup failed"),
            }
        }
        out
    }

    fn steam_candidate(&self, appid: &str, title: &str, kind: MediaKind) -> RawArtworkCandidate {
        let cdn = self.steam_cdn.trim_end_matches('/');
        let (url, thumb_url, width, height) = match kind {
            MediaKind::Cover => {
                let u = format!("{cdn}/steam/apps/{appid}/library_600x900.jpg");
                (u.clone(), u, Some(600), Some(900))
            }
            MediaKind::HeroBanner => {
                let u = format!("{cdn}/steam/apps/{appid}/library_hero.jpg");
                (u.clone(), u, None, None)
            }
            MediaKind::Logo => {
                let u = format!("{cdn}/steam/apps/{appid}/logo.png");
                (u.clone(), u, None, None)
            }
            MediaKind::Icon => {
                let u = format!("{cdn}/steam/apps/{appid}/header.jpg");
                (u.clone(), u, None, None)
            }
        };
        RawArtworkCandidate {
            url,
            thumb_url,
            source: "steam".into(),
            title: title.to_string(),
            width,
            height,
        }
    }

    async fn search_gog_catalog(
        &self,
        query: &str,
        kind: MediaKind,
    ) -> Result<Vec<RawArtworkCandidate>, SableError> {
        let encoded = url_encode(query.trim());
        if encoded.is_empty() || kind == MediaKind::Logo {
            return Ok(Vec::new());
        }
        let url = format!(
            "{}/v1/catalog?query=like:{encoded}&limit=6",
            self.gog_catalog_api.trim_end_matches('/')
        );
        let doc: Value = self
            .send(self.client.get(url))
            .await?
            .json()
            .await
            .map_err(net)?;
        let Some(products) = doc["products"].as_array() else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for p in products {
            let title = p["title"].as_str().unwrap_or(query).to_string();
            let raw_url = match kind {
                MediaKind::Cover | MediaKind::Icon => p["coverVertical"]
                    .as_str()
                    .or_else(|| p["coverHorizontal"].as_str())
                    .or_else(|| p["image"].as_str()),
                MediaKind::HeroBanner => p["coverHorizontal"]
                    .as_str()
                    .or_else(|| p["screenshots"][0].as_str())
                    .or_else(|| p["coverVertical"].as_str()),
                MediaKind::Logo => None,
            };
            let Some(raw) = raw_url.filter(|s| !s.is_empty()) else {
                continue;
            };
            let clean = normalize_url(raw).replace("_{formatter}", "");
            out.push(RawArtworkCandidate {
                url: clean.clone(),
                thumb_url: clean,
                source: "gog".into(),
                title,
                width: None,
                height: None,
            });
        }
        Ok(out)
    }

    /// Searches Steam Store, SteamGridDB v2 (if configured), and GOG catalog for artwork candidates.
    pub async fn search_candidates(
        &self,
        query: &str,
        kind: MediaKind,
        steam_appid: Option<&str>,
    ) -> Result<Vec<RawArtworkCandidate>, SableError> {
        let mut candidates = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |c: RawArtworkCandidate| {
            if !c.url.is_empty() && seen.insert(c.url.clone()) {
                candidates.push(c);
            }
        };

        let valid_appid = valid_steam_appid(steam_appid);
        if let Some(appid) = valid_appid {
            push(self.steam_candidate(appid, query, kind));
        }

        match self.search_steam_store(query).await {
            Ok(items) => {
                for item in items.into_iter().take(5) {
                    push(self.steam_candidate(&item.appid.to_string(), &item.name, kind));
                }
            }
            Err(err) => tracing::debug!(%err, %query, "Steam store artwork search failed"),
        }

        if self.steamgriddb_key.is_some() {
            match self.sgdb_game_id(query, valid_appid).await {
                Ok(Some(id)) => {
                    let ep = match kind {
                        MediaKind::Cover => format!("/grids/game/{id}?dimensions=600x900"),
                        MediaKind::HeroBanner => format!("/heroes/game/{id}"),
                        MediaKind::Logo => format!("/logos/game/{id}"),
                        MediaKind::Icon => format!("/icons/game/{id}"),
                    };
                    match self.sgdb(&ep).await {
                        Ok(doc) => {
                            if let Some(items) = doc["data"].as_array() {
                                for item in items.iter().take(12) {
                                    let Some(url) = item["url"].as_str().filter(|s| !s.is_empty())
                                    else {
                                        continue;
                                    };
                                    let thumb_url = item["thumb"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or(url);
                                    let width =
                                        item["width"].as_u64().and_then(|v| u32::try_from(v).ok());
                                    let height =
                                        item["height"].as_u64().and_then(|v| u32::try_from(v).ok());
                                    let title = item["style"]
                                        .as_str()
                                        .map(|s| format!("{query} ({s})"))
                                        .unwrap_or_else(|| query.to_string());
                                    push(RawArtworkCandidate {
                                        url: url.to_string(),
                                        thumb_url: thumb_url.to_string(),
                                        source: "steamgriddb".into(),
                                        title,
                                        width,
                                        height,
                                    });
                                }
                            }
                        }
                        Err(err) => tracing::debug!(%err, %query, "SteamGridDB search failed"),
                    }
                }
                Ok(None) => {}
                Err(err) => tracing::debug!(%err, %query, "SteamGridDB game search failed"),
            }
        }

        match self.search_gog_catalog(query, kind).await {
            Ok(items) => {
                for item in items {
                    push(item);
                }
            }
            Err(err) => tracing::debug!(%err, %query, "GOG catalog artwork search failed"),
        }

        Ok(candidates)
    }
}
