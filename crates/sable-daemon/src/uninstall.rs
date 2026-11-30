//! Removing games and deleting managed directories via atomic trash renames.

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::{Game, InstallState, SableError, TxId};
use sable_db::repo::{config_layers, games, targets};
use sable_ipc::{RemovablePath, UninstallPlan};

use crate::state::{Daemon, conflict};

const TRASH_PREFIX: &str = ".sable-trash-";

async fn prefix_of(daemon: &Daemon, game: &Game) -> Result<Option<Utf8PathBuf>, SableError> {
    if !game.runner_kind.uses_wine() {
        return Ok(None);
    }
    let cfg = daemon.resolve_config(game, None).await?;
    Ok(Some(cfg.prefix_path.value.unwrap_or_else(|| {
        daemon.paths.prefixes().join(&game.slug)
    })))
}

fn canonical(path: &Utf8Path) -> Utf8PathBuf {
    path.canonicalize_utf8()
        .unwrap_or_else(|_| path.to_path_buf())
}

fn protected(daemon: &Daemon, path: &Utf8Path) -> Option<&'static str> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Some("it is a symbolic link");
    }
    let path = canonical(path);
    if path.components().count() < 4 {
        return Some("it is a top-level directory");
    }
    let p = &daemon.paths;
    [
        &p.home,
        &p.data,
        &p.config,
        &p.cache,
        &p.state,
        &p.prefixes(),
        &p.library(),
    ]
    .into_iter()
    .any(|k| canonical(k).starts_with(&path))
    .then_some("it contains your home or Sable's own directories")
}

fn size_of(path: &Utf8Path) -> u64 {
    let (mut total, mut stack) = (0, vec![path.to_path_buf()]);
    while let Some(dir) = stack.pop() {
        for entry in dir.read_dir_utf8().into_iter().flatten().flatten() {
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.into_path());
            } else {
                total += meta.len();
            }
        }
    }
    total
}

struct Found {
    plan: UninstallPlan,
    delete: Vec<Utf8PathBuf>,
}

async fn inspect(daemon: &Daemon, game: &Game) -> Result<Found, SableError> {
    let running = daemon.live_sessions().iter().any(|s| s.game.id == game.id);
    let mut others = Vec::new();
    for other in daemon
        .db
        .read(games::list)
        .await?
        .into_iter()
        .filter(|g| g.id != game.id)
    {
        let prefix = prefix_of(daemon, &other).await?.map(|p| canonical(&p));
        let install = other.install_dir.as_deref().map(canonical);
        others.push((other.title, install, prefix));
    }
    let shared_with = |path: &Utf8Path| {
        let path = canonical(path);
        let hit = |p: &Utf8Path| p.starts_with(&path) || path.starts_with(p);
        others.iter().find_map(|(t, i, p)| {
            (i.as_deref().is_some_and(hit) || p.as_deref().is_some_and(hit)).then(|| t.clone())
        })
    };

    let mut delete = Vec::new();
    let mut check_dir = |dir: Utf8PathBuf, owned: bool, unowned_msg: &str| {
        let reason = if !owned {
            Some(unowned_msg.to_string())
        } else if let Some(why) = protected(daemon, &dir) {
            Some(format!("it is kept because {why}"))
        } else {
            shared_with(&dir).map(|t| format!("{t} also uses it"))
        };
        if reason.is_none() {
            delete.push(dir.clone());
        }
        RemovablePath {
            bytes: size_of(&dir),
            path: dir,
            removable: reason.is_none(),
            reason,
        }
    };

    let files = game.install_dir.as_ref().filter(|d| d.is_dir()).map(|dir| {
        check_dir(
            dir.clone(),
            game.install_dir_managed,
            "Sable did not install this game, so its files are left alone",
        )
    });
    let prefix = match prefix_of(daemon, game).await? {
        Some(p)
            if p.is_dir()
                && !game
                    .install_dir
                    .as_deref()
                    .is_some_and(|d| canonical(&p).starts_with(canonical(d))) =>
        {
            let owned = canonical(&p) == canonical(&daemon.paths.prefixes().join(&game.slug));
            Some(check_dir(
                p,
                owned,
                "Sable did not create this prefix, so it is left alone",
            ))
        }
        _ => None,
    };
    let can_keep_in_library = daemon
        .game_sources(game.id)
        .await?
        .iter()
        .any(|s| s.provider != "local");
    Ok(Found {
        plan: UninstallPlan {
            title: game.title.clone(),
            running,
            files,
            prefix,
            can_keep_in_library,
        },
        delete,
    })
}

pub async fn plan(daemon: &Daemon, game: &Game) -> Result<UninstallPlan, SableError> {
    Ok(inspect(daemon, game).await?.plan)
}

fn to_trash(dir: &Utf8Path) -> Result<Utf8PathBuf, SableError> {
    let parent = dir
        .parent()
        .ok_or_else(|| SableError::invalid(format!("{dir} has no parent directory")))?;
    let name = format!(
        "{TRASH_PREFIX}{}-{}",
        TxId::new().to_string().to_lowercase(),
        dir.file_name().unwrap_or("dir")
    );
    let trash = parent.join(name);
    std::fs::rename(dir, &trash).map_err(|e| conflict(format!("cannot move {dir} aside: {e}")))?;
    Ok(trash)
}

fn restore(trashed: &[(Utf8PathBuf, Utf8PathBuf)]) {
    for (orig, trash) in trashed {
        if let Err(err) = std::fs::rename(trash, orig) {
            tracing::error!(%err, %trash, %orig, "cannot restore a directory moved aside");
        }
    }
}

pub async fn remove(
    daemon: &Daemon,
    game: &Game,
    delete_files: bool,
    keep_in_library: bool,
) -> Result<UninstallPlan, SableError> {
    let found = inspect(daemon, game).await?;
    if found.plan.running {
        return Err(SableError::AlreadyRunning {
            game: game.title.clone(),
        });
    }
    if keep_in_library && !found.plan.can_keep_in_library {
        return Err(SableError::invalid(format!(
            "{} is not from a store; it can only be removed",
            game.title
        )));
    }
    let has_files = found.plan.files.is_some() || found.plan.prefix.is_some();
    if delete_files && has_files && found.delete.is_empty() {
        let reason = [&found.plan.files, &found.plan.prefix]
            .into_iter()
            .flatten()
            .find_map(|p| p.reason.clone())
            .unwrap_or_else(|| "it is protected".into());
        return Err(conflict(format!(
            "nothing of {} can be deleted: {reason}",
            game.title
        )));
    }

    let mut trashed = Vec::new();
    if delete_files {
        for dir in &found.delete {
            match to_trash(dir) {
                Ok(trash) => trashed.push((dir.clone(), trash)),
                Err(err) => {
                    restore(&trashed);
                    return Err(err);
                }
            }
        }
    }

    let id = game.id;
    let game_sources = daemon.game_sources(id).await?;
    let deleted = delete_files && found.plan.files.as_ref().is_some_and(|f| f.removable);
    let write = daemon
        .db
        .write(move |tx| {
            if !keep_in_library {
                config_layers::delete_for_game(tx, id)?;
                games::delete(tx, id)?;
                return Ok(());
            }
            if deleted && let Some(mut row) = games::get(tx, id)? {
                for t in targets::list_for_game(tx, id)? {
                    targets::delete(tx, t.id)?;
                }
                row.install_state = InstallState::Uninstalled;
                row.install_dir = None;
                row.install_dir_managed = false;
                row.default_target_id = None;
                row.installed_at = None;
                row.updated_at = sable_core::time::unix_now();
                games::update(tx, &row)?;
            }
            Ok(())
        })
        .await;
    if let Err(err) = write {
        restore(&trashed);
        return Err(err.into());
    }
    if deleted {
        crate::stores::notify_uninstall(daemon, &game_sources).await;
    }
    if delete_files || !keep_in_library {
        crate::stores::forget_cloud_state(daemon, id);
    }
    if !keep_in_library {
        let _ = std::fs::remove_dir_all(daemon.paths.media().join(id.to_string()));
    }
    let trash: Vec<Utf8PathBuf> = trashed.into_iter().map(|(_, t)| t).collect();
    tokio::task::spawn_blocking(move || {
        for dir in trash {
            if let Err(err) = std::fs::remove_dir_all(&dir) {
                tracing::warn!(%err, %dir, "cannot delete uninstalled files");
            }
        }
    });
    daemon.emit(sable_ipc::Event::LibraryChanged { game: Some(id) });
    Ok(found.plan)
}

pub fn reconcile(daemon: &Daemon) {
    for root in [daemon.paths.library(), daemon.paths.prefixes()] {
        for entry in root.read_dir_utf8().into_iter().flatten().flatten() {
            if entry.file_name().starts_with(TRASH_PREFIX)
                && entry.file_type().is_ok_and(|t| t.is_dir())
                && let Err(err) = std::fs::remove_dir_all(entry.path())
            {
                tracing::warn!(%err, dir = %entry.path(), "cannot delete leftover trash");
            }
        }
    }
}
