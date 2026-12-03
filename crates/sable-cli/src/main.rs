//! Command-line client entrypoint for the Sable game manager.

mod cli;
mod commands;
mod format;
mod watch;

use std::process::ExitCode;

use camino::Utf8PathBuf;
use clap::Parser;
use sable_ipc::client::Client;
use sable_ipc::{
    AddLocalGame, CheckStatus, ImportSource, InstallRequest, InstallSource, Request, Response,
    RuntimeInstall, Subscription,
};

use crate::cli::{Cli, Command, RuntimeAction, absolute, parse_kv};
use crate::commands::{cmd_achievements, cmd_config, cmd_media, cmd_metadata, cmd_store, cmd_wine};
use crate::format::{format_duration, human_bytes, json, print_line};
use crate::watch::{TaskMode, follow, maybe_wait, watch_task};

pub type CliResult<T = ExitCode> = Result<T, Box<dyn std::error::Error>>;

#[macro_export]
macro_rules! rpc {
    ($client:expr, $req:expr => $variant:path) => {
        match $client.call($req).await? {
            $variant(v) => v,
            other => return Err(format!("unexpected response: {other:?}").into()),
        }
    };
}

fn cli_lockout_spec(allow_x11: bool) -> sable_core::config::SandboxSpec {
    let mut sb = sable_core::config::SandboxSpec::lockout();
    sb.block_x11 = !allow_x11 && std::env::var_os("WAYLAND_DISPLAY").is_some();
    sb
}

async fn run(cli: Cli) -> CliResult {
    let client = Client::connect_or_spawn().await?;
    match cli.command {
        Command::AddLocal {
            executable,
            title,
            runner,
            platform,
            working_dir,
            lockout,
            args,
        } => {
            let spec = AddLocalGame {
                title,
                executable: absolute(executable),
                runner,
                platform,
                args,
                working_dir,
                install_dir: None,
                sandbox: lockout.then(|| cli_lockout_spec(false)),
            };
            let detail = client.add_local_game(spec).await?;
            println!("Added {} as {}", detail.game.title, detail.game.slug);
        }
        Command::List(opt) => {
            let games = client.list_games().await?;
            if opt.json {
                return json(&games);
            }
            for g in games {
                let st = g.running.map_or_else(String::new, |s| format!("  [{s}]"));
                let d = format_duration(g.playtime_seconds);
                println!(
                    "{:<32} {:<40} {d:>12}  {}{st}",
                    g.slug, g.title, g.runner_kind
                );
            }
        }
        Command::Show {
            game,
            json: as_json,
        } => {
            let detail = client.get_game(game).await?;
            if as_json {
                return json(&detail);
            }
            let g = &detail.game;
            print!(
                "{} ({})\n  runner     {}\n  platform   {}\n  state      {}\n",
                g.title, g.slug, g.runner_kind, g.platform, g.install_state
            );
            if let Some(dir) = &g.install_dir {
                println!("  directory  {dir}");
            }
            println!("  played     {}", format_duration(g.playtime_seconds));
            for t in &detail.targets {
                println!(
                    "  target     {}: {} {}",
                    t.name,
                    t.executable,
                    t.args.join(" ")
                );
            }
            for s in detail.sessions.iter().take(5) {
                let d = format_duration(s.duration_seconds);
                println!("  session    {} {} {d}", s.id, s.state);
            }
        }
        Command::Remove {
            game,
            delete_files,
            keep_in_library,
            dry_run,
        } => {
            let req = if dry_run {
                Request::InspectUninstall { game }
            } else {
                Request::RemoveGame {
                    game,
                    delete_files,
                    keep_in_library,
                }
            };
            let plan = rpc!(client, req => Response::UninstallPlan);
            let del = delete_files || dry_run;
            for (lbl, item) in [("Files", &plan.files), ("Prefix", &plan.prefix)] {
                let Some(item) = item else { continue };
                let verdict = match (&item.reason, del) {
                    (Some(r), _) => format!("kept: {r}"),
                    (None, true) if dry_run => "would be deleted".into(),
                    (None, true) => "deleted".into(),
                    (None, false) => "kept".into(),
                };
                println!(
                    "{lbl:<7} {} ({}) {verdict}",
                    item.path,
                    human_bytes(item.bytes)
                );
            }
            if dry_run && plan.running {
                println!("{} is running; stop it first", plan.title);
            } else if !dry_run && keep_in_library {
                println!("{} stays in the library as not installed", plan.title);
            } else if !dry_run {
                println!("Removed {} from the library", plan.title);
            }
        }
        Command::Launch { game, target, wait } => {
            let info = client.launch(game, target).await?;
            println!("Launched {} (session {})", info.game_title, info.id);
            return maybe_wait(&client, &info, wait).await;
        }
        Command::Stop { game } => {
            client.ack(Request::Stop { game: game.clone() }).await?;
            println!("Stopping {game}");
        }
        Command::Wine(action) => return cmd_wine(&client, action).await,
        Command::Status(opt) => {
            let s = client.status().await?;
            if opt.json {
                return json(&s);
            }
            let up = format_duration(i64::try_from(s.uptime_seconds).unwrap_or(0));
            println!(
                "sabled {} (pid {}, up {up}), {} games, {} supervision",
                s.version, s.pid, s.game_count, s.supervisor_backend
            );
            if s.sessions.is_empty() {
                println!("Nothing running");
            }
            for sess in s.sessions {
                let el = format_duration(sable_core::time::unix_now() - sess.started_at);
                let what = match &sess.kind {
                    sable_core::records::SessionKind::Game => sess.game_title.clone(),
                    sable_core::records::SessionKind::Tool(n) => {
                        format!("{} ({n})", sess.game_title)
                    }
                };
                println!(
                    "  {what:<32} {:<13} {el:<10} {}",
                    sess.state.as_str(),
                    sess.id
                );
            }
        }
        Command::Logs {
            game,
            follow: f,
            tail,
        } => {
            client
                .logs(game.clone(), None, tail)
                .await?
                .iter()
                .for_each(print_line);
            if f {
                let (status, detail) = (client.status().await?, client.get_game(game).await?);
                if let Some(live) = status.sessions.iter().find(|s| s.game_id == detail.game.id) {
                    follow(&client, live).await?;
                }
            }
        }
        Command::Doctor(opt) => {
            let report = client.doctor().await?;
            if opt.json {
                return json(&report);
            }
            let mut failed = false;
            for c in &report.checks {
                let mark = match c.status {
                    CheckStatus::Pass => "ok  ",
                    CheckStatus::Warn => "warn",
                    CheckStatus::Fail => {
                        failed = true;
                        "FAIL"
                    }
                    CheckStatus::Info => "info",
                };
                println!("{mark}  {:<32} {}", c.title, c.detail);
                if let Some(hint) = &c.hint
                    && c.status != CheckStatus::Pass
                {
                    println!("      {hint}");
                }
            }
            if failed {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Runtime(RuntimeAction::List) => {
            for r in client.runtimes().await? {
                let m = if r.managed { "  (managed)" } else { "" };
                println!("{:<40} {:<13} {}{m}", r.id, r.kind, r.path);
            }
        }
        Command::Runtime(RuntimeAction::Install { kind, tag }) => {
            let what = match kind.as_str() {
                "ge-proton" => RuntimeInstall::GeProton { tag },
                "umu" => RuntimeInstall::Umu,
                other => {
                    return Err(
                        format!("unknown runtime {other:?}; expected ge-proton or umu").into(),
                    );
                }
            };
            let events = client.subscribe(Subscription::default()).await?;
            let task = client.install_runtime(what).await?;
            return watch_task(&client, events, task, TaskMode::Runtime).await;
        }
        Command::Import { source } => {
            let sources = match source.as_str() {
                "all" => vec![
                    ImportSource::Lutris,
                    ImportSource::Heroic,
                    ImportSource::Steam,
                ],
                "lutris" => vec![ImportSource::Lutris],
                "heroic" => vec![ImportSource::Heroic],
                "steam" => vec![ImportSource::Steam],
                other => return Err(format!("unknown import source {other:?}").into()),
            };
            let s = client.import(sources).await?;
            s.added.iter().for_each(|t| println!("Added {t}"));
            println!(
                "{} added, {} updated, {} already up to date",
                s.added.len(),
                s.updated,
                s.unchanged
            );
            s.warnings.iter().for_each(|w| eprintln!("warning: {w}"));
        }
        Command::Install {
            installer,
            title,
            runner,
            version,
            dir,
            inputs,
            files,
            lockout,
        } => {
            let (inputs, files) = (parse_kv(&inputs)?, parse_kv(&files)?);
            let path = absolute(Utf8PathBuf::from(&installer));
            let is_setup = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("msi"));
            let source = match installer.strip_prefix("lutris:") {
                Some(slug) => InstallSource::Lutris(slug.into()),
                None if is_setup => InstallSource::Setup {
                    path,
                    title,
                    runner,
                },
                None => InstallSource::File(path),
            };
            let events = client.subscribe(Subscription::default()).await?;
            let files = files
                .into_iter()
                .map(|(k, v)| (k, absolute(v.into())))
                .collect();
            let display_env = [
                "WAYLAND_DISPLAY",
                "XDG_RUNTIME_DIR",
                "DISPLAY",
                "XAUTHORITY",
            ]
            .into_iter()
            .filter_map(|k| {
                std::env::var(k)
                    .ok()
                    .filter(|v| !v.is_empty())
                    .map(|v| (k.to_string(), v))
            })
            .collect();
            let req = InstallRequest {
                source,
                version,
                target_dir: dir.map(absolute),
                inputs,
                files,
                sandbox: lockout.then(|| cli_lockout_spec(false)),
                display_env,
            };
            let task = client.install(req).await?;
            return watch_task(&client, events, task, TaskMode::Install).await;
        }
        Command::Store(action) => return cmd_store(&client, action).await,
        Command::Media(action) => return cmd_media(&client, action).await,
        Command::Metadata(action) => return cmd_metadata(&client, action).await,
        Command::Achievements(action) => return cmd_achievements(&client, action).await,
        Command::Export {
            game,
            dest,
            with_files,
        } => {
            let req = Request::Export {
                game,
                dest: absolute(dest),
                include_files: with_files,
            };
            println!("Wrote {}", rpc!(client, req => Response::Text));
        }
        Command::ImportArchive { path, dir } => {
            let req = Request::ImportArchive {
                path: absolute(path),
                install_dir: dir.map(absolute),
            };
            let d = rpc!(client, req => Response::Game);
            println!("Added {} as {}", d.game.title, d.game.slug);
        }
        Command::Config(action) => return cmd_config(&client, action).await,
        Command::Gpus => {
            for g in client.gpus().await? {
                let (vram, bus) = (human_bytes(g.vram_bytes), g.pci_bus.unwrap_or_default());
                let (id, dev) = (
                    format!("{:04x}:{:04x}", g.vendor_id, g.device_id),
                    &g.device_type,
                );
                println!(
                    "{:<40} {id}  {dev:<14} driver {}  {vram}  {bus}",
                    g.name, g.driver_version
                );
            }
        }
        Command::Emulators => {
            for e in client.emulators().await? {
                let loc = e.installed.as_deref().unwrap_or("not installed");
                println!(
                    "{:<16} {:<16} {:<28} {loc}",
                    e.id,
                    e.display_name,
                    e.platforms.join(",")
                );
            }
        }
        Command::Shutdown => {
            client.ack(Request::Shutdown).await?;
            println!("sabled is shutting down");
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("sable-cli: {err}");
            ExitCode::FAILURE
        }
    }
}
