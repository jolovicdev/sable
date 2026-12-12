//! GOG Galaxy cloud saves: three-way sync with conflict protection.
//!
//! Galaxy stores save files gzip-compressed and reports the MD5 of the compressed
//! object as the file hash, so local and cloud hashes are not comparable. The sync
//! state records both sides' hashes from the last sync instead, and files present on
//! both sides with no shared history are compared by content.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use reqwest::Method;
use sable_core::SableError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Endpoints, md5_file, md5_hex, network, send_json, send_ok};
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

/// Both sides of a file as of its last successful sync.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Synced {
    /// MD5 of the local file contents.
    pub local: String,
    /// Hash the cloud reports for the stored object.
    pub remote: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    pub files: BTreeMap<String, Synced>,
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
    /// Gone from both sides; only the sync state still lists them.
    pub forget: Vec<String>,
    /// Cloud hashes of the files to download or resolve.
    pub remote: BTreeMap<String, String>,
}

impl SyncPlan {
    pub fn is_empty(&self) -> bool {
        [
            &self.upload,
            &self.download,
            &self.delete_remote,
            &self.delete_local,
            &self.conflicts,
            &self.forget,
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
///
/// A save location that does not exist yields no files. Any other directory that
/// cannot be read is an error: treating it as empty would plan its cloud copies for
/// deletion.
pub fn scan_local(locations: &[SaveLocation]) -> Result<BTreeMap<String, Utf8PathBuf>, SableError> {
    let mut out = BTreeMap::new();
    for loc in locations {
        let mut stack = vec![loc.path.clone()];
        while let Some(dir) = stack.pop() {
            let entries = match dir.read_dir_utf8() {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && dir == loc.path => continue,
                Err(e) => {
                    return Err(SableError::invalid(format!(
                        "cannot read save directory {dir}: {e}"
                    )));
                }
            };
            for entry in entries {
                let path = entry
                    .map_err(|e| {
                        SableError::invalid(format!("cannot read save directory {dir}: {e}"))
                    })?
                    .path()
                    .to_path_buf();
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
/// Files on both sides without a shared sync record are conflicts until [`apply`]
/// compares their contents.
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
        let base = state.files.get(name);
        let local_changed = local_hash.as_deref() != base.map(|b| b.local.as_str());
        let remote_changed = remote_hash != base.map(|b| b.remote.as_str());
        let list = match (local_changed, remote_changed) {
            (false, false) => continue,
            (true, false) if local_hash.is_some() => &mut out.upload,
            (true, false) => &mut out.delete_remote,
            (false, true) if remote_hash.is_some() => &mut out.download,
            (false, true) => &mut out.delete_local,
            (true, true) if local_hash.is_none() && remote_hash.is_none() => &mut out.forget,
            (true, true) => &mut out.conflicts,
        };
        list.push(name.into());
        if let Some(hash) = remote_hash {
            out.remote.insert(name.into(), hash.into());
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

    /// Every file in the cloud. A listing that is not an array of named, hashed files
    /// is an error: dropping entries would make their local copies look deleted.
    pub async fn list(&self) -> Result<Vec<RemoteFile>, SableError> {
        let doc: Value = send_json(
            self.req(Method::GET, "")
                .header("Accept", "application/json"),
        )
        .await?;
        let files = doc
            .as_array()
            .ok_or_else(|| SableError::invalid("cloud file listing is not an array"))?;
        files
            .iter()
            .map(|f| {
                let (Some(name), Some(md5)) = (json_str(f, "name"), json_str(f, "hash")) else {
                    return Err(SableError::invalid(format!(
                        "cloud file listing has an entry without a name or hash: {f}"
                    )));
                };
                Ok(RemoteFile {
                    name: name.into(),
                    md5: md5.into(),
                    last_modified: json_str(f, "last_modified").map(str::to_string),
                })
            })
            .collect()
    }

    /// Stores `data` the way Galaxy does (gzip level 6, zero mtime) and returns the
    /// hash the cloud will report for it.
    pub async fn upload(&self, name: &str, data: &[u8]) -> Result<String, SableError> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
        gz.write_all(data)?;
        let body = gz.finish()?;
        let hash = md5_hex(&body);
        let req = self
            .req(Method::PUT, &format!("/{name}"))
            .header("Etag", &hash)
            .header("Content-Encoding", "gzip")
            .body(body);
        send_ok(req).await?;
        Ok(hash)
    }

    /// The decompressed contents of a cloud file.
    pub async fn fetch(&self, name: &str) -> Result<Vec<u8>, SableError> {
        let resp = send_ok(
            self.req(Method::GET, &format!("/{name}"))
                .header("Accept-Encoding", "gzip"),
        )
        .await?;
        let gzip = resp
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"gzip"));
        let body = resp.bytes().await.map_err(network)?;
        if !gzip {
            return Ok(body.to_vec());
        }
        let mut data = Vec::new();
        flate2::read::MultiGzDecoder::new(&body[..])
            .read_to_end(&mut data)
            .map_err(|e| SableError::invalid(format!("cloud copy of {name} is corrupt: {e}")))?;
        Ok(data)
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

fn write_atomic(path: &Utf8Path, data: &[u8]) -> Result<(), SableError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = Utf8PathBuf::from(format!("{path}.sable-download"));
    std::fs::write(&tmp, data)?;
    Ok(std::fs::rename(&tmp, path)?)
}

/// Applies a plan. Conflicts whose two copies turn out identical are recorded as
/// synced; the remaining unresolved conflicts are returned untouched.
pub async fn apply(
    cloud: &CloudClient<'_>,
    locations: &[SaveLocation],
    plan: &SyncPlan,
    resolutions: &BTreeMap<String, Resolution>,
    state: &mut SyncState,
    before_overwrite: &mut (dyn FnMut() -> Result<(), SableError> + Send),
) -> Result<Vec<String>, SableError> {
    let resolve = |n: &str| {
        local_path(locations, n)
            .ok_or_else(|| SableError::invalid(format!("unknown save location for {n}")))
    };
    let remote_hash = |n: &str| {
        plan.remote
            .get(n)
            .cloned()
            .ok_or_else(|| SableError::invalid(format!("{n} is not in the cloud")))
    };
    let (mut uploads, mut downloads, mut unresolved) =
        (plan.upload.clone(), plan.download.clone(), Vec::new());
    for name in &plan.conflicts {
        match resolutions.get(name) {
            Some(Resolution::KeepLocal) => uploads.push(name.clone()),
            Some(Resolution::KeepCloud) => downloads.push(name.clone()),
            None => {
                let local = resolve(name)?;
                if local.is_file()
                    && plan.remote.contains_key(name)
                    && std::fs::read(&local)? == cloud.fetch(name).await?
                {
                    state.files.insert(
                        name.clone(),
                        Synced {
                            local: md5_file(&local)?,
                            remote: remote_hash(name)?,
                        },
                    );
                } else {
                    unresolved.push(name.clone());
                }
            }
        }
    }
    if !downloads.is_empty() || !plan.delete_local.is_empty() {
        before_overwrite()?;
    }
    for name in &uploads {
        let data = std::fs::read(resolve(name)?)?;
        let remote = cloud.upload(name, &data).await?;
        state.files.insert(
            name.clone(),
            Synced {
                local: md5_hex(&data),
                remote,
            },
        );
    }
    for name in &downloads {
        let path = resolve(name)?;
        let data = cloud.fetch(name).await?;
        write_atomic(&path, &data)?;
        state.files.insert(
            name.clone(),
            Synced {
                local: md5_hex(&data),
                remote: remote_hash(name)?,
            },
        );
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
    for name in &plan.forget {
        state.files.remove(name);
    }
    Ok(unresolved)
}
