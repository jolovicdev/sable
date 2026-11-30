//! Archive extraction. Tar variants and zip run in-process; 7-Zip, RAR and Inno Setup
//! invoke `7z` and `innoextract`.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::SableError;

use crate::plan::ArchiveFormat;

fn invalid(path: &Utf8Path, err: impl std::fmt::Display) -> SableError {
    SableError::invalid(format!("cannot extract {path}: {err}"))
}

/// Permission bits kept from archives: read, write and execute, never setuid, setgid
/// or sticky.
const MODE_MASK: u32 = 0o777;

fn unpack_tar(reader: impl Read, src: &Utf8Path, dst: &Utf8Path) -> Result<(), SableError> {
    let mut archive = tar::Archive::new(reader);
    // Without preserved permissions the tar crate keeps only the 0o777 bits.
    archive.set_preserve_permissions(false);
    archive.set_overwrite(true);
    archive.unpack(dst).map_err(|e| invalid(src, e))
}

/// Creates the directories `rel` names below `dst`. A symbolic link on the way, which
/// an archive extracted earlier into `dst` may have left, must lead to a directory
/// inside `dst`; otherwise writes would land wherever it points.
fn create_dirs_inside(dst: &Utf8Path, rel: &Utf8Path, src: &Utf8Path) -> Result<(), SableError> {
    let root = dst.canonicalize_utf8()?;
    let mut path = dst.to_path_buf();
    for part in rel.components() {
        path.push(part);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let inside = path
                    .canonicalize_utf8()
                    .is_ok_and(|p| p.starts_with(&root) && p.is_dir());
                if !inside {
                    return Err(invalid(src, format!("{rel} leads through the link {path}")));
                }
            }
            Ok(_) => {}
            Err(_) => std::fs::create_dir(&path)?,
        }
    }
    Ok(())
}

fn unpack_zip(
    reader: impl Read + Seek,
    src: &Utf8Path,
    dst: &Utf8Path,
    strip: Option<&str>,
) -> Result<(), SableError> {
    let mut zip = zip::ZipArchive::new(reader).map_err(|e| invalid(src, e))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| invalid(src, e))?;
        let Some(name) = entry.enclosed_name() else {
            return Err(invalid(src, format!("unsafe entry {}", entry.name())));
        };
        let Ok(name) = Utf8PathBuf::from_path_buf(name) else {
            continue;
        };
        let rel = match strip {
            Some(prefix) => match name.strip_prefix(prefix) {
                Ok(rel) if !rel.as_str().is_empty() => rel.to_path_buf(),
                _ => continue,
            },
            None => name,
        };
        let out = dst.join(&rel);
        if entry.is_dir() {
            create_dirs_inside(dst, &rel, src)?;
            continue;
        }
        create_dirs_inside(dst, rel.parent().unwrap_or(Utf8Path::new("")), src)?;
        if std::fs::symlink_metadata(&out).is_ok_and(|m| m.file_type().is_symlink()) {
            std::fs::remove_file(&out)?;
        }
        std::io::copy(&mut entry, &mut File::create(&out)?)?;
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode & MODE_MASK))?;
        }
    }
    Ok(())
}

/// Offset of the zip payload inside a GOG `.sh` installer (shell stub + MojoSetup + zip).
fn gog_zip_offset(path: &Utf8Path) -> Result<u64, SableError> {
    let mut head = vec![0u8; 64 * 1024];
    let n = File::open(path)?.read(&mut head)?;
    let text = String::from_utf8_lossy(&head[..n]);
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(key))
            .and_then(|v| v.trim_matches('"').parse::<u64>().ok())
    };
    if let (Some(script), Some(mojo)) = (field("SCRIPT_SIZE="), field("filesizes=")) {
        return Ok(script + mojo);
    }
    let data = std::fs::read(path)?;
    data.windows(4)
        .position(|w| w == b"PK\x03\x04")
        .map(|p| p as u64)
        .ok_or_else(|| invalid(path, "no zip payload found in installer"))
}

async fn run_tool(program: &str, args: &[&str], cwd: &Utf8Path) -> Result<(), SableError> {
    let output = tokio::process::Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| SableError::RuntimeMissing {
            runtime: format!("{program} ({e})"),
        })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let last = stderr.lines().last().unwrap_or_default();
    Err(SableError::invalid(format!(
        "{program} failed ({}): {last}",
        output.status
    )))
}

/// Extracts `src` into `dst`, detecting the format from the file name when not given.
pub async fn extract(
    src: &Utf8Path,
    dst: &Utf8Path,
    format: Option<ArchiveFormat>,
) -> Result<(), SableError> {
    let format = format
        .or_else(|| ArchiveFormat::from_name(src.as_str()))
        .ok_or_else(|| invalid(src, "unknown archive format"))?;
    std::fs::create_dir_all(dst)?;
    if matches!(format, ArchiveFormat::SevenZip | ArchiveFormat::Rar) {
        let tool = ["7z", "7zz"]
            .into_iter()
            .find_map(sable_wine::which)
            .ok_or_else(|| SableError::RuntimeMissing {
                runtime: "7z".into(),
            })?;
        return run_tool(
            tool.as_str(),
            &["x", "-y", &format!("-o{dst}"), src.as_str()],
            dst,
        )
        .await;
    }
    let (src, dst) = (src.to_path_buf(), dst.to_path_buf());
    tokio::task::spawn_blocking(move || {
        let file = BufReader::new(File::open(&src)?);
        match format {
            ArchiveFormat::Tar => unpack_tar(file, &src, &dst),
            ArchiveFormat::TarGz => unpack_tar(flate2::read::GzDecoder::new(file), &src, &dst),
            ArchiveFormat::TarXz => unpack_tar(liblzma::read::XzDecoder::new(file), &src, &dst),
            ArchiveFormat::TarBz2 => unpack_tar(bzip2::read::BzDecoder::new(file), &src, &dst),
            ArchiveFormat::TarZst => unpack_tar(zstd::Decoder::new(file)?, &src, &dst),
            ArchiveFormat::Zip => unpack_zip(file, &src, &dst, None),
            ArchiveFormat::GogShell => {
                let mut raw = File::open(&src)?;
                raw.seek(SeekFrom::Start(gog_zip_offset(&src)?))?;
                let mut payload = Vec::new();
                raw.read_to_end(&mut payload)?;
                unpack_zip(
                    std::io::Cursor::new(payload),
                    &src,
                    &dst,
                    Some("data/noarch"),
                )
            }
            ArchiveFormat::SevenZip | ArchiveFormat::Rar => Ok(()),
        }
    })
    .await
    .map_err(SableError::internal)?
}

/// Extracts an Inno Setup installer with `innoextract`.
pub async fn extract_inno(src: &Utf8Path, dst: &Utf8Path, gog: bool) -> Result<(), SableError> {
    std::fs::create_dir_all(dst)?;
    let mut args = vec!["--silent", "--extract", "--output-dir", dst.as_str()];
    if gog {
        args.extend(["--gog", "--exclude-temp"]);
    }
    args.push(src.as_str());
    run_tool("innoextract", &args, dst).await?;
    // innoextract places game files under `app/` for regular Inno installers.
    let app = dst.join("app");
    if !gog && app.is_dir() {
        for entry in app.read_dir_utf8()? {
            let entry = entry?;
            std::fs::rename(entry.path(), dst.join(entry.file_name()))?;
        }
        std::fs::remove_dir(&app)?;
    }
    Ok(())
}
