//! Content-addressed download cache with HTTP range resume.

use std::io::Write;

use camino::{Utf8Path, Utf8PathBuf};
use futures_util::StreamExt;
use sable_core::SableError;
use sha2::{Digest, Sha256};

fn network(err: impl std::fmt::Display) -> SableError {
    SableError::Network {
        message: err.to_string(),
    }
}

pub struct DownloadCache {
    root: Utf8PathBuf,
    client: reqwest::Client,
}

impl DownloadCache {
    pub fn new(root: &Utf8Path) -> Result<Self, SableError> {
        for dir in ["blobs", "partial", "urls"] {
            std::fs::create_dir_all(root.join(dir))?;
        }
        let client = reqwest::Client::builder()
            .user_agent(concat!("sable/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(network)?;
        Ok(Self {
            root: root.to_path_buf(),
            client,
        })
    }

    pub fn blob(&self, sha256: &str) -> Utf8PathBuf {
        self.root.join("blobs").join(sha256)
    }

    fn url_key(url: &str) -> String {
        format!("{:x}", Sha256::digest(url.as_bytes()))
    }

    pub fn lookup(&self, url: &str) -> Option<(Utf8PathBuf, String)> {
        let sha = std::fs::read_to_string(self.root.join("urls").join(Self::url_key(url))).ok()?;
        let sha = sha.trim().to_string();
        let path = self.blob(&sha);
        path.is_file().then_some((path, sha))
    }

    fn cached(
        &self,
        url: &str,
        expected_sha256: Option<&str>,
    ) -> Result<Option<(Utf8PathBuf, String)>, SableError> {
        if let Some((path, sha)) = self.lookup(url) {
            check(expected_sha256, &sha, url)?;
            return Ok(Some((path, sha)));
        }
        if let Some(expected) = expected_sha256 {
            let path = self.blob(expected);
            if path.is_file() {
                self.index(url, expected)?;
                return Ok(Some((path, expected.to_string())));
            }
        }
        Ok(None)
    }

    /// Holds an exclusive lock on `key`'s partial download for as long as the returned
    /// file is open, so two fetches of one URL never write the same partial file.
    async fn lock(&self, key: &str) -> Result<std::fs::File, SableError> {
        use std::os::fd::AsRawFd;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join("partial").join(format!("{key}.lock")))?;
        loop {
            // SAFETY: flock only takes a lock on a descriptor this function owns.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(file);
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::WouldBlock {
                return Err(err.into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    /// Downloads `url` (or reuses the cache) and returns `(blob_path, sha256)`.
    pub async fn fetch(
        &self,
        url: &str,
        expected_sha256: Option<&str>,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<(Utf8PathBuf, String), SableError> {
        if let Some(hit) = self.cached(url, expected_sha256)? {
            return Ok(hit);
        }
        let key = Self::url_key(url);
        let _lock = self.lock(&key).await?;
        // Another fetch of the same URL may have completed while this one waited.
        if let Some(hit) = self.cached(url, expected_sha256)? {
            return Ok(hit);
        }
        let partial = self.root.join("partial").join(&key);
        let validator = self.root.join("partial").join(format!("{key}.validator"));
        let sha = match self
            .download(url, &partial, &validator, true, progress)
            .await?
        {
            Some(sha) => sha,
            None => {
                remove_if_present(&partial)?;
                self.download(url, &partial, &validator, false, progress)
                    .await?
                    .ok_or_else(|| network(format!("{url} sent a partial response")))?
            }
        };
        remove_if_present(&validator)?;
        if let Err(err) = check(expected_sha256, &sha, url) {
            std::fs::remove_file(&partial)?;
            return Err(err);
        }
        let blob = self.blob(&sha);
        std::fs::rename(&partial, &blob)?;
        self.index(url, &sha)?;
        Ok((blob, sha))
    }

    /// Downloads into `partial` and returns its SHA-256. An existing partial file is
    /// resumed only when `resume` is set and a validator from the original response is
    /// on record, sent as If-Range so a changed file is served whole instead of being
    /// spliced onto the old bytes. Returns None when the server rejects the resume.
    async fn download(
        &self,
        url: &str,
        partial: &Utf8Path,
        validator_path: &Utf8Path,
        resume: bool,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<Option<String>, SableError> {
        let validator = resume
            .then(|| std::fs::read_to_string(validator_path).ok())
            .flatten();
        let mut hasher = Sha256::new();
        let mut have = match (&validator, std::fs::File::open(partial)) {
            (Some(_), Ok(mut file)) => std::io::copy(&mut file, &mut hasher)?,
            _ => 0,
        };

        let mut req = self.client.get(url);
        if let Some(validator) = validator.as_deref().filter(|_| have > 0) {
            req = req
                .header(reqwest::header::RANGE, format!("bytes={have}-"))
                .header(reqwest::header::IF_RANGE, validator);
        }
        let resp = req.send().await.map_err(network)?;
        let status = resp.status();
        if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && have > 0 {
            return Ok(None);
        }
        let resp = resp.error_for_status().map_err(network)?;
        let resumed = status == reqwest::StatusCode::PARTIAL_CONTENT;
        if resumed && range_start(&resp) != Some(have) {
            return Ok(None);
        }
        if !resumed {
            hasher = Sha256::new();
            have = 0;
            match response_validator(&resp) {
                Some(v) => std::fs::write(validator_path, v)?,
                None => remove_if_present(validator_path)?,
            }
        }
        let total = resp.content_length().map(|len| len + have);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(resumed)
            .truncate(!resumed)
            .open(partial)?;
        let mut done = have;
        progress(done, total);
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(network)?;
            file.write_all(&chunk)?;
            hasher.update(&chunk);
            done += chunk.len() as u64;
            progress(done, total);
        }
        file.flush()?;
        drop(file);
        if let Some(total) = total
            && done != total
        {
            return Err(network(format!(
                "download of {url} ended at {done} of {total} bytes"
            )));
        }
        Ok(Some(format!("{:x}", hasher.finalize())))
    }

    fn index(&self, url: &str, sha: &str) -> Result<(), SableError> {
        Ok(std::fs::write(
            self.root.join("urls").join(Self::url_key(url)),
            sha,
        )?)
    }

    pub fn hash_file(path: &Utf8Path) -> Result<String, SableError> {
        let mut hasher = Sha256::new();
        std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
        Ok(format!("{:x}", hasher.finalize()))
    }
}

fn remove_if_present(path: &Utf8Path) -> Result<(), SableError> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

/// A strong ETag, or else the Last-Modified date: what If-Range accepts.
fn response_validator(resp: &reqwest::Response) -> Option<String> {
    let header = |name| resp.headers().get(name).and_then(|v| v.to_str().ok());
    header(reqwest::header::ETAG)
        .filter(|tag| !tag.starts_with("W/"))
        .or_else(|| header(reqwest::header::LAST_MODIFIED))
        .map(str::to_string)
}

/// First byte of a `Content-Range: bytes <start>-<end>/<total>` response.
fn range_start(resp: &reqwest::Response) -> Option<u64> {
    resp.headers()
        .get(reqwest::header::CONTENT_RANGE)?
        .to_str()
        .ok()?
        .strip_prefix("bytes ")?
        .split_once('-')?
        .0
        .trim()
        .parse()
        .ok()
}

fn check(expected: Option<&str>, actual: &str, url: &str) -> Result<(), SableError> {
    match expected {
        Some(e) if !e.eq_ignore_ascii_case(actual) => Err(SableError::Conflict {
            message: format!("{url} has SHA-256 {actual}, expected {e}"),
        }),
        _ => Ok(()),
    }
}
