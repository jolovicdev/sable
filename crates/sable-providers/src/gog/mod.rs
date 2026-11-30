//! GOG: OAuth, library sync, Galaxy depot downloads and cloud saves.

pub mod api;
pub mod auth;
pub mod cloud;
pub mod depot;

use camino::Utf8Path;
use md5::{Digest, Md5};
use sable_core::SableError;
use serde::de::DeserializeOwned;

/// Base URLs of the GOG services, overridable for tests.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub auth: String,
    pub embed: String,
    pub api: String,
    pub content: String,
    pub cdn: String,
    pub cloud: String,
    pub remote_config: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            auth: "https://auth.gog.com".into(),
            embed: "https://embed.gog.com".into(),
            api: "https://api.gog.com".into(),
            content: "https://content-system.gog.com".into(),
            cdn: "https://gog-cdn-fastly.gog.com".into(),
            cloud: "https://cloudstorage.gog.com".into(),
            remote_config: "https://remote-config.gog.com".into(),
        }
    }
}

impl Endpoints {
    pub fn all(base: &str) -> Self {
        let s = || base.to_string();
        Self {
            auth: s(),
            embed: s(),
            api: s(),
            content: s(),
            cdn: s(),
            cloud: s(),
            remote_config: s(),
        }
    }
}

pub(crate) fn network(err: impl std::fmt::Display) -> SableError {
    SableError::Network {
        message: err.to_string(),
    }
}

pub(crate) async fn send_ok(req: reqwest::RequestBuilder) -> Result<reqwest::Response, SableError> {
    req.send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(network)
}

pub(crate) async fn send_json<T: DeserializeOwned>(
    req: reqwest::RequestBuilder,
) -> Result<T, SableError> {
    send_ok(req).await?.json().await.map_err(network)
}

pub(crate) async fn send_bytes(req: reqwest::RequestBuilder) -> Result<Vec<u8>, SableError> {
    send_ok(req)
        .await?
        .bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(network)
}

pub(crate) fn md5_hex(data: &[u8]) -> String {
    format!("{:x}", Md5::digest(data))
}

pub(crate) fn md5_file(path: &Utf8Path) -> Result<String, SableError> {
    let mut hasher = Md5::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// GOG serves manifests as zlib-compressed JSON (sometimes uncompressed).
pub(crate) fn inflate_json(bytes: &[u8]) -> Result<serde_json::Value, SableError> {
    use std::io::Read;
    let mut text = Vec::new();
    let data = match flate2::read::ZlibDecoder::new(bytes).read_to_end(&mut text) {
        Ok(_) => &text[..],
        Err(_) => bytes,
    };
    serde_json::from_slice(data)
        .map_err(|e| SableError::invalid(format!("invalid GOG manifest: {e}")))
}
