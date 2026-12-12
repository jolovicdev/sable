//! Subcommand handlers for wine, media, metadata, achievements, stores, and config.

use std::process::ExitCode;

use camino::Utf8PathBuf;
use sable_core::config::SandboxPatch;
use sable_core::{ConfigPatch, WineTool};
use sable_ipc::client::Client;
use sable_ipc::{MediaInput, Request, Response, Subscription};

use crate::cli::{
    AchievementsAction, ConfigAction, MediaAction, MetadataAction, StoreAction, WineAction,
    absolute, parse_media_kind, scope_of,
};
use crate::format::json;
use crate::watch::{TaskMode, maybe_wait, watch_task};
use crate::{CliResult, rpc};

pub async fn cmd_wine(client: &Client, action: WineAction) -> CliResult {
    let (game, tool, wait) = match action {
        WineAction::Kill { game, force } => {
            client
                .ack(Request::KillWineServer {
                    game: game.clone(),
                    force,
                })
                .await?;
            println!("Stopped the wineserver of {game}");
            return Ok(ExitCode::SUCCESS);
        }
        WineAction::Stop { session } => {
            client.ack(Request::StopSession { session }).await?;
            println!("Stopping session {session}");
            return Ok(ExitCode::SUCCESS);
        }
        WineAction::Winecfg(gw) => (gw.game, WineTool::Winecfg, gw.wait),
        WineAction::Regedit(gw) => (gw.game, WineTool::Regedit, gw.wait),
        WineAction::Console(gw) => (gw.game, WineTool::Console, gw.wait),
        WineAction::Winetricks { game, verbs, wait } => {
            (game, WineTool::Winetricks { verbs }, wait)
        }
        WineAction::Run {
            game,
            program,
            args,
            wait,
        } => (
            game,
            WineTool::Run {
                path: absolute(program),
                args,
            },
            wait,
        ),
    };
    let name = tool.name();
    let info = client.run_wine_tool(game, tool).await?;
    println!(
        "Started {name} for {} (session {})",
        info.game_title, info.id
    );
    maybe_wait(client, &info, wait).await
}

pub async fn cmd_media(client: &Client, action: MediaAction) -> CliResult {
    match action {
        MediaAction::Search {
            query,
            kind,
            steam_appid,
            json: as_json,
        } => {
            let kind = parse_media_kind(&kind)?;
            let candidates = client.search_artwork(query, kind, steam_appid).await?;
            if as_json {
                return json(&candidates);
            }
            for (i, c) in candidates.iter().enumerate() {
                let dims = match (c.width, c.height) {
                    (Some(w), Some(h)) => format!("{w}x{h}"),
                    _ => "-".into(),
                };
                println!(
                    "{:>2}. [{:<11}] {:<9} {} ({})",
                    i + 1,
                    c.source,
                    dims,
                    c.title,
                    c.url
                );
            }
        }
        MediaAction::Set { game, kind, source } => {
            let kind = parse_media_kind(&kind)?;
            let input = if source.starts_with("http://") || source.starts_with("https://") {
                MediaInput::Url(source)
            } else {
                MediaInput::LocalFile(absolute(Utf8PathBuf::from(source)))
            };
            client.set_media(game.clone(), kind, input).await?;
            println!("Updated {} for {game}", kind.as_str());
        }
        MediaAction::Refresh { game } => {
            client.ack(Request::RefreshMedia { game }).await?;
            println!("Artwork refresh started");
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub async fn cmd_metadata(client: &Client, action: MetadataAction) -> CliResult {
    match action {
        MetadataAction::Refresh { game } => {
            client.refresh_metadata(game).await?;
            println!("Metadata refreshed");
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub async fn cmd_achievements(client: &Client, action: AchievementsAction) -> CliResult {
    match action {
        AchievementsAction::List {
            game,
            json: as_json,
        } => {
            let detail = client.get_game(game).await?;
            if as_json {
                return json(&detail.achievements);
            }
            if detail.achievements.is_empty() {
                println!("No achievements recorded for {}", detail.game.title);
                return Ok(ExitCode::SUCCESS);
            }
            let unlocked = detail.achievements.iter().filter(|a| a.unlocked).count();
            println!(
                "{}: {unlocked}/{} unlocked",
                detail.game.title,
                detail.achievements.len()
            );
            for a in &detail.achievements {
                let mark = if a.unlocked { "[x]" } else { "[ ]" };
                let rarity = a
                    .rarity_percent
                    .map_or_else(String::new, |r| format!(" ({r:.1}%)"));
                println!("  {mark} {}{rarity}", a.name);
                if let Some(desc) = &a.description {
                    println!("      {desc}");
                }
            }
        }
        AchievementsAction::Sync { game } => {
            client.sync_achievements(game).await?;
            println!("Achievements synced");
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub async fn cmd_store(client: &Client, action: StoreAction) -> CliResult {
    match action {
        StoreAction::Login { store, code: None } => {
            let req = Request::StoreLoginUrl {
                store: store.clone(),
            };
            match rpc!(client, req => Response::LoginUrl) {
                Some(url) => println!(
                    "Sign in at:\n  {url}\nthen run: sable-cli store login {store} <code or redirect URL>"
                ),
                None => {
                    client
                        .ack(Request::StoreLogin {
                            store,
                            code: String::new(),
                        })
                        .await?;
                    println!("Signed in");
                }
            }
        }
        StoreAction::Login {
            store,
            code: Some(code),
        } => {
            client
                .ack(Request::StoreLogin {
                    store: store.clone(),
                    code,
                })
                .await?;
            println!("Signed in to {store}");
        }
        StoreAction::Status(opt) => {
            let services = client.list_services().await?;
            if opt.json {
                return json(&services);
            }
            for s in services {
                let state = if s.connected {
                    "connected"
                } else {
                    "disconnected"
                };
                let detail = s.detail.as_deref().unwrap_or("");
                println!("{:<18} {:<13} {:<12} {detail}", s.id, state, s.name);
            }
        }
        StoreAction::Logout { service } => {
            client.service_logout(service.clone()).await?;
            println!("Signed out of {service}");
        }
        StoreAction::Sync { store } => {
            let s = rpc!(client, Request::StoreSync { store } => Response::Imported);
            println!(
                "{} new games, {} already in the library",
                s.added.len(),
                s.unchanged
            );
        }
        StoreAction::Install { game } => {
            let events = client.subscribe(Subscription::default()).await?;
            let task = rpc!(client, Request::StoreInstall { game } => Response::Task);
            return watch_task(client, events, task, TaskMode::Store).await;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Updates a configuration layer in one daemon transaction, so concurrent edits to
/// the same layer cannot overwrite each other. `clear` runs before `set`.
async fn patch_config(
    client: &Client,
    scope: &str,
    set: ConfigPatch,
    clear: Vec<String>,
    sandbox: Option<SandboxPatch>,
) -> CliResult<()> {
    let req = Request::PatchConfig {
        scope: scope_of(scope),
        set,
        clear,
        sandbox,
        mangohud_enabled: None,
    };
    rpc!(client, req => Response::Config);
    Ok(())
}

/// Splits a JSON patch for a configuration layer into the fields to set and the
/// fields to clear. Map fields (`env`, `dll_overrides`, `runner_options`) gain or
/// replace the entries the patch names; any other field is replaced whole, and a
/// `null` field is cleared.
pub fn split_patch(patch: &str) -> CliResult<(ConfigPatch, Vec<String>)> {
    let update: serde_json::Value =
        serde_json::from_str(patch).map_err(|e| format!("the patch is not valid JSON: {e}"))?;
    let serde_json::Value::Object(mut fields) = update else {
        return Err("the patch must be a JSON object".into());
    };
    let clear: Vec<String> = fields
        .iter()
        .filter(|(_, v)| v.is_null())
        .map(|(k, _)| k.clone())
        .collect();
    fields.retain(|_, v| !v.is_null());
    let set = serde_json::from_value(serde_json::Value::Object(fields))?;
    Ok((set, clear))
}

pub async fn cmd_config(client: &Client, action: ConfigAction) -> CliResult {
    match action {
        ConfigAction::Show { game } => {
            let req = Request::ResolveConfig { game, target: None };
            let val = serde_json::to_value(&*rpc!(client, req => Response::ResolvedConfig))?;
            let fields = val.as_object().ok_or("resolved config is not an object")?;
            let row = |lbl: &str, e: &serde_json::Value| {
                println!(
                    "{lbl:<32} {:<40} {}",
                    e["value"],
                    e["source"].as_str().unwrap_or_default()
                );
            };
            for (name, entry) in fields {
                if matches!(name.as_str(), "env" | "dll_overrides" | "runner_options") {
                    for (k, e) in entry.as_object().into_iter().flatten() {
                        row(&format!("{name}.{k}"), e);
                    }
                } else if !entry["value"].is_null() {
                    row(name, entry);
                }
            }
        }
        ConfigAction::Set { scope, patch } => {
            let (set, clear) = split_patch(&patch)?;
            patch_config(client, &scope, set, clear, None).await?;
            println!("Saved");
        }
        ConfigAction::Reset { scope, field } => {
            let req = Request::GetConfig {
                scope: scope_of(&scope),
            };
            let mut current = rpc!(client, req => Response::Config).unwrap_or_default();
            if !current.clear(&field) {
                return Err(format!("{field} is not set in that layer").into());
            }
            patch_config(
                client,
                &scope,
                ConfigPatch::default(),
                vec![field.clone()],
                None,
            )
            .await?;
            println!("Reset {field}");
        }
        ConfigAction::Lockout {
            scope,
            off,
            allow_x11,
            block_x11,
        } => {
            let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
            let effective_block_x11 = if block_x11 {
                true
            } else if allow_x11 {
                false
            } else {
                has_wayland
            };
            let sandbox = if off {
                SandboxPatch {
                    enabled: Some(false),
                    ..SandboxPatch::default()
                }
            } else {
                SandboxPatch {
                    block_x11: Some(effective_block_x11),
                    ..SandboxPatch::lockout()
                }
            };
            patch_config(
                client,
                &scope,
                ConfigPatch::default(),
                Vec::new(),
                Some(sandbox),
            )
            .await?;
            if off {
                println!("Lockout disabled for {scope}");
            } else if effective_block_x11 {
                println!("Lockout enabled for {scope}");
            } else if allow_x11 {
                println!("Lockout enabled for {scope} (host X11 allowed)");
            } else {
                println!(
                    "Lockout enabled for {scope} (host X11 allowed — no Wayland session detected)"
                );
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use sable_core::EnvOp;

    use super::*;

    #[test]
    fn config_patches_split_into_fields_to_set_and_clear() {
        let (set, clear) = split_patch(
            r#"{"env": {"A": {"op": "set", "value": "1"}, "B": {"op": "unset"}},
                "gamemode": false, "runtime_id": null}"#,
        )
        .unwrap();
        assert_eq!(
            set.env,
            [
                ("A".to_string(), EnvOp::set("1")),
                ("B".to_string(), EnvOp::Unset)
            ]
            .into()
        );
        assert_eq!(set.gamemode, Some(false));
        assert_eq!(set.runtime_id, None);
        assert_eq!(clear, ["runtime_id"]);
        assert!(split_patch("[1]").is_err());
        assert!(split_patch("{").is_err());
    }
}
