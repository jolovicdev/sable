//! Writes games found by the importers into the library without modifying sources.

use sable_core::config::WineArch;
use sable_core::records::GameSource;
use sable_core::time::unix_now;
use sable_core::{ConfigPatch, Game, InstallState, LaunchTarget, RunnerKind, SableError, SourceId};
use sable_db::repo::{games, sources};
use sable_ipc::{Event, ImportSource, ImportSummary};
use sable_providers::{ImportReport, ImportedGame, heroic, lutris, steam};
use sable_wine::runtime::RuntimeInfo;

use crate::library::{self, NewGame};
use crate::state::Daemon;

pub async fn run(daemon: &Daemon, wanted: Vec<ImportSource>) -> Result<ImportSummary, SableError> {
    let home = daemon.paths.home.clone();
    let reports = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for source in wanted {
            match source {
                ImportSource::Lutris => {
                    for root in lutris::LutrisRoot::discover(&home) {
                        out.push(lutris::import(&root).unwrap_or_else(|e| ImportReport {
                            games: vec![],
                            warnings: vec![e],
                        }));
                    }
                }
                ImportSource::Heroic => {
                    out.extend(heroic::discover(&home).iter().map(|r| heroic::import(r)))
                }
                ImportSource::Steam => out.push(steam::scan(&home)),
            }
        }
        out
    })
    .await
    .map_err(SableError::internal)?;

    let runtimes = daemon.runners.runtimes(&daemon.paths);
    let mut summary = ImportSummary::default();
    for report in reports {
        summary.warnings.extend(report.warnings);
        for game in report.games {
            match store(daemon, game, &runtimes).await {
                Ok(Outcome::Added(title)) => summary.added.push(title),
                Ok(Outcome::Updated) => summary.updated += 1,
                Ok(Outcome::Unchanged) => summary.unchanged += 1,
                Err(err) => summary.warnings.push(err.to_string()),
            }
        }
    }
    daemon.emit(Event::LibraryChanged { game: None });
    Ok(summary)
}

/// Takes the install state the source reports for a game whose files the source
/// manages. Sable-managed installs and installs in progress are left alone.
fn refresh_install(
    game: &mut Game,
    installed: bool,
    install_dir: Option<camino::Utf8PathBuf>,
    installed_at: Option<i64>,
    now: i64,
) -> bool {
    let settled = matches!(
        game.install_state,
        InstallState::Installed | InstallState::Uninstalled
    );
    if game.install_dir_managed || !settled {
        return false;
    }
    let state = if installed {
        InstallState::Installed
    } else {
        InstallState::Uninstalled
    };
    let moved = install_dir.is_some() && game.install_dir != install_dir;
    if game.install_state == state && !moved {
        return false;
    }
    if game.install_state != state {
        game.installed_at = installed.then(|| installed_at.unwrap_or(now));
        game.install_state = state;
    }
    if install_dir.is_some() {
        game.install_dir = install_dir;
    }
    true
}

enum Outcome {
    Added(String),
    Updated,
    Unchanged,
}

async fn store(
    daemon: &Daemon,
    imported: ImportedGame,
    runtimes: &[RuntimeInfo],
) -> Result<Outcome, SableError> {
    let runner: RunnerKind =
        imported
            .runner
            .parse()
            .map_err(|e: sable_core::game::UnknownVariant| {
                SableError::invalid(format!("{}: {e}", imported.title))
            })?;
    let (provider, external) = imported.source.clone();
    let (p, e) = (provider.clone(), external.clone());
    let now = unix_now();
    if let Some(source) = daemon.db.read(move |c| sources::find(c, &p, &e)).await? {
        let (id, playtime, last) = (
            source.game_id,
            imported.playtime_seconds,
            imported.last_played_at,
        );
        let (installed, install_dir, installed_at) = (
            imported.installed,
            imported.install_dir,
            imported.installed_at,
        );
        let changed = daemon
            .db
            .write(move |tx| {
                let Some(mut game) = games::get(tx, id)? else {
                    return Ok(false);
                };
                let mut changed = playtime > game.playtime_seconds || last > game.last_played_at;
                game.playtime_seconds = game.playtime_seconds.max(playtime);
                game.last_played_at = game.last_played_at.max(last);
                changed |= refresh_install(&mut game, installed, install_dir, installed_at, now);
                if changed {
                    game.updated_at = now;
                    games::update(tx, &game)?;
                }
                Ok(changed)
            })
            .await?;
        return Ok(if changed {
            Outcome::Updated
        } else {
            Outcome::Unchanged
        });
    }

    let mut game = Game::new(&imported.title, runner, &imported.platform, now);
    if !imported.slug.is_empty() {
        game.slug = sable_core::text::slugify(&imported.slug);
    }
    game.install_state = if imported.installed {
        InstallState::Installed
    } else {
        InstallState::Uninstalled
    };
    game.install_dir = imported.install_dir;
    game.playtime_seconds = imported.playtime_seconds;
    game.last_played_at = imported.last_played_at;
    game.installed_at = imported.installed_at.or(imported.installed.then_some(now));
    game.release_year = imported.release_year;
    game.favorite = imported.favorite;
    game.hidden = imported.hidden;

    let targets: Vec<LaunchTarget> = imported
        .executable
        .map(|exe| {
            let mut t = LaunchTarget::new(game.id, "Primary", exe.as_str());
            t.args = imported.args;
            t.working_dir = imported.working_dir;
            t
        })
        .into_iter()
        .collect();
    game.default_target_id = targets.first().map(|t| t.id);

    let title = game.title.clone();
    let mut entry = NewGame::new(game);
    entry.targets = targets;
    entry.categories = imported.categories;
    entry.config = Some(ConfigPatch {
        prefix_path: imported.prefix,
        wine_arch: imported.win32.then_some(WineArch::Win32),
        runtime_id: imported.runtime.as_deref().and_then(|name| {
            runtimes
                .iter()
                .find(|r| r.name.eq_ignore_ascii_case(name) || r.id.eq_ignore_ascii_case(name))
                .map(|r| r.id.clone())
        }),
        env: imported.env,
        ..ConfigPatch::default()
    });
    entry.media = crate::media::import_files(
        daemon,
        entry.game.id,
        imported.media.iter().map(|(k, p)| (*k, p.as_path())),
        &format!("{provider}-import"),
        true,
    );
    entry.source = Some(GameSource {
        id: SourceId::new(),
        game_id: entry.game.id,
        provider,
        external_id: external,
        metadata: serde_json::json!({ "imported_at": now }),
    });
    library::register_game(daemon, entry, false).await?;
    Ok(Outcome::Added(title))
}
