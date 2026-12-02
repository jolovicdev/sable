//! Verified downloads of GE-Proton and umu-launcher releases from GitHub.

use std::io::Write;

use camino::{Utf8Path, Utf8PathBuf};
use futures_util::StreamExt;
use sable_core::SableError;
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};

use crate::runtime::{RuntimeInfo, RuntimeKind};

const USER_AGENT: &str = concat!("sable/", env!("CARGO_PKG_VERSION"));

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

/// Bytes received so far and the expected total.
pub type ProgressFn<'a> = &'a (dyn Fn(u64, Option<u64>) + Send + Sync);

pub fn http_client() -> Result<reqwest::Client, SableError> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(SableError::network)
}

pub fn api_http_client() -> Result<reqwest::Client, SableError> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(SableError::network)
}

async fn send(req: reqwest::RequestBuilder) -> Result<reqwest::Response, SableError> {
    req.send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(SableError::network)
}

async fn release(
    client: &reqwest::Client,
    api_base: &str,
    repo: &str,
    tag: Option<&str>,
) -> Result<Release, SableError> {
    let tail = tag.map_or_else(|| "latest".into(), |t| format!("tags/{t}"));
    let url = format!("{api_base}/repos/{repo}/releases/{tail}");
    let req = client
        .get(&url)
        .header("Accept", "application/vnd.github+json");
    send(req).await?.json().await.map_err(SableError::network)
}

fn find_asset<'a>(rel: &'a Release, suffix: &str, kind: &str) -> Result<&'a Asset, SableError> {
    rel.assets
        .iter()
        .find(|a| a.name.ends_with(suffix))
        .ok_or_else(|| SableError::not_found(kind, &rel.tag_name))
}

async fn download_and_unpack<D: Digest>(
    client: &reqwest::Client,
    asset: &Asset,
    expected: (&str, &str),
    paths: (&Utf8Path, &Utf8Path),
    gzip: bool,
    progress: ProgressFn<'_>,
) -> Result<(), SableError>
where
    sha2::digest::Output<D>: std::fmt::LowerHex,
{
    let (downloads, dest) = paths;
    let archive = downloads.join(&asset.name);
    let resp = send(client.get(&asset.browser_download_url)).await?;
    let total = resp.content_length();
    if let Some(p) = archive.parent() {
        std::fs::create_dir_all(p)?;
    }
    let partial = Utf8PathBuf::from(format!("{archive}.partial"));
    let mut file = std::io::BufWriter::new(std::fs::File::create(&partial)?);
    let (mut hasher, mut done, mut stream) = (D::new(), 0u64, resp.bytes_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(SableError::network)?;
        file.write_all(&chunk)?;
        hasher.update(&chunk);
        done += chunk.len() as u64;
        progress(done, total);
    }
    file.flush()?;
    drop(file);
    std::fs::rename(&partial, &archive)?;
    if format!("{:x}", hasher.finalize()) != expected.0 {
        std::fs::remove_file(&archive)?;
        return Err(SableError::Conflict {
            message: format!("{} failed {} verification", asset.name, expected.1),
        });
    }

    let staging = dest.with_file_name(format!(".staging-{}", dest.file_name().unwrap_or("dl")));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let (a, s) = (archive.clone(), staging.clone());
    tokio::task::spawn_blocking(move || -> Result<(), SableError> {
        let file = std::io::BufReader::new(std::fs::File::open(&a)?);
        if gzip {
            tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(&s)?;
        } else {
            tar::Archive::new(file).unpack(&s)?;
        }
        Ok(())
    })
    .await
    .map_err(SableError::internal)??;

    let mut entries: Vec<_> = staging
        .read_dir_utf8()?
        .flatten()
        .map(|e| e.path().to_path_buf())
        .collect();
    let src = if entries.len() == 1 && entries[0].is_dir() {
        entries.remove(0)
    } else {
        staging.clone()
    };
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    if dest.exists() {
        let _ = std::fs::remove_dir_all(dest);
    }
    std::fs::rename(&src, dest)?;
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::remove_file(&archive)?;
    Ok(())
}

/// Installs a GE-Proton release into `<runtimes>/ge-proton/<tag>` after verifying its `.sha512sum`.
pub async fn install_ge_proton(
    client: &reqwest::Client,
    api_base: &str,
    runtimes: &Utf8Path,
    downloads: &Utf8Path,
    tag: Option<&str>,
    progress: ProgressFn<'_>,
) -> Result<RuntimeInfo, SableError> {
    let rel = release(client, api_base, "GloriousEggroll/proton-ge-custom", tag).await?;
    let tarball = find_asset(&rel, ".tar.gz", "GE-Proton tarball")?;
    let checksum = find_asset(&rel, ".sha512sum", "GE-Proton checksum")?;
    let dest = runtimes.join("ge-proton").join(&rel.tag_name);
    if !dest.join("proton").is_file() {
        let resp = send(client.get(&checksum.browser_download_url)).await?;
        let text = resp.text().await.map_err(SableError::network)?;
        let exp = text
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        download_and_unpack::<Sha512>(
            client,
            tarball,
            (&exp, "SHA-512"),
            (downloads, &dest),
            true,
            progress,
        )
        .await?;
    }
    Ok(RuntimeInfo {
        id: format!("ge-proton:{}", rel.tag_name),
        kind: RuntimeKind::GeProton,
        name: rel.tag_name,
        path: dest,
        managed: true,
    })
}

/// Installs umu-launcher's zipapp into `<runtimes>/umu/<tag>`, verified against GitHub's asset digest.
pub async fn install_umu(
    client: &reqwest::Client,
    api_base: &str,
    runtimes: &Utf8Path,
    downloads: &Utf8Path,
    progress: ProgressFn<'_>,
) -> Result<Utf8PathBuf, SableError> {
    let rel = release(client, api_base, "Open-Wine-Components/umu-launcher", None).await?;
    let asset = find_asset(&rel, "zipapp.tar", "umu-launcher zipapp")?;
    let exp = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .ok_or_else(|| SableError::Conflict {
            message: format!("{} has no published SHA-256 digest", asset.name),
        })?
        .to_ascii_lowercase();
    let dest = runtimes.join("umu").join(&rel.tag_name);
    let find_bin = || {
        [dest.join("umu/umu-run"), dest.join("umu-run")]
            .into_iter()
            .find(|p| p.is_file())
    };
    if let Some(found) = find_bin() {
        return Ok(found);
    }
    download_and_unpack::<Sha256>(
        client,
        asset,
        (&exp, "SHA-256"),
        (downloads, &dest),
        false,
        progress,
    )
    .await?;
    find_bin().ok_or_else(|| SableError::not_found("umu-run in release", &rel.tag_name))
}
