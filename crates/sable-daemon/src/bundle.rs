//! Portable game bundles: a `.sable` archive (zstd tar) holding a game's
//! definition, configuration layer, artwork and, optionally, its files.

use std::fs::File;
use std::io::{BufReader, BufWriter};

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::records::MediaKind;
use sable_core::time::unix_now;
use sable_core::{ConfigPatch, Game, InstallState, LaunchTarget, RunnerKind, SableError};
use sable_db::repo::config_layers::{self, ConfigScope};
use sable_db::repo::{media, targets};
use serde::{Deserialize, Serialize};

use crate::library::{self, NewGame};
use crate::snapshots::append_tar_bytes;
use crate::state::{Daemon, ensure_parent, unsupported};

const FORMAT_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct BundleTarget {
    name: String,
    executable: String,
    #[serde(default)]
    args: Vec<String>,
    working_dir: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct BundleGame {
    format: u32,
    title: String,
    slug: String,
    runner: String,
    platform: String,
    release_year: Option<i32>,
    playtime_seconds: i64,
    last_played_at: Option<i64>,
    favorite: bool,
    #[serde(default)]
    notes: String,
    includes_files: bool,
    #[serde(default)]
    targets: Vec<BundleTarget>,
}

fn invalid(e: impl std::fmt::Display) -> SableError {
    SableError::invalid(e.to_string())
}

/// `path` relative to `base` when it lies inside it, so a target follows the bundled
/// files to wherever they are imported; otherwise `path` unchanged.
fn portable_path(path: &Utf8Path, base: Option<&Utf8Path>) -> String {
    match base.and_then(|b| path.strip_prefix(b).ok()) {
        Some(rel) if rel.as_str().is_empty() => ".".into(),
        Some(rel) => rel.to_string(),
        None => path.to_string(),
    }
}

pub async fn export(
    daemon: &Daemon,
    game_ref: &str,
    dest: &Utf8Path,
    include_files: bool,
) -> Result<Utf8PathBuf, SableError> {
    let game = daemon.find_game(game_ref).await?;
    let id = game.id;
    let (game_targets, assets, patch) = daemon
        .db
        .read(move |c| {
            Ok((
                targets::list_for_game(c, id)?,
                media::list_for_game(c, id)?,
                config_layers::get(c, &ConfigScope::Game(id))?,
            ))
        })
        .await?;
    if include_files && game.install_dir.as_ref().is_none_or(|d| !d.is_dir()) {
        return Err(SableError::invalid(format!(
            "{} has no install directory to include",
            game.title
        )));
    }
    let files_root = game.install_dir.as_deref().filter(|_| include_files);
    let meta = BundleGame {
        format: FORMAT_VERSION,
        title: game.title,
        slug: game.slug.clone(),
        runner: game.runner_kind.as_string(),
        platform: game.platform,
        release_year: game.release_year,
        playtime_seconds: game.playtime_seconds,
        last_played_at: game.last_played_at,
        favorite: game.favorite,
        notes: game.notes,
        includes_files: include_files,
        targets: game_targets
            .into_iter()
            .map(|t| BundleTarget {
                name: t.name,
                executable: portable_path(&t.executable, files_root),
                args: t.args,
                working_dir: t.working_dir.map(|w| portable_path(&w, files_root)),
            })
            .collect(),
    };
    let path = if dest.is_dir() {
        dest.join(format!("{}.sable", game.slug))
    } else {
        dest.to_path_buf()
    };
    let (out, install_dir) = (path.clone(), game.install_dir);
    tokio::task::spawn_blocking(move || -> Result<(), SableError> {
        let partial = Utf8PathBuf::from(format!("{out}.partial"));
        let mut tar = tar::Builder::new(zstd::Encoder::new(
            BufWriter::new(File::create(&partial)?),
            6,
        )?);
        tar.follow_symlinks(false);
        append_tar_bytes(
            &mut tar,
            "sable-game.toml",
            toml::to_string_pretty(&meta).map_err(invalid)?.as_bytes(),
        )?;
        append_tar_bytes(
            &mut tar,
            "config.json",
            &serde_json::to_vec_pretty(&patch.unwrap_or_default()).map_err(invalid)?,
        )?;
        for asset in assets.iter().filter(|a| a.local_path.is_file()) {
            let ext = asset.local_path.extension().unwrap_or("img");
            tar.append_path_with_name(
                &asset.local_path,
                format!("media/{}.{ext}", asset.kind.as_str()),
            )?;
        }
        if include_files && let Some(dir) = &install_dir {
            tar.append_dir_all("files", dir)?;
        }
        tar.into_inner()?.finish()?;
        std::fs::rename(&partial, &out)?;
        Ok(())
    })
    .await
    .map_err(SableError::internal)??;
    Ok(path)
}

pub async fn import(
    daemon: &Daemon,
    archive: &Utf8Path,
    install_dir: Option<Utf8PathBuf>,
) -> Result<Game, SableError> {
    let staging = daemon
        .paths
        .cache
        .join(format!("bundle-{}", sable_core::TxId::new()));
    let (src, dst) = (archive.to_path_buf(), staging.clone());
    tokio::task::spawn_blocking(move || -> Result<(), SableError> {
        tar::Archive::new(zstd::Decoder::new(BufReader::new(File::open(&src)?))?).unpack(&dst)?;
        Ok(())
    })
    .await
    .map_err(SableError::internal)??;
    let result = import_unpacked(daemon, &staging, install_dir).await;
    let _ = std::fs::remove_dir_all(&staging);
    result
}

async fn import_unpacked(
    daemon: &Daemon,
    staging: &Utf8Path,
    install_dir: Option<Utf8PathBuf>,
) -> Result<Game, SableError> {
    let meta: BundleGame =
        toml::from_str(&std::fs::read_to_string(staging.join("sable-game.toml"))?)
            .map_err(invalid)?;
    if meta.format > FORMAT_VERSION {
        return Err(unsupported(format!(
            "bundle format {} is newer than this Sable",
            meta.format
        )));
    }
    let patch: ConfigPatch =
        serde_json::from_slice(&std::fs::read(staging.join("config.json"))?).map_err(invalid)?;
    let runner: RunnerKind = meta.runner.parse().map_err(invalid)?;
    let now = unix_now();
    let mut game = Game::new(&meta.title, runner, &meta.platform, now);
    // Archives come from outside; the slug is joined into library and prefix paths.
    game.slug = sable_core::text::slugify(&meta.slug);
    game.release_year = meta.release_year;
    game.playtime_seconds = meta.playtime_seconds;
    game.last_played_at = meta.last_played_at;
    game.favorite = meta.favorite;
    game.notes = meta.notes;
    if meta.includes_files {
        let dest = install_dir.unwrap_or_else(|| daemon.paths.library().join(&game.slug));
        if dest.exists() {
            return Err(SableError::AlreadyExists {
                kind: "install directory".into(),
                id: dest.to_string(),
            });
        }
        ensure_parent(&dest)?;
        let files = staging.join("files");
        sable_installer::staging::rename_noreplace(&files, &dest)
            .or_else(|_| sable_installer::staging::clone_tree(&files, &dest))?;
        game.install_dir = Some(dest);
        game.install_dir_managed = true;
        game.install_state = InstallState::Installed;
        game.installed_at = Some(now);
    } else if let Some(dir) = install_dir {
        game.install_dir = Some(dir);
        game.install_state = InstallState::Installed;
    }
    let targets: Vec<LaunchTarget> = meta
        .targets
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            let mut lt = LaunchTarget::new(game.id, &t.name, t.executable);
            lt.args = t.args;
            lt.working_dir = t.working_dir.map(Utf8PathBuf::from);
            lt.sort_order = i64::try_from(i).unwrap_or(0);
            lt
        })
        .collect();
    game.default_target_id = targets.first().map(|t| t.id);

    let media_entries: Vec<(MediaKind, Utf8PathBuf)> = staging
        .join("media")
        .read_dir_utf8()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            Some((
                e.file_name().split('.').next()?.parse().ok()?,
                e.into_path(),
            ))
        })
        .collect();
    let mut entry = NewGame::new(game);
    entry.targets = targets;
    entry.config = Some(patch);
    entry.media = crate::media::import_files(
        daemon,
        entry.game.id,
        media_entries.iter().map(|(k, p)| (*k, p.as_path())),
        "bundle",
        false,
    );
    let stored = library::register_game(daemon, entry, false).await?;
    daemon.emit(sable_ipc::Event::LibraryChanged {
        game: Some(stored.id),
    });
    Ok(stored)
}
