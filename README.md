<div align="center">
  <img src="assets/icons/dev.sable.Launcher.svg" width="84" height="84" alt="Sable icon" />
  <h1>Sable</h1>
  <p><strong>A fast, daemon-backed Linux game launcher for Steam, GOG, Epic, Amazon, itch.io, Wine/Proton, and 15 emulators.</strong></p>
  <p>
    <a href="https://github.com/jolovicdev/sable/actions/workflows/ci.yml"><img src="https://github.com/jolovicdev/sable/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/jolovicdev/sable/releases"><img src="https://img.shields.io/github/v/release/jolovicdev/sable?include_prereleases&amp;label=release" alt="Release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT License" /></a>
  </p>
</div>

<p align="center">
  <img src="docs/screenshots/library.webp" alt="Sable library grid view with Continue playing strip and live session dock" width="100%" />
</p>

Sable keeps every game you own in one place without fighting the launchers you already use. Import existing Steam, Lutris, and Heroic libraries without moving or touching their files. Written in Rust with a GPU-accelerated desktop and controller UI (`iced`/`wgpu`) backed by a lightweight background daemon.

## Why Sable

- **Games outlive the UI.** Every game runs under a tiny supervisor (`sable-shim`) managed by `sabled`. Close the window, launch from a terminal, or restart the UI mid-session and your game keeps running with live logs and accurate playtime.
- **Bubblewrap (`bwrap`) sandboxing.** Isolate native Linux, standalone Wine, and non-Flatpak emulator launches with an isolated `$HOME`, optional offline network unsharing (`--unshare-net`), read-only game directories, selective controller/GPU/Wayland/PipeWire mounts, and a private `$XDG_RUNTIME_DIR` that hides host daemon sockets. `sable-cli doctor` and the UI's System health view probe user-namespace support directly.
- **Zero-key artwork, metadata, and achievements.** Automatically resolves Steam Store AppIDs for covers, hero banners, logos, descriptions, genres, ProtonDB compatibility tiers, and Steam Deck ratings without requiring API keys. Syncs Steam local achievement stats and global rarity, GOG Galaxy achievements, and optional RetroAchievements or SteamGridDB artwork.
- **No stuck launchers or lingering Wine processes.** Double-forking launchers stay tracked in the session, Wine services (`wineserver`, `services.exe`, etc.) do not keep finished games marked as running, and hung `wineserver` processes are drained and cleaned up automatically.
- **Zero-fuss Windows games and `setup.exe` installers.** Downloads and verifies GE-Proton and `umu-launcher` for you. Point Sable at a Windows `setup.exe` or `.msi` and it builds a clean prefix, runs the installer, picks the game executable, and rolls everything back if you cancel.
- **Built-in Wine tools per prefix.** Launch `winecfg`, `regedit`, a command prompt, `winetricks`, or any `.exe` inside a game's prefix without clobbering its runtime or counting toward playtime.
- **Layered config with provenance.** Set defaults globally, per runner, per game, or per launch target (Bubblewrap sandbox, gamescope, MangoHud, GameMode, GPU selection, env vars, DLL overrides). Every switch tells you which layer set it and resets in one click.
- **Automatic save snapshots and GOG cloud sync.** Snapshots save folders before and after playing (including isolated sandbox homes); GOG cloud sync snapshots conflicts and keeps local saves safe instead of overwriting them.
- **Safe uninstalls.** Uninstalling only touches directories Sable created itself and refuses to delete folders or prefixes shared with another game.

## Screenshots

### Game detail, ProtonDB ratings, and achievements
Wide hero banners composite cleanly behind an atmospheric horizon fade while keeping game metadata, ProtonDB/Steam Deck compatibility, sandbox status, achievements, recent sessions, and save snapshots in one balanced view.

<p align="center">
  <img src="docs/screenshots/detail.webp" alt="Game detail page showing hero banner, ProtonDB rating, achievements, sessions, and save snapshots" width="100%" />
</p>

### Per-game Bubblewrap sandboxing and Wine settings
Configure Bubblewrap isolation rules (isolated home, offline network blocking, read-only install directory, controller passthrough, and extra folder binds) alongside Proton/Wine runtimes, sync flags, gamescope, MangoHud, and Wine tools with clear provenance and one-click resets.

<p align="center">
  <img src="docs/screenshots/inspector.webp" alt="Game settings drawer open on the Sandbox tab showing Bubblewrap isolation rules and extra binds" width="100%" />
</p>

### Interactive artwork picker
Search Steam CDN, Steam Store, GOG, and optional SteamGridDB candidates for covers, hero banners, logos, and icons, or pick any local image file. Manual selections are preserved across background media refreshes.

<p align="center">
  <img src="docs/screenshots/artwork.webp" alt="Interactive artwork picker modal displaying cover candidates from Steam and SteamGridDB" width="100%" />
</p>

### Stores, accounts, and library imports
Import Steam, Lutris, and Heroic libraries in one click and manage GOG, itch.io, Epic, Amazon, SteamGridDB, RetroAchievements, and Steam Web API connections directly in the UI.

<p align="center">
  <img src="docs/screenshots/stores.webp" alt="Stores and imports management view showing local importers and connected services" width="100%" />
</p>

### Full-bleed controller deck mode (`sable --deck`)
Full gamepad navigation with a dynamic hero backdrop, `LB`/`RB` scope pills, automatic PlayStation, Xbox, and Steam Deck button glyphs, and a command palette (`Ctrl+K`).

<p align="center">
  <img src="docs/screenshots/deck.webp" alt="Controller deck mode with dynamic hero backdrop and gamepad button prompts" width="100%" />
</p>

## Supported stores and runners

| Category | Supported |
|---|---|
| **Stores** | Steam (import & launch), GOG (native OAuth, parallel depot downloads, cloud saves, achievements), itch.io (API key), Epic (via `legendary`), Amazon (via `nile`) |
| **Metadata & artwork** | Steam Store & CDN (keyless), ProtonDB, Steam Deck compatibility, SteamGridDB (optional API key), RetroAchievements (optional API key) |
| **Library imports** | Lutris, Heroic, Steam (read-only import, files stay where they are) |
| **Sandboxing & wrappers** | Bubblewrap (`bwrap`), gamescope, MangoHud, GameMode |
| **Windows & Linux** | GE-Proton via `umu-launcher`, standalone Wine, native Linux binaries and scripts, Flatpak |
| **Emulators (15 built-in)** | Azahar, Cemu, Dolphin, DOSBox Staging, DuckStation, GZDoom, MAME, PCSX2, RetroArch, RPCS3, Ryujinx, ScummVM, shadPS4, Vita3K, xemu |

Drop custom TOML manifests into `~/.config/sable/runners/` to add emulators or override any built-in manifest (`assets/runners/*.toml`).

## Install

### Prebuilt releases

Download the latest `.deb` or `.tar.gz` from [Releases](https://github.com/jolovicdev/sable/releases).

On Debian, Ubuntu, or Pop!_OS:

```sh
sudo apt install ./sable_*.deb
```

From the tarball (installs into `~/.local`):

```sh
tar -xf sable-*-x86_64-linux-gnu.tar.gz
cd sable-*-x86_64-linux-gnu
./install.sh
```

### Build from source

Requires Rust 1.88+, a C toolchain, and libudev headers (`libudev-dev` on Debian/Ubuntu, `systemd-devel` on Fedora). SQLite and zstd build from source automatically.

```sh
cargo build --release
tools/build-shim.sh   # optional: builds sable-shim under 400 KB (needs rust-src)
```

Without `rust-src`, build the shim with `cargo build --profile shim -p sable-shim --target x86_64-unknown-linux-gnu` (~540 KB), which puts it in the same place.

Install the binaries next to each other (`sabled` looks for `sable-shim` beside itself):

```sh
install -Dm755 target/release/{sable,sabled,sable-cli} \
    target/x86_64-unknown-linux-gnu/shim/sable-shim -t ~/.local/bin/
install -Dm644 assets/desktop/dev.sable.Launcher.desktop -t ~/.local/share/applications/
install -Dm644 assets/icons/dev.sable.Launcher.svg \
    ~/.local/share/icons/hicolor/scalable/apps/dev.sable.Launcher.svg
```

`sable` and `sable-cli` start `sabled` automatically on demand. For systemd socket activation, install `assets/systemd/sabled.{service,socket}` to `~/.config/systemd/user/`, point `ExecStart=` at `%h/.local/bin/sabled` (systemd does not expand `~`), and run `systemctl --user enable --now sabled.socket`.

## Quick start

```sh
# Check host dependencies (Vulkan, bwrap user namespaces, umu, gamescope, gamemode, etc.)
sable-cli doctor

# Download umu-launcher and the latest GE-Proton
sable-cli runtime install umu
sable-cli runtime install ge-proton

# Import games you already have in Lutris, Heroic, or Steam
sable-cli import all

# Launch the desktop UI (or `sable --deck` for controller mode)
sable
```

In the UI: use the sidebar to switch between **Library**, **Stores & imports**, **Runtimes**, **System health**, and **Settings**. Shortcuts: `Ctrl+F` focuses library search, `Ctrl+K` opens the command palette, `Ctrl+N` adds or installs a game, `Ctrl+I` opens a game's settings drawer from its page, and pressing the Guide/Home button on a controller toggles deck mode.

<details>
<summary><strong>CLI reference (installs, stores, media, achievements, sandboxing, backups)</strong></summary>

### Adding and installing games

```sh
sable-cli add-local ~/Games/celeste/Celeste --title "Celeste"
sable-cli add-local ~/Games/bar/Bar.exe --title "Bar" --runner proton-umu
sable-cli install ~/Downloads/setup_game.exe
sable-cli install ./game.sable.install.toml --input LANG=en
sable-cli install lutris:some-game
```

### Stores, artwork, metadata, and achievements

Credentials live in your system keyring (Secret Service or Flatpak portal), never in the SQLite database.

```sh
sable-cli store status
sable-cli store login gog
sable-cli store login gog '<redirect URL>'
sable-cli store sync gog
sable-cli store install some-gog-game
sable-cli store logout gog

# Optional API keys for extra artwork and emulator achievements
sable-cli store login steamgriddb '<api-key>'
sable-cli store login retroachievements '<username>:<api-key>'

# Artwork search and manual assignment (URL or local file)
sable-cli media search "Elden Ring" --kind cover
sable-cli media set elden-ring --kind cover ~/Pictures/elden-cover.jpg
sable-cli media refresh

# Metadata, ProtonDB tiers, Steam Deck status, and achievements
sable-cli metadata refresh
sable-cli achievements sync
sable-cli achievements list baldurs-gate-3
```

### Playing, Wine tools, and logs

```sh
sable-cli list
sable-cli launch my-game --wait
sable-cli logs my-game --follow
sable-cli stop my-game

sable-cli wine winecfg my-game
sable-cli wine regedit my-game
sable-cli wine console my-game
sable-cli wine winetricks my-game vcrun2022
sable-cli wine run my-game ~/Downloads/patch.exe
sable-cli wine kill my-game --force
```

### Config, sandboxing, portable backups, and uninstall

```sh
sable-cli config show my-game
sable-cli config set my-game '{"gamemode": true, "sandbox": {"enabled": true, "isolate_home": true, "isolate_network": true}, "save_paths": ["$GAMEDIR/saves"]}'
sable-cli config set runner:proton-umu '{"ntsync": true}'
sable-cli config reset my-game gamemode

sable-cli export my-game ~/Backups --with-files
sable-cli import-archive ~/Backups/my-game.sable
sable-cli remove my-game --delete-files
```

</details>

<details>
<summary><strong>Where Sable keeps its files</strong></summary>

| Path | Contents |
|---|---|
| `~/.config/sable/runners/` | Custom emulator manifests |
| `~/.local/share/sable/library.db` | Library database (SQLite WAL) |
| `~/.local/share/sable/runtimes/` | Installed GE-Proton and umu-launcher builds |
| `~/.local/share/sable/prefixes/` | Default Wine/Proton prefixes |
| `~/.local/share/sable/sandboxes/` | Default isolated `$HOME` directories for Bubblewrap sandboxes |
| `~/.local/share/sable/media/`, `snapshots/` | Cached artwork and save snapshots |
| `~/.local/state/sable/logs/` | Per-session logs |
| `~/.cache/sable/downloads/`, `artwork-search/` | Resumable installer and artwork preview caches |
| `$XDG_RUNTIME_DIR/sable/` | Daemon and session sockets |

</details>

## Development

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Build release artifacts locally (`.tar.gz`, `.deb`, and `SHA256SUMS` under `dist/`):

```sh
tools/package-release.sh 0.1.3
```

## License

MIT (see [LICENSE](LICENSE)). Bundled Inter and JetBrains Mono fonts are under the SIL Open Font License (`assets/fonts/`).
