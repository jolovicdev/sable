//! GOG library and content-system API.

use sable_core::SableError;
use serde::Deserialize;
use serde_json::Value;

use super::depot::{FileJob, Piece};
use super::{Endpoints, inflate_json, send_bytes, send_json};
use crate::{json_arr, json_str};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedGame {
    pub id: String,
    pub title: String,
    pub slug: String,
    pub cover_url: Option<String>,
    pub windows: bool,
    pub linux: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Build {
    pub build_id: String,
    pub generation: u8,
    pub link: String,
    #[serde(default)]
    pub legacy_build_id: Option<String>,
    #[serde(default)]
    pub version_name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct BuildManifest {
    pub generation: u8,
    pub install_directory: String,
    pub files: Vec<FileJob>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub cdn_base: String,
}

pub struct GogApi<'a> {
    pub endpoints: &'a Endpoints,
    pub client: &'a reqwest::Client,
    pub token: String,
}

fn as_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn wants_lang(langs: &Value, language: &str) -> bool {
    langs.as_array().is_none_or(|list| {
        list.iter().filter_map(Value::as_str).any(|x| {
            x == "*"
                || x.eq_ignore_ascii_case(language)
                || x.split('-').next() == language.split('-').next()
        })
    })
}

impl GogApi<'_> {
    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, SableError> {
        send_json(self.client.get(url).bearer_auth(&self.token)).await
    }

    async fn get_manifest(&self, url: &str) -> Result<Value, SableError> {
        inflate_json(&send_bytes(self.client.get(url).bearer_auth(&self.token)).await?)
    }

    pub async fn library(&self) -> Result<Vec<OwnedGame>, SableError> {
        let mut games = Vec::new();
        for page in 1u64.. {
            let url = format!(
                "{}/account/getFilteredProducts?mediaType=1&page={page}",
                self.endpoints.embed
            );
            let doc: Value = self.get_json(&url).await?;
            for p in json_arr(&doc["products"]) {
                if p["isGame"].as_bool() == Some(false) {
                    continue;
                }
                let Some(id) = as_str(&p["id"]) else { continue };
                let cover_url = json_str(p, "image").map(|i| {
                    let pfx = if i.starts_with("//") { "https:" } else { "" };
                    format!("{pfx}{i}_glx_vertical_cover.webp")
                });
                games.push(OwnedGame {
                    id,
                    title: json_str(p, "title").unwrap_or_default().into(),
                    slug: json_str(p, "slug").unwrap_or_default().into(),
                    cover_url,
                    windows: p["worksOn"]["Windows"].as_bool().unwrap_or(false),
                    linux: p["worksOn"]["Linux"].as_bool().unwrap_or(false),
                });
            }
            if page >= doc["totalPages"].as_u64().unwrap_or(1) {
                break;
            }
        }
        Ok(games)
    }

    pub async fn builds(&self, product: &str, os: &str) -> Result<Vec<Build>, SableError> {
        #[derive(Deserialize)]
        struct Builds {
            items: Vec<Build>,
        }
        let url = format!(
            "{}/products/{product}/os/{os}/builds?generation=2",
            self.endpoints.content
        );
        Ok(self.get_json::<Builds>(&url).await?.items)
    }

    async fn secure_link(
        &self,
        product: &str,
        generation: u8,
        path: &str,
    ) -> Result<String, SableError> {
        let url = format!(
            "{}/products/{product}/secure_link?_version=2&generation={generation}&path={path}",
            self.endpoints.content
        );
        let doc: Value = self.get_json(&url).await?;
        let entry = json_arr(&doc["urls"])
            .first()
            .ok_or_else(|| SableError::invalid("secure link has no URLs"))?;
        let mut out = json_str(entry, "url_format")
            .unwrap_or_default()
            .to_string();
        for (k, v) in entry["parameters"].as_object().into_iter().flatten() {
            out = out.replace(&format!("{{{k}}}"), &as_str(v).unwrap_or_default());
        }
        Ok(out.trim_end_matches('/').into())
    }

    /// Fetches and flattens a build's depots for the given language.
    pub async fn manifest(
        &self,
        product: &str,
        build: &Build,
        language: &str,
    ) -> Result<BuildManifest, SableError> {
        let root = self.get_manifest(&build.link).await?;
        let cdn = &self.endpoints.cdn;
        let mut files = Vec::new();
        if build.generation == 2 {
            for depot in json_arr(&root["depots"]) {
                let Some(h) = json_str(depot, "manifest").filter(|h| h.len() >= 4) else {
                    continue;
                };
                if !wants_lang(&depot["languages"], language) {
                    continue;
                }
                let doc = self
                    .get_manifest(&format!(
                        "{cdn}/content-system/v2/meta/{}/{}/{h}",
                        &h[..2],
                        &h[2..4]
                    ))
                    .await?;
                for item in json_arr(&doc["depot"]["items"]) {
                    if json_str(item, "type") != Some("DepotFile") {
                        continue;
                    }
                    let mut size = 0;
                    let pieces = json_arr(&item["chunks"])
                        .iter()
                        .map(|c| {
                            let sz = c["size"].as_u64().unwrap_or(0);
                            size += sz;
                            Piece::V2 {
                                compressed_md5: json_str(c, "compressedMd5")
                                    .unwrap_or_default()
                                    .into(),
                                md5: json_str(c, "md5").unwrap_or_default().into(),
                                size: sz,
                                compressed_size: c["compressedSize"].as_u64().unwrap_or(0),
                            }
                        })
                        .collect();
                    files.push(FileJob {
                        path: json_str(item, "path")
                            .unwrap_or_default()
                            .replace('\\', "/"),
                        size,
                        md5: None,
                        executable: json_arr(&item["flags"]).iter().any(|x| x == "executable"),
                        pieces,
                    });
                }
            }
            return Ok(BuildManifest {
                generation: 2,
                install_directory: json_str(&root, "installDirectory")
                    .unwrap_or(product)
                    .into(),
                files,
                client_id: json_str(&root, "clientId").map(str::to_string),
                client_secret: json_str(&root, "clientSecret").map(str::to_string),
                cdn_base: self.secure_link(product, 2, "/").await?,
            });
        }

        let prod = &root["product"];
        let legacy = build.legacy_build_id.as_deref().unwrap_or(&build.build_id);
        let os = build
            .link
            .split("/os/")
            .nth(1)
            .and_then(|s| s.split('/').next())
            .unwrap_or("windows");
        for depot in json_arr(&prod["depots"]) {
            let Some(name) = json_str(depot, "manifest") else {
                continue;
            };
            if !wants_lang(&depot["languages"], language) {
                continue;
            }
            let doc = self
                .get_manifest(&format!(
                    "{cdn}/content-system/v1/manifests/{product}/{os}/{legacy}/{name}"
                ))
                .await?;
            for f in json_arr(&doc["depot"]["files"]) {
                if f["directory"].as_bool() == Some(true) {
                    continue;
                }
                let size = f["size"].as_u64().unwrap_or(0);
                files.push(FileJob {
                    path: json_str(f, "path")
                        .unwrap_or_default()
                        .trim_start_matches('/')
                        .replace('\\', "/"),
                    size,
                    md5: json_str(f, "hash").map(str::to_string),
                    executable: false,
                    pieces: vec![Piece::V1 {
                        offset: f["offset"].as_u64().unwrap_or(0),
                        size,
                    }],
                });
            }
        }
        let base = self
            .secure_link(product, 1, &format!("/{os}/{legacy}/"))
            .await?;
        Ok(BuildManifest {
            generation: 1,
            install_directory: json_str(prod, "installDirectory").unwrap_or(product).into(),
            files,
            client_id: None,
            client_secret: None,
            cdn_base: format!("{base}/main.bin"),
        })
    }
}
