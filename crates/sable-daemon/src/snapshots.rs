//! Save snapshots: zstd-compressed tar archives of a game's save paths.

use std::fs::File;
use std::io::{BufReader, BufWriter, Write};

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::records::{SaveSnapshot, SnapshotTrigger};
use sable_core::time::unix_now;
use sable_core::{GameId, SableError, SessionId, SnapshotId};
use sable_db::repo::snapshots as snapshot_repo;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::state::{Daemon, conflict, ensure_parent};

const MANIFEST: &str = "sable-manifest.json";

#[derive(Serialize, Deserialize)]
struct Manifest {
    paths: Vec<Utf8PathBuf>,
}

pub fn append_tar_bytes<W: Write>(
    tar: &mut tar::Builder<W>,
    path: &str,
    data: &[u8],
) -> Result<(), SableError> {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(u64::try_from(unix_now()).unwrap_or(0));
    header.set_cksum();
    tar.append_data(&mut header, path, data)?;
    Ok(())
}

/// Expands `$GAMEDIR`, `$PREFIX` and `$HOME` in configured save paths.
pub fn expand_paths(
    templates: &[String],
    game_dir: Option<&Utf8Path>,
    prefix: Option<&Utf8Path>,
    home: &Utf8Path,
) -> Vec<Utf8PathBuf> {
    templates
        .iter()
        .filter_map(|t| {
            let mut out = t.replace("$HOME", home.as_str());
            if out.contains("$GAMEDIR") {
                out = out.replace("$GAMEDIR", game_dir?.as_str());
            }
            if out.contains("$PREFIX") {
                out = out.replace("$PREFIX", prefix?.as_str());
            }
            let path = Utf8PathBuf::from(out);
            path.is_absolute().then_some(path)
        })
        .collect()
}

struct HashingWriter<W> {
    inner: W,
    hasher: Sha256,
    written: u64,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

pub fn create(
    dir: &Utf8Path,
    game_id: GameId,
    session_id: Option<SessionId>,
    trigger: SnapshotTrigger,
    paths: &[Utf8PathBuf],
) -> Result<Option<SaveSnapshot>, SableError> {
    let existing: Vec<&Utf8PathBuf> = paths.iter().filter(|p| p.exists()).collect();
    if existing.is_empty() {
        return Ok(None);
    }
    std::fs::create_dir_all(dir)?;
    let id = SnapshotId::new();
    let (archive_path, tmp) = (
        dir.join(format!("{id}.tar.zst")),
        dir.join(format!("{id}.tar.zst.partial")),
    );
    let hashing = HashingWriter {
        inner: BufWriter::new(File::create(&tmp)?),
        hasher: Sha256::new(),
        written: 0,
    };
    let mut builder = tar::Builder::new(zstd::Encoder::new(hashing, 3)?);
    builder.follow_symlinks(false);

    let manifest = Manifest {
        paths: existing.iter().map(|p| (*p).clone()).collect(),
    };
    append_tar_bytes(
        &mut builder,
        MANIFEST,
        &serde_json::to_vec_pretty(&manifest).map_err(SableError::internal)?,
    )?;
    for (index, path) in existing.iter().enumerate() {
        let name = index.to_string();
        if path.is_dir() {
            builder.append_dir_all(&name, path)?;
        } else {
            builder.append_file(&name, &mut File::open(path)?)?;
        }
    }
    let mut hashing = builder.into_inner()?.finish()?;
    hashing.flush()?;
    std::fs::rename(&tmp, &archive_path)?;
    Ok(Some(SaveSnapshot {
        id,
        game_id,
        session_id,
        archive_path,
        byte_size: i64::try_from(hashing.written).unwrap_or(i64::MAX),
        sha256: format!("{:x}", hashing.hasher.finalize()),
        trigger,
        created_at: unix_now(),
    }))
}

pub fn restore_archive(snapshot: &SaveSnapshot) -> Result<Vec<Utf8PathBuf>, SableError> {
    let mut hasher = Sha256::new();
    std::io::copy(&mut File::open(&snapshot.archive_path)?, &mut hasher)?;
    if format!("{:x}", hasher.finalize()) != snapshot.sha256 {
        return Err(conflict(format!(
            "snapshot {} is corrupt (checksum mismatch)",
            snapshot.archive_path
        )));
    }
    let staging = Utf8PathBuf::from(format!("{}.restore", snapshot.archive_path));
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    tar::Archive::new(zstd::Decoder::new(BufReader::new(File::open(
        &snapshot.archive_path,
    )?))?)
    .unpack(&staging)?;
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(staging.join(MANIFEST))?)
        .map_err(|e| SableError::internal(format!("invalid snapshot manifest: {e}")))?;

    let mut restored = Vec::new();
    for (index, target) in manifest.paths.iter().enumerate() {
        let source = staging.join(index.to_string());
        if !source.exists() {
            continue;
        }
        if target.is_dir() {
            std::fs::remove_dir_all(target)?;
        } else if target.exists() {
            std::fs::remove_file(target)?;
        }
        ensure_parent(target)?;
        std::fs::rename(&source, target)?;
        restored.push(target.clone());
    }
    std::fs::remove_dir_all(&staging)?;
    Ok(restored)
}

pub async fn restore(daemon: &Daemon, id: SnapshotId) -> Result<(), SableError> {
    let snapshot = daemon
        .db
        .read(move |c| snapshot_repo::get(c, id))
        .await?
        .ok_or_else(|| SableError::not_found("snapshot", id))?;
    if daemon.live_for_game(snapshot.game_id).is_some() {
        return Err(SableError::AlreadyRunning {
            game: "the game".into(),
        });
    }
    tokio::task::spawn_blocking(move || restore_archive(&snapshot))
        .await
        .map_err(SableError::internal)??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_restores_directories_and_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let (saves, config) = (root.join("saves"), root.join("settings.ini"));
        std::fs::create_dir_all(saves.join("slot1")).unwrap();
        std::fs::write(saves.join("slot1/save.dat"), b"level 3").unwrap();
        std::fs::write(&config, b"vsync=1").unwrap();

        let snap = create(
            &root.join("snapshots"),
            GameId::new(),
            None,
            SnapshotTrigger::Manual,
            &[saves.clone(), config.clone(), root.join("missing")],
        )
        .unwrap()
        .unwrap();
        assert!(snap.byte_size > 0 && snap.sha256.len() == 64);

        std::fs::write(saves.join("slot1/save.dat"), b"corrupted").unwrap();
        std::fs::write(saves.join("extra.dat"), b"new").unwrap();
        std::fs::remove_file(&config).unwrap();

        assert_eq!(
            restore_archive(&snap).unwrap(),
            vec![saves.clone(), config.clone()]
        );
        assert_eq!(
            std::fs::read(saves.join("slot1/save.dat")).unwrap(),
            b"level 3"
        );
        assert!(!saves.join("extra.dat").exists());
        assert_eq!(std::fs::read(&config).unwrap(), b"vsync=1");
    }

    #[test]
    fn nothing_to_snapshot_returns_none() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        assert!(
            create(
                &root,
                GameId::new(),
                None,
                SnapshotTrigger::Manual,
                &[root.join("x")]
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn templates_expand_and_skip_unresolvable() {
        let paths = expand_paths(
            &[
                "$GAMEDIR/saves".into(),
                "$PREFIX/drive_c/x".into(),
                "$HOME/.local/g".into(),
                "rel".into(),
            ],
            Some(Utf8Path::new("/g")),
            None,
            Utf8Path::new("/home/u"),
        );
        assert_eq!(
            paths,
            vec![
                Utf8PathBuf::from("/g/saves"),
                Utf8PathBuf::from("/home/u/.local/g")
            ]
        );
    }

    #[test]
    fn corrupt_snapshot_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        std::fs::write(root.join("a"), b"x").unwrap();
        let mut snap = create(
            &root.join("s"),
            GameId::new(),
            None,
            SnapshotTrigger::Manual,
            &[root.join("a")],
        )
        .unwrap()
        .unwrap();
        snap.sha256 = "0".repeat(64);
        assert!(matches!(
            restore_archive(&snap),
            Err(SableError::Conflict { .. })
        ));
    }
}
