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

    /// Downloads `url` (or reuses the cache) and returns `(blob_path, sha256)`.
    pub async fn fetch(
        &self,
        url: &str,
        expected_sha256: Option<&str>,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<(Utf8PathBuf, String), SableError> {
        if let Some((path, sha)) = self.lookup(url) {
            check(expected_sha256, &sha, url)?;
            return Ok((path, sha));
        }
        if let Some(expected) = expected_sha256 {
            let path = self.blob(expected);
            if path.is_file() {
                self.index(url, expected)?;
                return Ok((path, expected.to_string()));
            }
        }

        let partial = self.root.join("partial").join(Self::url_key(url));
        let mut hasher = Sha256::new();
        let mut have = match std::fs::File::open(&partial) {
            Ok(mut file) => std::io::copy(&mut file, &mut hasher)?,
            Err(_) => 0,
        };

        let mut req = self.client.get(url);
        if have > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let resp = req.send().await.map_err(network)?;
        let status = resp.status();
        if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && have > 0 {
            std::fs::remove_file(&partial)?;
            return Box::pin(self.fetch(url, expected_sha256, progress)).await;
        }
        let resp = resp.error_for_status().map_err(network)?;
        let resumed = status == reqwest::StatusCode::PARTIAL_CONTENT;
        if !resumed && have > 0 {
            hasher = Sha256::new();
            have = 0;
        }
        let total = resp.content_length().map(|len| len + have);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(resumed)
            .truncate(!resumed)
            .open(&partial)?;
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

        let sha = format!("{:x}", hasher.finalize());
        if let Err(err) = check(expected_sha256, &sha, url) {
            std::fs::remove_file(&partial)?;
            return Err(err);
        }
        let blob = self.blob(&sha);
        std::fs::rename(&partial, &blob)?;
        self.index(url, &sha)?;
        Ok((blob, sha))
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

fn check(expected: Option<&str>, actual: &str, url: &str) -> Result<(), SableError> {
    match expected {
        Some(e) if !e.eq_ignore_ascii_case(actual) => Err(SableError::Conflict {
            message: format!("{url} has SHA-256 {actual}, expected {e}"),
        }),
        _ => Ok(()),
    }
}
