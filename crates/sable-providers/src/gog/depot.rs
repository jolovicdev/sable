//! Parallel depot downloader with chunk verification, pause and resume.

use std::collections::HashSet;
use std::io::{BufRead, Read, Write};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use camino::{Utf8Path, Utf8PathBuf};
use futures_util::StreamExt;
use sable_core::SableError;

use super::{md5_file, md5_hex, network, send_bytes};

const JOURNAL: &str = ".sable-gog-journal";
const RETRIES: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    V2 {
        compressed_md5: String,
        md5: String,
        size: u64,
        compressed_size: u64,
    },
    V1 {
        offset: u64,
        size: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileJob {
    pub path: String,
    pub size: u64,
    pub md5: Option<String>,
    pub executable: bool,
    pub pieces: Vec<Piece>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadStats {
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub bytes_per_second: u64,
    pub eta_seconds: Option<u64>,
}

#[derive(Clone, Default)]
pub struct PauseHandle(Arc<AtomicBool>);

impl PauseHandle {
    pub fn pause(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn safe_path(root: &Utf8Path, rel: &str) -> Result<Utf8PathBuf, SableError> {
    let mut out = root.to_path_buf();
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                return Err(SableError::invalid(format!(
                    "manifest path {rel} leaves the install directory"
                )));
            }
            p => out.push(p),
        }
    }
    Ok(out)
}

fn read_journal(path: &Utf8Path) -> HashSet<(usize, usize)> {
    let Ok(file) = std::fs::File::open(path) else {
        return HashSet::new();
    };
    std::io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| {
            let (f, p) = l.split_once(':')?;
            Some((f.parse().ok()?, p.parse().ok()?))
        })
        .collect()
}

pub struct Downloader<'a> {
    pub client: &'a reqwest::Client,
    pub cdn_base: &'a str,
    pub concurrency: usize,
}

impl Downloader<'_> {
    async fn fetch(&self, piece: &Piece) -> Result<Vec<u8>, SableError> {
        match piece {
            Piece::V2 {
                compressed_md5,
                md5,
                size,
                ..
            } => {
                if compressed_md5.len() < 4 {
                    return Err(SableError::invalid("chunk without a compressed MD5"));
                }
                let url = format!(
                    "{}/{}/{}/{compressed_md5}",
                    self.cdn_base,
                    &compressed_md5[..2],
                    &compressed_md5[2..4]
                );
                let body = send_bytes(self.client.get(&url)).await?;
                if md5_hex(&body) != *compressed_md5 {
                    return Err(SableError::Conflict {
                        message: format!("chunk {compressed_md5} failed compressed MD5 check"),
                    });
                }
                let mut data = Vec::with_capacity(usize::try_from(*size).unwrap_or(0));
                flate2::read::ZlibDecoder::new(&body[..]).read_to_end(&mut data)?;
                if md5_hex(&data) != *md5 || data.len() as u64 != *size {
                    return Err(SableError::Conflict {
                        message: format!(
                            "chunk {compressed_md5} failed MD5 check after decompression"
                        ),
                    });
                }
                Ok(data)
            }
            Piece::V1 { offset, size } => {
                if *size == 0 {
                    return Ok(Vec::new());
                }
                let range = format!("bytes={offset}-{}", offset + size - 1);
                let body = send_bytes(
                    self.client
                        .get(self.cdn_base)
                        .header(reqwest::header::RANGE, range),
                )
                .await?;
                if body.len() as u64 != *size {
                    return Err(network(format!(
                        "range returned {} of {size} bytes",
                        body.len()
                    )));
                }
                Ok(body)
            }
        }
    }

    async fn fetch_verified(&self, piece: &Piece) -> Result<Vec<u8>, SableError> {
        let mut last = None;
        for attempt in 0..RETRIES {
            match self.fetch(piece).await {
                Ok(data) => return Ok(data),
                Err(err) => {
                    tracing::debug!(attempt, %err, "chunk download failed, retrying");
                    last = Some(err);
                    tokio::time::sleep(std::time::Duration::from_millis(50 << attempt)).await;
                }
            }
        }
        Err(last.unwrap_or_else(|| network("chunk download failed")))
    }

    /// Downloads `files` into `dest`. Re-running after a pause or failure resumes.
    pub async fn run(
        &self,
        files: &[FileJob],
        dest: &Utf8Path,
        pause: &PauseHandle,
        progress: &(dyn Fn(DownloadStats) + Send + Sync),
    ) -> Result<(), SableError> {
        std::fs::create_dir_all(dest)?;
        let journal_path = dest.join(JOURNAL);
        let done_set = read_journal(&journal_path);
        let journal = Arc::new(Mutex::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&journal_path)?,
        ));

        let total: u64 = files.iter().map(|f| f.size).sum();
        let (mut jobs, mut already) = (Vec::new(), 0u64);
        for (fi, file) in files.iter().enumerate() {
            let path = safe_path(dest, &file.path)?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let handle = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .open(&path)?;
            handle.set_len(file.size)?;
            let handle = Arc::new(handle);
            let mut offset = 0u64;
            for (pi, piece) in file.pieces.iter().enumerate() {
                let size = match piece {
                    Piece::V2 { size, .. } | Piece::V1 { size, .. } => *size,
                };
                if done_set.contains(&(fi, pi)) {
                    already += size;
                } else {
                    jobs.push((fi, pi, offset, piece.clone(), handle.clone()));
                }
                offset += size;
            }
        }

        let (done, started) = (Arc::new(AtomicU64::new(already)), Instant::now());
        let report = |done: u64| {
            let rate =
                ((done - already) as f64 / started.elapsed().as_secs_f64().max(0.001)) as u64;
            progress(DownloadStats {
                bytes_done: done,
                bytes_total: total,
                bytes_per_second: rate,
                eta_seconds: (rate > 0).then(|| (total - done) / rate),
            });
        };
        report(already);

        let results =
            futures_util::stream::iter(jobs.into_iter().map(|(fi, pi, offset, piece, handle)| {
                let (journal, done) = (journal.clone(), done.clone());
                async move {
                    if pause.0.load(Ordering::SeqCst) {
                        return Err(SableError::Cancelled);
                    }
                    let data = self.fetch_verified(&piece).await?;
                    handle.write_all_at(&data, offset)?;
                    if let Ok(mut j) = journal.lock() {
                        writeln!(j, "{fi}:{pi}")?;
                    }
                    let n = data.len() as u64;
                    Ok::<u64, SableError>(done.fetch_add(n, Ordering::Relaxed) + n)
                }
            }))
            .buffer_unordered(self.concurrency.max(1));
        futures_util::pin_mut!(results);
        let mut first_error = None;
        while let Some(res) = results.next().await {
            match res {
                Ok(now) => report(now),
                Err(err) => {
                    pause.pause();
                    first_error.get_or_insert(err);
                }
            }
        }
        if let Some(err) = first_error {
            if let Ok(mut j) = journal.lock() {
                let _ = j.flush();
            }
            return Err(err);
        }

        for file in files {
            let path = safe_path(dest, &file.path)?;
            if let Some(expected) = &file.md5
                && &md5_file(&path)? != expected
            {
                return Err(SableError::Conflict {
                    message: format!("{} failed its MD5 check", file.path),
                });
            }
            if file.executable {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            }
        }
        std::fs::remove_file(&journal_path)?;
        report(total);
        Ok(())
    }
}
