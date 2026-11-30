//! itch.io: owned games and downloads through the itch.io API with a user API key.

use camino::Utf8Path;
use sable_core::SableError;
use sable_installer::plan::{ArchiveFormat, FileSource, FileSpec, GameEntry, InstallerPlan, Step};
use sable_installer::template::{Part, Template, Var};
use serde_json::Value;

use crate::gog::{network, send_json};
use crate::secrets::{BoxFuture, SecretStore};
use crate::store::{StoreGame, StoreInstall, StoreProvider};
use crate::{json_arr, json_str};

const SERVICE: &str = "itch";
const ACCOUNT: &str = "api-key";

pub struct Itch<'a> {
    pub api: String,
    pub client: &'a reqwest::Client,
    pub secrets: &'a dyn SecretStore,
}

impl Itch<'_> {
    async fn key(&self) -> Result<String, SableError> {
        self.secrets
            .get(SERVICE, ACCOUNT)
            .await?
            .ok_or_else(|| SableError::Keyring {
                message: "no itch.io API key stored".into(),
            })
    }

    async fn get(&self, path: &str) -> Result<Value, SableError> {
        let key = self.key().await?;
        send_json(
            self.client
                .get(format!("{}{path}", self.api))
                .bearer_auth(key),
        )
        .await
    }

    /// Resolves the signed CDN URL without following redirects or embedding the API key.
    async fn download_url(&self, upload: u64, key_id: &str) -> Result<String, SableError> {
        let key = self.key().await?;
        let no_redir = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(network)?;
        let url = format!(
            "{}/uploads/{upload}/download?download_key_id={key_id}",
            self.api
        );
        let resp = no_redir
            .get(url)
            .bearer_auth(key)
            .send()
            .await
            .map_err(network)?;
        if let Some(loc) = resp.headers().get(reqwest::header::LOCATION) {
            return loc.to_str().map(str::to_string).map_err(network);
        }
        let body: Value = resp
            .error_for_status()
            .map_err(network)?
            .json()
            .await
            .map_err(network)?;
        json_str(&body, "url")
            .map(str::to_string)
            .ok_or_else(|| network("itch.io did not return a download URL"))
    }
}

impl StoreProvider for Itch<'_> {
    fn id(&self) -> &'static str {
        "itch"
    }
    fn auth_url(&self) -> Option<String> {
        Some("https://itch.io/user/settings/api-keys".into())
    }

    fn exchange_code<'a>(&'a self, code: &'a str) -> BoxFuture<'a, Result<(), SableError>> {
        Box::pin(async move { self.secrets.set(SERVICE, ACCOUNT, code.trim()).await })
    }

    fn sync_library(&self) -> BoxFuture<'_, Result<Vec<StoreGame>, SableError>> {
        Box::pin(async move {
            let mut out = Vec::new();
            for page in 1.. {
                let doc = self
                    .get(&format!("/profile/owned-keys?page={page}"))
                    .await?;
                let keys = json_arr(&doc["owned_keys"]);
                for k in keys {
                    let g = &k["game"];
                    if json_str(g, "classification").is_some_and(|c| c != "game") {
                        continue;
                    }
                    let traits = json_arr(&g["traits"]);
                    out.push(StoreGame {
                        provider: "itch",
                        external_id: format!("{}:{}", g["id"], k["id"]),
                        title: json_str(g, "title").unwrap_or_default().into(),
                        cover_url: json_str(g, "cover_url").map(str::to_string),
                        windows: traits.iter().any(|t| t == "p_windows"),
                        linux: traits.iter().any(|t| t == "p_linux"),
                    });
                }
                if (keys.len() as u64) < doc["per_page"].as_u64().unwrap_or(50) {
                    break;
                }
            }
            Ok(out)
        })
    }

    fn plan_install<'a>(
        &'a self,
        id: &'a str,
        _: &'a Utf8Path,
    ) -> BoxFuture<'a, Result<StoreInstall, SableError>> {
        Box::pin(async move {
            let (game_id, key_id) = id
                .split_once(':')
                .ok_or_else(|| SableError::invalid(format!("invalid itch.io id {id}")))?;
            let path = format!("/games/{game_id}/uploads?download_key_id={key_id}");
            let doc = self.get(&path).await?;
            let uploads = json_arr(&doc["uploads"]);
            let has = |u: &Value, t: &str| {
                json_arr(&u["traits"]).iter().any(|x| x == t) || u[t].as_bool() == Some(true)
            };
            let (upload, runner) = uploads
                .iter()
                .find(|u| has(u, "p_linux"))
                .map(|u| (u, "linux-native"))
                .or_else(|| {
                    uploads
                        .iter()
                        .find(|u| has(u, "p_windows"))
                        .map(|u| (u, "proton-umu"))
                })
                .ok_or_else(|| SableError::Unsupported {
                    message: "no Linux or Windows download".into(),
                })?;
            let filename = json_str(upload, "filename")
                .and_then(|f| Utf8Path::new(f).file_name())
                .unwrap_or("download")
                .to_string();
            let uid = upload["id"]
                .as_u64()
                .ok_or_else(|| SableError::invalid("upload without id"))?;
            let url = self.download_url(uid, key_id).await?;
            let src = Template(vec![Part::Var(Var::File("upload".into()))]);
            let mut steps = vec![Step::FetchUrl {
                file: "upload".into(),
            }];
            if ArchiveFormat::from_name(&filename).is_some() && !filename.ends_with(".sh") {
                steps.push(Step::ExtractArchive {
                    src,
                    dst: Template::game_dir(),
                    format: None,
                });
            } else {
                let dst = Template(vec![
                    Part::Var(Var::GameDir),
                    Part::Text(format!("/{filename}")),
                ]);
                steps.push(Step::CopyOrMerge {
                    src,
                    dst: dst.clone(),
                    merge: false,
                });
                steps.push(Step::ChmodExecutable { path: dst });
            }
            let title = json_str(&doc["game"], "title")
                .unwrap_or(game_id)
                .to_string();
            let version = upload["build_id"]
                .as_u64()
                .map(|b| b.to_string())
                .unwrap_or_default();
            let files = vec![FileSpec {
                id: "upload".into(),
                source: FileSource::Url {
                    url,
                    filename,
                    sha256: None,
                },
            }];
            Ok(StoreInstall::Plan(Box::new(InstallerPlan {
                slug: sable_core::text::slugify(&title),
                name: title,
                version,
                runner: runner.into(),
                files,
                steps,
                game: GameEntry::default(),
                env: Default::default(),
            })))
        })
    }
}
