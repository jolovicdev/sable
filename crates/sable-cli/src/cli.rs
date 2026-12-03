//! Clap argument definitions and parsing helpers for `sable-cli`.

use std::collections::BTreeMap;

use camino::Utf8PathBuf;
use clap::{Args, Parser, Subcommand};
use sable_core::SessionId;
use sable_core::records::MediaKind;
use sable_ipc::ConfigScopeRef;

use crate::CliResult;

/// Command-line client for the Sable game manager.
#[derive(Parser)]
#[command(name = "sable-cli", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Args)]
pub struct JsonOpt {
    #[arg(long)]
    pub json: bool,
}

#[derive(Args)]
pub struct GameWait {
    pub game: String,
    #[arg(long, short)]
    pub wait: bool,
}

#[derive(Subcommand)]
pub enum Command {
    /// Add an executable already on disk to the library.
    AddLocal {
        executable: Utf8PathBuf,
        #[arg(long)]
        title: String,
        /// Runner: linux-native, wine, proton-umu, steam, flatpak or emulator:<id>.
        #[arg(long, default_value = "linux-native")]
        runner: String,
        #[arg(long)]
        platform: Option<String>,
        #[arg(long)]
        working_dir: Option<Utf8PathBuf>,
        /// Isolate the game with Lockout mode (private home, no network, read-only game dir, X11 blocked on Wayland).
        #[arg(long)]
        lockout: bool,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// List games in the library.
    List(JsonOpt),
    /// Show one game.
    Show {
        game: String,
        #[arg(long)]
        json: bool,
    },
    /// Remove a game from the library. Its files stay unless --delete-files is given.
    Remove {
        game: String,
        #[arg(long)]
        delete_files: bool,
        #[arg(long)]
        keep_in_library: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Launch a game.
    Launch {
        game: String,
        #[arg(long)]
        target: Option<String>,
        #[arg(long, short)]
        wait: bool,
    },
    /// Stop a running game.
    Stop { game: String },
    /// Wine tools in a game's prefix.
    #[command(subcommand)]
    Wine(WineAction),
    /// Show daemon status and running sessions.
    Status(JsonOpt),
    /// Print the log of a game's latest session.
    Logs {
        game: String,
        #[arg(long, short)]
        follow: bool,
        #[arg(long, default_value_t = 200)]
        tail: u32,
    },
    /// Check the host for missing runtimes and kernel features.
    Doctor(JsonOpt),
    /// Manage Wine, Proton and umu runtimes.
    #[command(subcommand)]
    Runtime(RuntimeAction),
    /// Import games from other launchers without modifying them: lutris, heroic, steam or all.
    Import {
        #[arg(default_value = "all")]
        source: String,
    },
    /// Install a game from a sable.install.toml, Lutris .yml, Windows setup, or `lutris:<slug>`.
    Install {
        installer: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        runner: Option<String>,
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        dir: Option<Utf8PathBuf>,
        #[arg(long = "input", value_name = "ID=VALUE")]
        inputs: Vec<String>,
        #[arg(long = "file", value_name = "ID=PATH")]
        files: Vec<String>,
        /// Run the installer inside Lockout mode and keep Lockout enabled for the installed game.
        #[arg(long)]
        lockout: bool,
    },
    /// Store and service accounts: gog, itch, epic, amazon, steamgriddb, retroachievements, steam-web.
    #[command(subcommand)]
    Store(StoreAction),
    /// Search, set, or refresh game artwork.
    #[command(subcommand)]
    Media(MediaAction),
    /// Refresh game metadata, ProtonDB tiers, and Steam Deck compatibility.
    #[command(subcommand)]
    Metadata(MetadataAction),
    /// List or synchronize game achievements.
    #[command(subcommand)]
    Achievements(AchievementsAction),
    /// Write a portable .sable bundle of a game.
    Export {
        game: String,
        #[arg(default_value = ".")]
        dest: Utf8PathBuf,
        #[arg(long)]
        with_files: bool,
    },
    /// Add the game in a .sable bundle to the library.
    ImportArchive {
        path: Utf8PathBuf,
        #[arg(long)]
        dir: Option<Utf8PathBuf>,
    },
    /// Show or change configuration.
    #[command(subcommand)]
    Config(ConfigAction),
    /// List Vulkan GPUs.
    Gpus,
    /// List emulator runners and whether they are installed.
    Emulators,
    /// Stop sabled. Running games keep running.
    Shutdown,
}

#[derive(Subcommand)]
pub enum ConfigAction {
    /// Resolved settings of a game and the layer each one comes from.
    Show { game: String },
    /// Merge settings into a layer (`global`, `runner:<runner>`, or a game) as a JSON object.
    Set { scope: String, patch: String },
    /// Remove a setting from a layer so it is inherited again (`env.NAME` for variables).
    Reset { scope: String, field: String },
    /// Enable or disable the hardened Lockout sandbox profile on a layer (`global`, `runner:<runner>`, or a game).
    Lockout {
        scope: String,
        /// Disable sandbox on this layer instead of enabling Lockout.
        #[arg(long)]
        off: bool,
        /// Allow host X11 inside Lockout (for non-Wayland desktops).
        #[arg(long, conflicts_with = "block_x11")]
        allow_x11: bool,
        /// Force blocking host X11 even if WAYLAND_DISPLAY is not set in the current shell.
        #[arg(long)]
        block_x11: bool,
    },
}

#[derive(Subcommand)]
pub enum StoreAction {
    /// Sign in. Without a code, prints the page to sign in on.
    Login { store: String, code: Option<String> },
    /// Show connection status for stores and external services.
    Status(JsonOpt),
    /// Sign out of a store or service.
    Logout { service: String },
    /// Add owned games to the library.
    Sync { store: String },
    /// Download and install a store game from the library.
    Install { game: String },
}

#[derive(Subcommand)]
pub enum MediaAction {
    /// Search Steam, SteamGridDB, and GOG for artwork candidates.
    Search {
        query: String,
        #[arg(long, default_value = "cover")]
        kind: String,
        #[arg(long)]
        steam_appid: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Assign artwork from a URL or local file to a game.
    Set {
        game: String,
        #[arg(long, default_value = "cover")]
        kind: String,
        source: String,
    },
    /// Download missing artwork in the background.
    Refresh { game: Option<String> },
}

#[derive(Subcommand)]
pub enum MetadataAction {
    /// Fetch metadata, ProtonDB ratings, and Steam Deck compatibility.
    Refresh { game: Option<String> },
}

#[derive(Subcommand)]
pub enum AchievementsAction {
    /// List stored achievements for a game.
    List {
        game: String,
        #[arg(long)]
        json: bool,
    },
    /// Sync achievements from Steam, GOG, and RetroAchievements.
    Sync { game: Option<String> },
}

#[derive(Subcommand)]
pub enum WineAction {
    /// Wine configuration.
    Winecfg(GameWait),
    /// Registry editor.
    Regedit(GameWait),
    /// A Wine command prompt.
    Console(GameWait),
    /// Install Windows components with winetricks.
    Winetricks {
        game: String,
        #[arg(required = true)]
        verbs: Vec<String>,
        #[arg(long, short)]
        wait: bool,
    },
    /// Run a Windows program in the game's prefix.
    Run {
        game: String,
        program: Utf8PathBuf,
        #[arg(last = true)]
        args: Vec<String>,
        #[arg(long, short)]
        wait: bool,
    },
    /// Stop one running tool or game session.
    Stop { session: SessionId },
    /// Stop the prefix's wineserver and every Windows program in it.
    Kill {
        game: String,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
pub enum RuntimeAction {
    /// List installed runtimes.
    List,
    /// Download and install a runtime: `ge-proton` or `umu`.
    Install {
        kind: String,
        #[arg(long)]
        tag: Option<String>,
    },
}

pub fn scope_of(s: &str) -> ConfigScopeRef {
    match s {
        "global" => ConfigScopeRef::Global,
        s => match s.strip_prefix("runner:") {
            Some(r) => ConfigScopeRef::Runner(r.into()),
            None => ConfigScopeRef::Game(s.into()),
        },
    }
}

pub fn absolute(path: Utf8PathBuf) -> Utf8PathBuf {
    if path.is_absolute() {
        return path;
    }
    let cwd = std::env::current_dir()
        .ok()
        .and_then(|d| Utf8PathBuf::from_path_buf(d).ok());
    cwd.map_or(path.clone(), |d| d.join(&path))
}

pub fn parse_kv(items: &[String]) -> CliResult<BTreeMap<String, String>> {
    items
        .iter()
        .map(|i| {
            i.split_once('=')
                .map(|(k, v)| (k.into(), v.into()))
                .ok_or_else(|| format!("{i:?} is not ID=VALUE").into())
        })
        .collect()
}

pub fn parse_media_kind(raw: &str) -> CliResult<MediaKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cover" | "cover_2x3" => Ok(MediaKind::Cover),
        "hero" | "hero_banner" => Ok(MediaKind::HeroBanner),
        "logo" | "logo_png" => Ok(MediaKind::Logo),
        "icon" | "icon_square" => Ok(MediaKind::Icon),
        other => other.parse::<MediaKind>().map_err(|_| {
            format!("unknown media kind {raw:?}; expected cover, hero, logo, or icon").into()
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_kind_aliases_parse() {
        assert_eq!(parse_media_kind("cover").unwrap(), MediaKind::Cover);
        assert_eq!(parse_media_kind("hero").unwrap(), MediaKind::HeroBanner);
        assert_eq!(parse_media_kind("logo").unwrap(), MediaKind::Logo);
        assert_eq!(parse_media_kind("icon").unwrap(), MediaKind::Icon);
        assert!(parse_media_kind("unknown").is_err());
    }
}
