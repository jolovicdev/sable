//! Artwork sources: SteamGridDB and store CDNs.

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::SableError;
use sable_core::records::MediaKind;
use serde_json::Value;

fn net(e: impl std::fmt::Display) -> SableError {
    SableError::Network {
        message: e.to_string(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct ArtworkQuery {
    pub title: String,
    pub steam_appid: Option<String>,
    pub store_cover: Option<String>,
}

pub struct Fetcher<'a> {
    pub client: &'a reqwest::Client,
    pub steamgriddb_api: String,
    pub steamgriddb_key: Option<String>,
    pub steam_cdn: String,
}

impl Fetcher<'_> {
    async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response, SableError> {
        req.send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(net)
    }

    async fn download(&self, url: &str, dest: &Utf8Path) -> Result<Utf8PathBuf, SableError> {
        let bytes = self
            .send(self.client.get(url))
            .await?
            .bytes()
            .await
            .map_err(net)?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(dest, &bytes)?;
        Ok(dest.to_path_buf())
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
                .get(format!("{}{path}", self.steamgriddb_api))
                .bearer_auth(key),
        )
        .await?
        .json()
        .await
        .map_err(net)
    }

    async fn sgdb_game_id(&self, q: &ArtworkQuery) -> Result<Option<u64>, SableError> {
        if let Some(appid) = &q.steam_appid
            && let Some(id) =
                self.sgdb(&format!("/games/steam/{appid}")).await?["data"]["id"].as_u64()
        {
            return Ok(Some(id));
        }
        let term: String = q
            .title
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect();
        let query = term.split_whitespace().collect::<Vec<_>>().join("%20");
        let doc = self.sgdb(&format!("/search/autocomplete/{query}")).await?;
        Ok(doc["data"][0]["id"].as_u64())
    }

    /// Downloads whatever artwork is available into `dir` as raw files, keyed by kind.
    pub async fn fetch(&self, q: &ArtworkQuery, dir: &Utf8Path) -> Vec<(MediaKind, Utf8PathBuf)> {
        let mut out = Vec::new();
        if let Some(appid) = &q.steam_appid {
            for (kind, file) in [
                (MediaKind::Cover, "library_600x900_2x.jpg"),
                (MediaKind::HeroBanner, "library_hero.jpg"),
                (MediaKind::Logo, "logo.png"),
            ] {
                let url = format!("{}/steam/apps/{appid}/{file}", self.steam_cdn);
                if let Ok(p) = self
                    .download(&url, &dir.join(format!("raw-{}-{file}", kind.as_str())))
                    .await
                {
                    out.push((kind, p));
                }
            }
        }
        if !out.iter().any(|(k, _)| *k == MediaKind::Cover)
            && let Some(url) = &q.store_cover
            && let Ok(p) = self.download(url, &dir.join("raw-cover")).await
        {
            out.push((MediaKind::Cover, p));
        }
        if self.steamgriddb_key.is_some() {
            match self.sgdb_game_id(q).await {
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
                        if out.iter().any(|(k, _)| *k == kind) {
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
}
