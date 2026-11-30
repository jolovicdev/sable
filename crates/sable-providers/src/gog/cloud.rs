//! GOG Galaxy cloud saves: three-way sync with conflict protection.

use std::collections::{BTreeMap, BTreeSet};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use reqwest::Method;
use sable_core::SableError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Endpoints, md5_file, md5_hex, send_bytes, send_json, send_ok};
use crate::{json_arr, json_str};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveLocation {
    pub name: String,
    pub path: Utf8PathBuf,
}

/// Galaxy path variables mapped into a Wine prefix (or the native home for Linux builds).
pub fn resolve_location(
    template: &str,
    install_dir: &Utf8Path,
    prefix: Option<&Utf8Path>,
) -> Option<Utf8PathBuf> {
    let user = prefix.map(|p| p.join("drive_c/users/steamuser"));
    let mut out = template.replace("<?INSTALL?>", install_dir.as_str());
    for (var, sub) in [
        ("<?SAVED_GAMES?>", "Saved Games"),
        ("<?DOCUMENTS?>", "Documents"),
        ("<?APPLICATION_DATA_LOCAL?>", "AppData/Local"),
        ("<?APPLICATION_DATA_LOCAL_LOW?>", "AppData/LocalLow"),
        ("<?APPLICATION_DATA_ROAMING?>", "AppData/Roaming"),
    ] {
        if out.contains(var) {
            out = out.replace(var, user.as_ref()?.join(sub).as_str());
        }
    }
    (!out.contains("<?")).then(|| Utf8PathBuf::from(out.replace('\\', "/")))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteFile {
    pub name: String,
    pub md5: String,
    pub last_modified: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    pub files: BTreeMap<String, String>,
}

impl SyncState {
    /// Drops the history of files whose save location is not on disk. A missing
    /// location means the saves are not here (the game was reinstalled or its prefix
    /// recreated), not that they were deleted, so those files sync as new.
    pub fn forget_missing_locations(&mut self, locations: &[SaveLocation]) {
        self.files.retain(|name, _| {
            name.split_once('/')
                .and_then(|(loc, _)| locations.iter().find(|l| l.name == loc))
                .is_some_and(|l| l.path.is_dir())
        });
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncPlan {
    pub upload: Vec<String>,
    pub download: Vec<String>,
    pub delete_remote: Vec<String>,
    pub delete_local: Vec<String>,
    pub conflicts: Vec<String>,
}

impl SyncPlan {
    pub fn is_empty(&self) -> bool {
        [
            &self.upload,
            &self.download,
            &self.delete_remote,
            &self.delete_local,
            &self.conflicts,
        ]
        .into_iter()
        .all(Vec::is_empty)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    KeepLocal,
    KeepCloud,
}

/// Local save files keyed by their cloud name.
pub fn scan_local(locations: &[SaveLocation]) -> Result<BTreeMap<String, Utf8PathBuf>, SableError> {
    let mut out = BTreeMap::new();
    for loc in locations {
        let mut stack = vec![loc.path.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = dir.read_dir_utf8() else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path().to_path_buf();
                if path.is_dir() {
                    stack.push(path);
                } else if let Ok(rel) = path.strip_prefix(&loc.path) {
                    out.insert(format!("{}/{rel}", loc.name), path);
                }
            }
        }
    }
    Ok(out)
}

/// Three-way comparison of local files, cloud files and the last sync state.
pub fn plan(
    local: &BTreeMap<String, Utf8PathBuf>,
    remote: &[RemoteFile],
    state: &SyncState,
) -> Result<SyncPlan, SableError> {
    let remote: BTreeMap<&str, &str> = remote
        .iter()
        .map(|r| (r.name.as_str(), r.md5.as_str()))
        .collect();
    let names: BTreeSet<&str> = local
        .keys()
        .map(String::as_str)
        .chain(remote.keys().copied())
        .chain(state.files.keys().map(String::as_str))
        .collect();
    let mut out = SyncPlan::default();
    for name in names {
        let local_hash = local.get(name).map(|p| md5_file(p)).transpose()?;
        let remote_hash = remote.get(name).copied();
        let base = state.files.get(name).map(String::as_str);
        if local_hash.as_deref() == remote_hash {
            continue;
        }
        match (local_hash.as_deref() != base, remote_hash != base) {
            (true, false) if local_hash.is_some() => out.upload.push(name.into()),
            (true, false) => out.delete_remote.push(name.into()),
            (false, true) if remote_hash.is_some() => out.download.push(name.into()),
            (false, true) => out.delete_local.push(name.into()),
            _ => out.conflicts.push(name.into()),
        }
    }
    Ok(out)
}

pub struct CloudClient<'a> {
    pub endpoints: &'a Endpoints,
    pub client: &'a reqwest::Client,
    pub user_id: &'a str,
    pub client_id: &'a str,
    pub token: &'a str,
}

impl CloudClient<'_> {
    fn req(&self, method: Method, suffix: &str) -> reqwest::RequestBuilder {
        let url = format!(
            "{}/v1/{}/{}{suffix}",
            self.endpoints.cloud, self.user_id, self.client_id
        );
        self.client.request(method, url).bearer_auth(self.token)
    }

    pub async fn locations(&self, platform: &str) -> Result<Vec<(String, String)>, SableError> {
        let url = format!(
            "{}/components/galaxy_client/clients/{}?component_version=2.0.45",
            self.endpoints.remote_config, self.client_id
        );
        let doc: Value = send_json(self.client.get(url)).await?;
        let storage = &doc["content"][platform]["cloudStorage"];
        if storage["enabled"].as_bool() == Some(false) {
            return Ok(Vec::new());
        }
        let mut out: Vec<(String, String)> = json_arr(&storage["locations"])
            .iter()
            .filter_map(|l| Some((json_str(l, "name")?.into(), json_str(l, "location")?.into())))
            .collect();
        if out.is_empty() && storage.is_object() {
            out.push(("__default".into(), "<?INSTALL?>/saves".into()));
        }
        Ok(out)
    }

    pub async fn list(&self) -> Result<Vec<RemoteFile>, SableError> {
        let doc: Value = send_json(
            self.req(Method::GET, "")
                .header("Accept", "application/json"),
        )
        .await?;
        Ok(json_arr(&doc)
            .iter()
            .filter_map(|f| {
                Some(RemoteFile {
                    name: json_str(f, "name")?.into(),
                    md5: json_str(f, "hash")?.into(),
                    last_modified: json_str(f, "last_modified").map(str::to_string),
                })
            })
            .collect())
    }

    pub async fn upload(&self, name: &str, path: &Utf8Path) -> Result<(), SableError> {
        let data = std::fs::read(path)?;
        let req = self
            .req(Method::PUT, &format!("/{name}"))
            .header("Etag", md5_hex(&data))
            .body(data);
        send_ok(req).await.map(drop)
    }

    pub async fn download(&self, name: &str, path: &Utf8Path) -> Result<(), SableError> {
        let data = send_bytes(self.req(Method::GET, &format!("/{name}"))).await?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = Utf8PathBuf::from(format!("{path}.sable-download"));
        std::fs::write(&tmp, &data)?;
        Ok(std::fs::rename(&tmp, path)?)
    }

    pub async fn delete(&self, name: &str) -> Result<(), SableError> {
        send_ok(self.req(Method::DELETE, &format!("/{name}")))
            .await
            .map(drop)
    }
}

fn local_path(locations: &[SaveLocation], name: &str) -> Option<Utf8PathBuf> {
    let (loc, rel) = name.split_once('/')?;
    let location = locations.iter().find(|l| l.name == loc)?;
    let rel = Utf8Path::new(rel);
    let contained = rel.components().next().is_some()
        && rel
            .components()
            .all(|c| matches!(c, Utf8Component::Normal(_)));
    contained.then(|| location.path.join(rel))
}

/// Applies a plan. Unresolved conflicts are returned untouched.
pub async fn apply(
    cloud: &CloudClient<'_>,
    locations: &[SaveLocation],
    plan: &SyncPlan,
    resolutions: &BTreeMap<String, Resolution>,
    state: &mut SyncState,
    before_overwrite: &mut (dyn FnMut() -> Result<(), SableError> + Send),
) -> Result<Vec<String>, SableError> {
    let (mut uploads, mut downloads, mut unresolved) =
        (plan.upload.clone(), plan.download.clone(), Vec::new());
    for name in &plan.conflicts {
        match resolutions.get(name) {
            Some(Resolution::KeepLocal) => uploads.push(name.clone()),
            Some(Resolution::KeepCloud) => downloads.push(name.clone()),
            None => unresolved.push(name.clone()),
        }
    }
    if !downloads.is_empty() || !plan.delete_local.is_empty() {
        before_overwrite()?;
    }
    let resolve = |n: &str| {
        local_path(locations, n)
            .ok_or_else(|| SableError::invalid(format!("unknown save location for {n}")))
    };
    for name in &uploads {
        let path = resolve(name)?;
        cloud.upload(name, &path).await?;
        state.files.insert(name.clone(), md5_file(&path)?);
    }
    for name in &downloads {
        let path = resolve(name)?;
        cloud.download(name, &path).await?;
        state.files.insert(name.clone(), md5_file(&path)?);
    }
    for name in &plan.delete_remote {
        cloud.delete(name).await?;
        state.files.remove(name);
    }
    for name in &plan.delete_local {
        if let Some(path) = local_path(locations, name)
            && path.exists()
        {
            std::fs::remove_file(path)?;
        }
        state.files.remove(name);
    }
    Ok(unresolved)
}
