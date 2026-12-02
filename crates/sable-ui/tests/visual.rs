//! Headless rendering of the main views for visual review, plus library-scale
//! performance checks. PNGs are written to `target/visual/`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Instant;

use camino::Utf8PathBuf;
use image::{Rgb, RgbImage};
use sable_core::config::SandboxSpec;
use sable_core::records::{
    Achievement, GameMetadata, GameSource, MediaAsset, MediaKind, SaveSnapshot, SnapshotTrigger,
};
use sable_core::{
    ConfigPatch, EnvOp, Game, GameId, InstallState, RunnerKind, SessionId, SessionState,
    SnapshotId, SourceId, resolve_config,
};
use sable_ipc::{
    ArtworkCandidate, CheckStatus, DoctorCheck, DoctorReport, EmulatorSummary, GameDetail,
    GameSummary, MediaRef, RuntimeSummary, ServiceKind, ServiceStatus, SessionInfo,
};
use sable_ui::app::{App, DetailTab, Message, Mode, update};
use sable_ui::focus::Zone;
use sable_ui::hero::Artwork;
use sable_ui::inspector::Tab;
use sable_ui::model::{self, Section};
use sable_ui::panels::{ArtworkMsg, InspectorMsg, Loaded, WizardMsg};
use sable_ui::theme;

const TITLES: &[&str] = &[
    "Cyberpunk 2077",
    "Hades II",
    "Baldur's Gate 3",
    "Disco Elysium",
    "Elden Ring",
    "Celeste",
    "Outer Wilds",
    "The Witcher 3: Wild Hunt",
    "Hollow Knight",
    "NieR: Automata",
    "Sekiro",
    "Control",
    "Return of the Obra Dinn",
    "Death Stranding",
    "Alan Wake 2",
    "Pentiment",
    "Inscryption",
    "Tunic",
    "Hyper Light Drifter",
    "Sable",
];

fn out_dir() -> Utf8PathBuf {
    let dir = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/visual");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Synthetic box art: a diagonal two-tone gradient with a horizon band.
fn cover_art(seed: usize, w: u32, h: u32) -> RgbImage {
    let hue = (seed * 47 % 360) as f32;
    let (r1, g1, b1) = hsv(hue, 0.65, 0.85);
    let (r2, g2, b2) = hsv((hue + 140.0) % 360.0, 0.55, 0.25);
    RgbImage::from_fn(w, h, |x, y| {
        let t = (x as f32 / w as f32 * 0.35 + y as f32 / h as f32 * 0.65).clamp(0.0, 1.0);
        let band = ((y as f32 / h as f32 - 0.62).abs() < 0.04) as u8 as f32 * 0.25;
        let mix = |a: f32, b: f32| ((a * (1.0 - t) + b * t + band) * 255.0).clamp(0.0, 255.0) as u8;
        Rgb([mix(r1, r2), mix(g1, g2), mix(b1, b2)])
    })
}

fn hsv(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (r + m, g + m, b + m)
}

fn library(dir: &Utf8PathBuf, count: usize) -> Vec<GameSummary> {
    let covers: Vec<Utf8PathBuf> = (0..24)
        .map(|i| {
            let p = dir.join(format!("cover-{i}.png"));
            if !p.exists() {
                cover_art(i, 300, 450).save(&p).unwrap();
            }
            p
        })
        .collect();
    let tiers = [
        Some("platinum"),
        Some("gold"),
        Some("silver"),
        Some("bronze"),
        None,
    ];
    (0..count)
        .map(|i| {
            let base = TITLES[i % TITLES.len()];
            let title = if i < TITLES.len() {
                base.to_string()
            } else {
                format!("{base} {}", i / TITLES.len() + 1)
            };
            GameSummary {
                id: GameId::new(),
                slug: sable_core::text::slugify(&title),
                sort_title: sable_core::text::sort_title(&title),
                title,
                runner_kind: if i % 3 == 0 {
                    "linux-native".into()
                } else {
                    "proton-umu".into()
                },
                platform: "windows".into(),
                install_state: if i % 7 == 6 {
                    InstallState::Uninstalled
                } else {
                    InstallState::Installed
                },
                playtime_seconds: ((i * 7919) % 400_000) as i64,
                last_played_at: Some(1_796_000_000 - (i as i64 * 3600)),
                release_year: Some(2015 + (i % 10) as i32),
                favorite: i % 5 == 0,
                hidden: false,
                categories: if i % 4 == 0 {
                    vec!["Souls-like".into()]
                } else {
                    vec!["RPG".into()]
                },
                providers: vec![["steam", "gog", "epic", "local"][i % 4].to_string()],
                cover: Some(MediaRef {
                    path: covers[i % covers.len()].clone(),
                    width: 300,
                    height: 450,
                    accent: None,
                    secondary: None,
                }),
                running: (i == 2).then_some(SessionState::Running),
                protondb_tier: tiers[i % tiers.len()].map(str::to_string),
                achievements_unlocked: if i % 2 == 0 { 18 } else { 0 },
                achievements_total: if i % 2 == 0 { 42 } else { 0 },
                sandbox_enabled: i % 3 == 1,
            }
        })
        .collect()
}

fn settings() -> iced::Settings {
    iced::Settings {
        fonts: theme::FONTS.iter().map(|f| Cow::Borrowed(*f)).collect(),
        default_font: theme::UI,
        antialiasing: true,
        ..iced::Settings::default()
    }
}

fn render(app: &App, size: (f32, f32), name: &str) -> Utf8PathBuf {
    let path = out_dir().join(format!("{name}.png"));
    // The simulator appends the renderer name to the file name.
    for suffix in ["", "-wgpu", "-tiny-skia"] {
        let _ = std::fs::remove_file(out_dir().join(format!("{name}{suffix}.png")));
    }
    let mut sim = iced_test::Simulator::with_size(settings(), size, sable_ui::app::view(app));
    // Images decode on a background thread; the second frame has them.
    let _ = sim.snapshot(&app.theme()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    let snapshot = sim.snapshot(&app.theme()).unwrap();
    assert!(snapshot.matches_image(&path).unwrap());
    path
}

fn session(game: GameId) -> SessionInfo {
    SessionInfo {
        kind: Default::default(),
        id: SessionId::new(),
        game_id: game,
        game_slug: "baldurs-gate-3".into(),
        game_title: "Baldur's Gate 3".into(),
        state: SessionState::Running,
        started_at: 1_796_000_000 - 4_000,
        ended_at: None,
        duration_seconds: 0,
        exit_code: None,
        failure_reason: None,
        log_path: "/tmp/x.log".into(),
        pid: Some(1),
        cgroup_unit: None,
    }
}

fn sample_detail(
    dir: &Utf8PathBuf,
    title: &str,
    sandboxed: bool,
) -> (GameDetail, Arc<Artwork>, GameSummary) {
    let hero_path = dir.join("hero.png");
    let hero = cover_art(3, 1920, 620);
    hero.save(&hero_path).unwrap();
    let hero_rgba = image::DynamicImage::ImageRgb8(hero).to_rgba8();
    let cover_path = dir.join("cover-5.png");
    cover_art(5, 300, 450).save(&cover_path).unwrap();

    let mut game = Game::new(title, RunnerKind::ProtonUmu, "windows", 1_700_000_000);
    game.install_state = InstallState::Installed;
    game.install_dir = Some("/home/u/Games/baldurs-gate-3".into());
    game.playtime_seconds = 403_200;
    game.last_played_at = Some(1_796_000_000 - 86_400);
    game.favorite = true;

    let summary = GameSummary {
        id: game.id,
        slug: game.slug.clone(),
        title: game.title.clone(),
        sort_title: game.sort_title.clone(),
        runner_kind: game.runner_kind.as_string(),
        platform: game.platform.clone(),
        install_state: game.install_state,
        playtime_seconds: game.playtime_seconds,
        last_played_at: game.last_played_at,
        release_year: Some(2023),
        favorite: true,
        hidden: false,
        categories: vec!["RPG".into()],
        providers: vec!["steam".into()],
        cover: Some(MediaRef {
            path: cover_path.clone(),
            width: 300,
            height: 450,
            accent: Some([0.65, 0.14, 240.0]),
            secondary: None,
        }),
        running: None,
        protondb_tier: Some("platinum".into()),
        achievements_unlocked: 2,
        achievements_total: 4,
        sandbox_enabled: sandboxed,
    };

    let target = sable_core::LaunchTarget::new(game.id, "DirectX 11", "bin/bg3_dx11.exe");
    let target2 = sable_core::LaunchTarget::new(game.id, "Vulkan", "bin/bg3.exe");
    let snapshot = SaveSnapshot {
        id: SnapshotId::new(),
        game_id: game.id,
        session_id: None,
        archive_path: "/x.tar.zst".into(),
        byte_size: 48_000_000,
        sha256: String::new(),
        trigger: SnapshotTrigger::PreLaunch,
        created_at: 1_796_000_000 - 86_400,
    };
    let media_hero = MediaAsset {
        game_id: game.id,
        kind: MediaKind::HeroBanner,
        local_path: hero_path,
        width: 1920,
        height: 620,
        accent_oklch: Some([0.68, 0.14, 245.0]),
        secondary_oklch: Some([0.2, 0.04, 245.0]),
        source: "steamgriddb".into(),
    };
    let media_cover = MediaAsset {
        kind: MediaKind::Cover,
        local_path: cover_path,
        width: 300,
        height: 450,
        ..media_hero.clone()
    };
    let sessions: Vec<SessionInfo> = [(7_420, 1), (3_310, 3), (12_905, 6)]
        .into_iter()
        .map(|(secs, days)| {
            let mut s = session(game.id);
            s.state = SessionState::Exited;
            s.duration_seconds = secs;
            s.exit_code = Some(0);
            s.started_at = 1_796_000_000 - days * 86_400;
            s
        })
        .collect();
    let metadata = Some(GameMetadata {
        game_id: game.id,
        summary: Some(
            "Gather your party and return to the Forgotten Realms in a tale of fellowship, betrayal, and the lure of absolute power."
                .into(),
        ),
        developers: vec!["Larian Studios".into()],
        publishers: vec!["Larian Studios".into()],
        genres: vec!["RPG".into(), "Strategy".into(), "Adventure".into()],
        metacritic_score: Some(96),
        protondb_tier: Some("platinum".into()),
        protondb_confidence: Some("strong".into()),
        steam_deck_status: Some("verified".into()),
        steam_appid: Some("1086940".into()),
        source: "steam".into(),
        updated_at: 1_796_000_000,
    });
    let achievements = vec![
        Achievement {
            game_id: game.id,
            provider: "steam".into(),
            external_id: "ach1".into(),
            name: "Descent From Avernus".into(),
            description: Some("Take control of the nautiloid and escape the hells.".into()),
            icon_url: None,
            unlocked: true,
            unlocked_at: Some(1_795_000_000),
            rarity_percent: Some(86.4),
            hidden: false,
        },
        Achievement {
            game_id: game.id,
            provider: "steam".into(),
            external_id: "ach2".into(),
            name: "Roleplayer".into(),
            description: Some("Complete ten background goals in a single playthrough.".into()),
            icon_url: None,
            unlocked: true,
            unlocked_at: Some(1_795_500_000),
            rarity_percent: Some(54.1),
            hidden: false,
        },
        Achievement {
            game_id: game.id,
            provider: "steam".into(),
            external_id: "ach3".into(),
            name: "Foehammer".into(),
            description: Some("Complete the game in Honour mode.".into()),
            icon_url: None,
            unlocked: false,
            unlocked_at: None,
            rarity_percent: Some(2.9),
            hidden: false,
        },
        Achievement {
            game_id: game.id,
            provider: "steam".into(),
            external_id: "ach4".into(),
            name: "Critical Hit".into(),
            description: None,
            icon_url: None,
            unlocked: false,
            unlocked_at: None,
            rarity_percent: Some(11.3),
            hidden: true,
        },
    ];
    let detail = GameDetail {
        game: game.clone(),
        targets: vec![target, target2],
        sessions,
        categories: vec![],
        snapshots: vec![snapshot],
        media: vec![media_hero, media_cover],
        sources: vec![GameSource {
            id: SourceId::new(),
            game_id: game.id,
            provider: "steam".into(),
            external_id: "1086940".into(),
            metadata: Default::default(),
        }],
        metadata,
        achievements,
    };
    let art = Arc::new(Artwork::new(
        1,
        hero_rgba.width(),
        hero_rgba.height(),
        hero_rgba.into_raw(),
        true,
    ));
    (detail, art, summary)
}

#[test]
fn library_views_render_at_1080p() {
    let dir = out_dir();
    let mut app = App::new(Mode::Grid);
    app.now = 1_796_000_000;
    let start = Instant::now();
    app.games = library(&dir, 2500);
    app.refilter();
    app.rebuild_palette_items();
    let running = app.games[2].id;
    let info = session(running);
    app.sessions.insert(info.id, info);
    let hovered = app.games[app.visible[9]].id;
    app.hover.insert(hovered, iced::Animation::new(true));
    let path = render(&app, (1920.0, 1080.0), "library-grid");
    eprintln!(
        "library grid first frame (2500 games): {:?} -> {path}",
        start.elapsed()
    );

    app.mode = Mode::List;
    render(&app, (1920.0, 1080.0), "library-list");

    let mut empty = App::new(Mode::Grid);
    let _ = update(&mut empty, Message::Games(Ok(vec![])));
    render(&empty, (1920.0, 1080.0), "library-empty");
}

#[test]
fn search_and_virtualisation_scale_to_2500_games() {
    let dir = out_dir();
    let games = library(&dir, 2500);
    let mut search = model::Search::default();
    let titles: Vec<(usize, &str)> = games
        .iter()
        .enumerate()
        .map(|(i, g)| (i, g.title.as_str()))
        .collect();
    let _ = search.rank("cyb", titles.iter().copied());
    let start = Instant::now();
    let hits = search.rank("witcher", titles.iter().copied());
    let elapsed = start.elapsed();
    assert!(!hits.is_empty());
    assert!(games[hits[0]].title.starts_with("The Witcher"));
    assert!(elapsed.as_millis() < 10, "search took {elapsed:?}");
    eprintln!("fuzzy search over 2500 titles: {elapsed:?}");

    let win = model::grid_window(2500, 1640.0, 50_000.0, 1024.0);
    let built = (win.last_row - win.first_row) * win.columns;
    assert!(
        built <= (4 + 2 * model::BUFFER_ROWS) * win.columns,
        "built {built} cards"
    );
}

#[test]
fn game_detail_achievements_artwork_and_palette_render() {
    let dir = out_dir();
    let (detail, art, summary) = sample_detail(&dir, "Baldur's Gate 3", true);

    let mut app = App::new(Mode::Grid);
    app.now = 1_796_000_000;
    app.games = vec![summary];
    app.refilter();
    app.detail = Some(Box::new(detail));
    app.hero = Some(art);
    render(&app, (1920.0, 1080.0), "game-detail");

    app.tab = DetailTab::Achievements;
    render(&app, (1920.0, 1080.0), "game-detail-achievements");
    app.tab = DetailTab::Overview;

    let _ = update(&mut app, Message::Artwork(ArtworkMsg::Open));
    let gid = app.detail.as_ref().unwrap().game.id;
    let cands: Vec<ArtworkCandidate> = (0..6)
        .map(|i| ArtworkCandidate {
            url: format!("https://cdn.example/{i}.png"),
            thumb_url: format!("https://cdn.example/t{i}.png"),
            thumb_path: Some(dir.join(format!("cover-{i}.png"))),
            source: "SteamGridDB".into(),
            title: "Baldur's Gate 3".into(),
            width: Some(600),
            height: Some(900),
        })
        .collect();
    let seq = app.artwork.search_seq;
    let _ = update(
        &mut app,
        Message::Artwork(ArtworkMsg::Results(gid, MediaKind::Cover, seq, Ok(cands))),
    );
    render(&app, (1920.0, 1080.0), "artwork-picker");
    app.artwork.open = false;

    app.palette.open = true;
    app.games = library(&dir, 40);
    app.rebuild_palette_items();
    app.palette.query = "witch".into();
    let items: Vec<(usize, String)> = app
        .palette_items
        .iter()
        .enumerate()
        .map(|(i, p)| (i, p.label.clone()))
        .collect();
    app.palette.results = app
        .search
        .rank("witch", items.iter().map(|(i, l)| (*i, l.as_str())));
    render(&app, (1920.0, 1080.0), "command-palette");
    app.palette.open = false;

    let _ = update(&mut app, Message::Wizard(WizardMsg::Open));
    render(&app, (1920.0, 1080.0), "wizard-choose");
}

#[test]
fn settings_drawer_management_pages_and_deck_render() {
    let dir = out_dir();
    let (detail, art, summary) = sample_detail(&dir, "Disco Elysium", true);
    let mut app = App::new(Mode::Grid);
    app.now = 1_796_000_000;
    app.games = vec![summary];
    app.refilter();
    app.detail = Some(Box::new(detail));
    app.hero = Some(art);

    let runner = ConfigPatch {
        esync: Some(false),
        runtime_id: Some("ge-proton:GE-Proton11-15".into()),
        env: [("DXVK_ASYNC".to_string(), EnvOp::set("1"))].into(),
        ..ConfigPatch::default()
    };
    let game_layer = ConfigPatch {
        fsync: Some(false),
        sandbox: Some(SandboxSpec {
            enabled: true,
            isolate_home: true,
            isolate_network: false,
            read_only_game_dir: true,
            allow_controllers: true,
            extra_ro_binds: vec!["/opt/mods".into()],
            extra_rw_binds: vec![],
        }),
        env: [("PROTON_LOG".to_string(), EnvOp::set("1"))].into(),
        ..ConfigPatch::default()
    };
    let resolved = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        Some(&runner),
        Some(&game_layer),
        None,
    );
    app.inspector.open = true;
    let shown = app.detail.as_ref().unwrap().game.id;
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Loaded(Ok(Box::new(Loaded {
            game: shown,
            patch: Some(game_layer),
            resolved: Box::new(resolved),
            runtimes: vec![RuntimeSummary {
                id: "ge-proton:GE-Proton11-15".into(),
                kind: "ge-proton".into(),
                name: "GE-Proton11-15".into(),
                path: "/opt/sable/runtimes/GE-Proton11-15".into(),
                managed: true,
            }],
            gpus: vec![],
        })))),
    );
    app.inspector.tab = Tab::Launch;
    render(&app, (1920.0, 1080.0), "settings-launch");

    app.inspector.tab = Tab::Sandbox;
    render(&app, (1920.0, 1080.0), "settings-sandbox");
    app.inspector.open = false;

    // Deck game detail
    app.mode = Mode::Deck;
    app.window = iced::Size::new(1280.0, 800.0);
    app.zone = Zone::Play;
    app.pad = Some(sable_ui::gamepad::Family::Steam);
    render(&app, (1280.0, 800.0), "deck-game");

    // Management pages
    app.mode = Mode::Grid;
    app.window = iced::Size::new(1920.0, 1080.0);
    app.detail = None;
    app.hero = None;

    app.section = Section::Stores;
    app.services = vec![
        ServiceStatus {
            id: "gog".into(),
            name: "GOG".into(),
            kind: ServiceKind::Store,
            connected: true,
            detail: Some("Signed in as player_one".into()),
            login_url: None,
            hint: "Sync your GOG Galaxy library and download installers.".into(),
        },
        ServiceStatus {
            id: "itch".into(),
            name: "itch.io".into(),
            kind: ServiceKind::Store,
            connected: false,
            detail: None,
            login_url: Some("https://itch.io/user/oauth".into()),
            hint: "Paste your itch.io API key to browse and install games.".into(),
        },
        ServiceStatus {
            id: "steamgriddb".into(),
            name: "SteamGridDB".into(),
            kind: ServiceKind::Artwork,
            connected: true,
            detail: Some("API key configured".into()),
            login_url: None,
            hint: "Provides custom covers, hero banners, and logos.".into(),
        },
    ];
    app.service_auth_open = Some("itch".into());
    render(&app, (1920.0, 1080.0), "stores-view");

    app.section = Section::Runtimes;
    app.runtimes = vec![
        RuntimeSummary {
            id: "ge-proton:GE-Proton11-15".into(),
            kind: "ge-proton".into(),
            name: "GE-Proton11-15".into(),
            path: "/home/u/.local/share/sable/runtimes/GE-Proton11-15".into(),
            managed: true,
        },
        RuntimeSummary {
            id: "wine:system".into(),
            kind: "wine".into(),
            name: "System Wine 10.0".into(),
            path: "/usr/bin/wine".into(),
            managed: false,
        },
    ];
    app.emulators = vec![
        EmulatorSummary {
            id: "dolphin".into(),
            display_name: "Dolphin".into(),
            platforms: vec!["GameCube".into(), "Wii".into()],
            rom_extensions: vec!["iso".into(), "rvz".into()],
            installed: Some("/usr/bin/dolphin-emu".into()),
            options: vec![],
        },
        EmulatorSummary {
            id: "pcsx2".into(),
            display_name: "PCSX2".into(),
            platforms: vec!["PlayStation 2".into()],
            rom_extensions: vec!["iso".into(), "chd".into()],
            installed: None,
            options: vec![],
        },
    ];
    render(&app, (1920.0, 1080.0), "runtimes-view");

    app.section = Section::Health;
    app.doctor = Some(DoctorReport {
        checks: vec![
            DoctorCheck {
                id: "bwrap".into(),
                title: "Bubblewrap sandbox".into(),
                status: CheckStatus::Pass,
                detail: "bwrap 0.11.0 is available for isolated launches.".into(),
                hint: None,
            },
            DoctorCheck {
                id: "umu".into(),
                title: "umu-launcher".into(),
                status: CheckStatus::Warn,
                detail: "umu-run was not found in PATH or Sable runtimes.".into(),
                hint: Some("Install umu-launcher from the Runtimes page.".into()),
            },
            DoctorCheck {
                id: "vulkan".into(),
                title: "Vulkan ICD".into(),
                status: CheckStatus::Pass,
                detail: "NVIDIA 570.124 driver detected with Vulkan 1.4 support.".into(),
                hint: None,
            },
        ],
    });
    render(&app, (1920.0, 1080.0), "health-view");

    app.section = Section::Settings;
    app.global_settings.runtimes = app.runtimes.clone();
    app.global_settings.patch = ConfigPatch {
        runtime_id: Some("ge-proton:GE-Proton11-15".into()),
        gamemode: Some(true),
        inhibit_sleep: Some(true),
        sandbox: Some(SandboxSpec {
            enabled: true,
            isolate_home: true,
            isolate_network: false,
            read_only_game_dir: false,
            allow_controllers: true,
            extra_ro_binds: vec![],
            extra_rw_binds: vec![],
        }),
        ..ConfigPatch::default()
    };
    app.global_settings.sandbox_home = "/home/u/.local/share/sable/sandbox".into();
    render(&app, (1920.0, 1080.0), "global-settings");

    // Deck mode library view with dynamic backdrop
    let mut deck = App::new(Mode::Deck);
    deck.now = 1_796_000_000;
    deck.window = iced::Size::new(1280.0, 800.0);
    deck.games = library(&dir, 60);
    deck.refilter();
    deck.focus = 1;
    deck.zone = Zone::Grid(1);
    deck.pad = Some(sable_ui::gamepad::Family::PlayStation);
    let deck_art = cover_art(1, 300, 450);
    let deck_rgba = image::DynamicImage::ImageRgb8(deck_art).to_rgba8();
    deck.deck_hero = Some(Arc::new(Artwork::new(
        99,
        deck_rgba.width(),
        deck_rgba.height(),
        deck_rgba.into_raw(),
        false,
    )));
    render(&deck, (1280.0, 800.0), "deck-mode");
}

#[test]
#[ignore]
fn render_readme_screenshots() {
    use sable_core::LaunchTarget;
    use sable_core::records::{Achievement, GameMetadata, GameSource};
    use sable_ipc::{ArtworkCandidate, ServiceKind, ServiceStatus};
    use sable_ui::app::{AchievementFilter, DetailTab, Message, update};
    use sable_ui::inspector::Tab;
    use sable_ui::model::{Section, Sort};
    use sable_ui::panels::{ArtworkMsg, InspectorMsg, Loaded};

    let art_dir = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/readme-art");
    let out = art_dir.join("out");
    std::fs::create_dir_all(&out).unwrap();

    let render_out = |app: &App, size: (f32, f32), name: &str| {
        let path = out.join(format!("{name}.png"));
        for suffix in ["", "-wgpu", "-tiny-skia"] {
            let _ = std::fs::remove_file(out.join(format!("{name}{suffix}.png")));
        }
        let mut sim = iced_test::Simulator::with_size(settings(), size, sable_ui::app::view(app));
        let _ = sim.snapshot(&app.theme()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2200));
        let snapshot = sim.snapshot(&app.theme()).unwrap();
        assert!(snapshot.matches_image(&path).unwrap());
    };

    let load_artwork_file = |path: &Utf8PathBuf, key: u64, crisp: bool| -> Arc<Artwork> {
        let img = image::open(path).unwrap().to_rgba8();
        Arc::new(Artwork::new(
            key,
            img.width(),
            img.height(),
            img.into_raw(),
            crisp,
        ))
    };

    struct SimSpec<'a> {
        title: &'a str,
        file: &'a str,
        runner: &'a str,
        platform: &'a str,
        store: &'a str,
        cats: &'a [&'a str],
        hours: f32,
        last_ago_s: Option<i64>,
        year: i32,
        fav: bool,
        installed: bool,
        protondb: Option<&'a str>,
        ach: (u32, u32),
        sandboxed: bool,
        accent: [f32; 3],
    }

    let specs = [
        SimSpec {
            title: "Baldur's Gate 3",
            file: "bg3-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "steam",
            cats: &["RPG"],
            hours: 112.4,
            last_ago_s: Some(2538),
            year: 2023,
            fav: true,
            installed: true,
            protondb: Some("platinum"),
            ach: (28, 54),
            sandboxed: true,
            accent: [0.76, 0.14, 210.0],
        },
        SimSpec {
            title: "Elden Ring",
            file: "elden-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "steam",
            cats: &["Souls-like", "RPG"],
            hours: 148.2,
            last_ago_s: Some(86_400),
            year: 2022,
            fav: true,
            installed: true,
            protondb: Some("gold"),
            ach: (34, 42),
            sandboxed: true,
            accent: [0.78, 0.14, 72.0],
        },
        SimSpec {
            title: "Cyberpunk 2077",
            file: "cyberpunk-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "gog",
            cats: &["RPG", "Action"],
            hours: 86.5,
            last_ago_s: Some(172_800),
            year: 2020,
            fav: true,
            installed: true,
            protondb: Some("gold"),
            ach: (31, 57),
            sandboxed: true,
            accent: [0.80, 0.15, 92.0],
        },
        SimSpec {
            title: "Hades",
            file: "hades-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "epic",
            cats: &["Indie", "Action"],
            hours: 67.0,
            last_ago_s: Some(345_600),
            year: 2020,
            fav: true,
            installed: true,
            protondb: Some("platinum"),
            ach: (41, 49),
            sandboxed: false,
            accent: [0.75, 0.15, 22.0],
        },
        SimSpec {
            title: "Black Myth: Wukong",
            file: "wukong-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "steam",
            cats: &["Action", "RPG"],
            hours: 51.3,
            last_ago_s: Some(500_000),
            year: 2024,
            fav: false,
            installed: true,
            protondb: Some("gold"),
            ach: (22, 81),
            sandboxed: false,
            accent: [0.78, 0.10, 40.0],
        },
        SimSpec {
            title: "Celeste",
            file: "celeste-cover.jpg",
            runner: "linux-native",
            platform: "linux",
            store: "itch",
            cats: &["Indie"],
            hours: 31.4,
            last_ago_s: Some(720_000),
            year: 2018,
            fav: true,
            installed: true,
            protondb: Some("platinum"),
            ach: (30, 32),
            sandboxed: true,
            accent: [0.76, 0.14, 290.0],
        },
        SimSpec {
            title: "Control",
            file: "control-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "epic",
            cats: &["Action"],
            hours: 0.0,
            last_ago_s: None,
            year: 2019,
            fav: false,
            installed: false,
            protondb: Some("gold"),
            ach: (0, 67),
            sandboxed: false,
            accent: [0.74, 0.15, 18.0],
        },
        SimSpec {
            title: "Disco Elysium",
            file: "disco-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "gog",
            cats: &["RPG", "Indie"],
            hours: 42.1,
            last_ago_s: Some(950_000),
            year: 2019,
            fav: true,
            installed: true,
            protondb: Some("platinum"),
            ach: (19, 45),
            sandboxed: false,
            accent: [0.78, 0.12, 34.0],
        },
        SimSpec {
            title: "Factorio",
            file: "factorio-cover.jpg",
            runner: "linux-native",
            platform: "linux",
            store: "steam",
            cats: &["Strategy", "Indie"],
            hours: 215.0,
            last_ago_s: Some(1_100_000),
            year: 2020,
            fav: true,
            installed: true,
            protondb: Some("platinum"),
            ach: (29, 38),
            sandboxed: false,
            accent: [0.78, 0.12, 68.0],
        },
        SimSpec {
            title: "Hollow Knight",
            file: "hollow-cover.jpg",
            runner: "linux-native",
            platform: "linux",
            store: "gog",
            cats: &["Indie", "Souls-like"],
            hours: 54.8,
            last_ago_s: Some(1_400_000),
            year: 2017,
            fav: true,
            installed: true,
            protondb: Some("platinum"),
            ach: (48, 63),
            sandboxed: true,
            accent: [0.76, 0.08, 225.0],
        },
        SimSpec {
            title: "Outer Wilds",
            file: "outer-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "steam",
            cats: &["Indie"],
            hours: 24.6,
            last_ago_s: Some(1_700_000),
            year: 2019,
            fav: false,
            installed: true,
            protondb: Some("platinum"),
            ach: (14, 31),
            sandboxed: false,
            accent: [0.78, 0.14, 48.0],
        },
        SimSpec {
            title: "Palworld",
            file: "palworld-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "steam",
            cats: &["Action", "RPG"],
            hours: 44.2,
            last_ago_s: Some(2_000_000),
            year: 2024,
            fav: false,
            installed: true,
            protondb: Some("gold"),
            ach: (8, 12),
            sandboxed: false,
            accent: [0.78, 0.14, 200.0],
        },
        SimSpec {
            title: "Red Dead Redemption 2",
            file: "rdr2-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "steam",
            cats: &["Action"],
            hours: 96.4,
            last_ago_s: Some(2_400_000),
            year: 2019,
            fav: false,
            installed: true,
            protondb: Some("gold"),
            ach: (25, 51),
            sandboxed: false,
            accent: [0.76, 0.15, 24.0],
        },
        SimSpec {
            title: "Sekiro: Shadows Die Twice",
            file: "sekiro-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "steam",
            cats: &["Souls-like", "Action"],
            hours: 63.0,
            last_ago_s: Some(2_800_000),
            year: 2019,
            fav: true,
            installed: true,
            protondb: Some("platinum"),
            ach: (34, 34),
            sandboxed: false,
            accent: [0.77, 0.12, 36.0],
        },
        SimSpec {
            title: "Stardew Valley",
            file: "stardew-cover.jpg",
            runner: "linux-native",
            platform: "linux",
            store: "gog",
            cats: &["Indie", "RPG"],
            hours: 82.0,
            last_ago_s: Some(3_100_000),
            year: 2016,
            fav: false,
            installed: true,
            protondb: Some("platinum"),
            ach: (31, 49),
            sandboxed: false,
            accent: [0.78, 0.13, 195.0],
        },
        SimSpec {
            title: "Subnautica",
            file: "subnautica-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "epic",
            cats: &["Indie"],
            hours: 38.5,
            last_ago_s: Some(3_400_000),
            year: 2018,
            fav: false,
            installed: true,
            protondb: Some("platinum"),
            ach: (17, 17),
            sandboxed: false,
            accent: [0.76, 0.15, 205.0],
        },
        SimSpec {
            title: "Tunic",
            file: "tunic-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "gog",
            cats: &["Indie", "Souls-like"],
            hours: 19.2,
            last_ago_s: Some(3_900_000),
            year: 2022,
            fav: false,
            installed: true,
            protondb: Some("platinum"),
            ach: (22, 36),
            sandboxed: true,
            accent: [0.77, 0.14, 150.0],
        },
        SimSpec {
            title: "The Witcher 3: Wild Hunt",
            file: "witcher3-cover.jpg",
            runner: "proton-umu",
            platform: "windows",
            store: "gog",
            cats: &["RPG"],
            hours: 134.0,
            last_ago_s: Some(4_300_000),
            year: 2015,
            fav: true,
            installed: true,
            protondb: Some("platinum"),
            ach: (51, 78),
            sandboxed: false,
            accent: [0.76, 0.11, 220.0],
        },
    ];

    let now = 1_796_000_000i64;
    let games: Vec<GameSummary> = specs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let p = art_dir.join(s.file);
            GameSummary {
                id: GameId::new(),
                slug: sable_core::text::slugify(s.title),
                sort_title: sable_core::text::sort_title(s.title),
                title: s.title.into(),
                runner_kind: s.runner.into(),
                platform: s.platform.into(),
                install_state: if s.installed {
                    InstallState::Installed
                } else {
                    InstallState::Uninstalled
                },
                playtime_seconds: (s.hours * 3600.0) as i64,
                last_played_at: s.last_ago_s.map(|ago| now - ago),
                release_year: Some(s.year),
                favorite: s.fav,
                hidden: false,
                categories: s.cats.iter().map(|c| (*c).to_string()).collect(),
                providers: vec![s.store.into()],
                cover: Some(MediaRef {
                    path: p,
                    width: 600,
                    height: 900,
                    accent: Some(s.accent),
                    secondary: None,
                }),
                running: (i == 0).then_some(SessionState::Running),
                protondb_tier: s.protondb.map(str::to_string),
                achievements_unlocked: s.ach.0,
                achievements_total: s.ach.1,
                sandbox_enabled: s.sandboxed,
            }
        })
        .collect();

    // 1. Main Library Grid (1600x960)
    let mut app = App::new(Mode::Grid);
    app.now = now;
    app.window = iced::Size::new(1600.0, 960.0);
    app.sort = Sort::Name;
    app.games = games.clone();
    app.refilter();
    app.rebuild_palette_items();
    let bg3_id = games[0].id;
    let bg3_session = SessionInfo {
        kind: Default::default(),
        id: SessionId::new(),
        game_id: bg3_id,
        game_slug: "baldurs-gate-3".into(),
        game_title: "Baldur's Gate 3".into(),
        state: SessionState::Running,
        started_at: now - 2538,
        ended_at: None,
        duration_seconds: 0,
        exit_code: None,
        failure_reason: None,
        log_path: "/home/xyz/.local/state/sable/logs/bg3.log".into(),
        pid: Some(48210),
        cgroup_unit: Some("app-sable-game-bg3.scope".into()),
    };
    app.sessions.insert(bg3_session.id, bg3_session);
    render_out(&app, (1600.0, 960.0), "library");

    // 2. Game Detail (Baldur's Gate 3 with real hero banner & cover)
    let mut bg3_game = Game::new("Baldur's Gate 3", RunnerKind::ProtonUmu, "windows", now);
    bg3_game.id = bg3_id;
    bg3_game.slug = "baldurs-gate-3".into();
    bg3_game.install_dir = Some("/home/xyz/Games/BaldursGate3".into());
    bg3_game.playtime_seconds = 404_640;
    bg3_game.last_played_at = Some(now - 2538);
    bg3_game.favorite = true;
    bg3_game.release_year = Some(2023);
    let bg3_detail = GameDetail {
        game: bg3_game,
        targets: vec![
            LaunchTarget::new(bg3_id, "DirectX 11", "bin/bg3_dx11.exe"),
            LaunchTarget::new(bg3_id, "Vulkan", "bin/bg3.exe"),
        ],
        sessions: vec![
            SessionInfo {
                kind: Default::default(),
                id: SessionId::new(),
                game_id: bg3_id,
                game_slug: "baldurs-gate-3".into(),
                game_title: "Baldur's Gate 3".into(),
                state: SessionState::Exited,
                started_at: now - 90_000,
                ended_at: Some(now - 82_580),
                duration_seconds: 7420,
                exit_code: Some(0),
                failure_reason: None,
                log_path: "/home/xyz/.local/state/sable/logs/bg3-1.log".into(),
                pid: None,
                cgroup_unit: None,
            },
            SessionInfo {
                kind: Default::default(),
                id: SessionId::new(),
                game_id: bg3_id,
                game_slug: "baldurs-gate-3".into(),
                game_title: "Baldur's Gate 3".into(),
                state: SessionState::Exited,
                started_at: now - 260_000,
                ended_at: Some(now - 256_690),
                duration_seconds: 3310,
                exit_code: Some(0),
                failure_reason: None,
                log_path: "/home/xyz/.local/state/sable/logs/bg3-2.log".into(),
                pid: None,
                cgroup_unit: None,
            },
        ],
        categories: vec![],
        snapshots: vec![
            SaveSnapshot {
                id: SnapshotId::new(),
                game_id: bg3_id,
                session_id: None,
                archive_path: "/home/xyz/.local/share/sable/snapshots/bg3-pre.tar.zst".into(),
                byte_size: 52_740_000,
                sha256: "a1b2".into(),
                trigger: SnapshotTrigger::PreLaunch,
                created_at: now - 2600,
            },
            SaveSnapshot {
                id: SnapshotId::new(),
                game_id: bg3_id,
                session_id: None,
                archive_path: "/home/xyz/.local/share/sable/snapshots/bg3-post.tar.zst".into(),
                byte_size: 53_910_000,
                sha256: "c3d4".into(),
                trigger: SnapshotTrigger::PostExit,
                created_at: now - 82_500,
            },
        ],
        media: vec![MediaAsset {
            game_id: bg3_id,
            kind: MediaKind::Cover,
            local_path: art_dir.join("bg3-cover.jpg"),
            width: 600,
            height: 900,
            accent_oklch: Some([0.76, 0.14, 210.0]),
            secondary_oklch: None,
            source: "steam".into(),
        }],
        sources: vec![GameSource {
            id: SourceId::new(),
            game_id: bg3_id,
            provider: "steam".into(),
            external_id: "1086940".into(),
            metadata: Default::default(),
        }],
        metadata: Some(GameMetadata {
            game_id: bg3_id,
            summary: Some(
                "Gather your party and return to the Forgotten Realms in a tale of fellowship and betrayal, sacrifice and survival, and the lure of absolute power."
                    .into(),
            ),
            developers: vec!["Larian Studios".into()],
            publishers: vec!["Larian Studios".into()],
            genres: vec!["RPG".into(), "Strategy".into(), "Adventure".into()],
            metacritic_score: Some(96),
            protondb_tier: Some("platinum".into()),
            protondb_confidence: Some("strong".into()),
            steam_deck_status: Some("verified".into()),
            steam_appid: Some("1086940".into()),
            source: "steam".into(),
            updated_at: now,
        }),
        achievements: vec![
            Achievement {
                game_id: bg3_id,
                provider: "steam_local".into(),
                external_id: "DESCENT".into(),
                name: "Descent From Avernus".into(),
                description: Some("Take control of the nautiloid and escape the hells.".into()),
                icon_url: None,
                unlocked: true,
                unlocked_at: Some(now - 900_000),
                rarity_percent: Some(86.4),
                hidden: false,
            },
            Achievement {
                game_id: bg3_id,
                provider: "steam_local".into(),
                external_id: "ROLEPLAYER".into(),
                name: "Roleplayer".into(),
                description: Some("Complete ten background goals in a single playthrough.".into()),
                icon_url: None,
                unlocked: true,
                unlocked_at: Some(now - 400_000),
                rarity_percent: Some(54.1),
                hidden: false,
            },
            Achievement {
                game_id: bg3_id,
                provider: "steam_local".into(),
                external_id: "FOEHAMMER".into(),
                name: "Foehammer".into(),
                description: Some("Complete the game in Honour mode.".into()),
                icon_url: None,
                unlocked: false,
                unlocked_at: None,
                rarity_percent: Some(2.9),
                hidden: false,
            },
        ],
    };
    app.detail = Some(Box::new(bg3_detail));
    app.hero = Some(load_artwork_file(&art_dir.join("bg3-hero.jpg"), 1, true));
    app.tab = DetailTab::Overview;
    app.achievement_filter = AchievementFilter::All;
    render_out(&app, (1600.0, 960.0), "detail");

    // 3. Game Settings Drawer (Elden Ring Sandbox Tab)
    let er_id = games[1].id;
    let mut er_game = Game::new("Elden Ring", RunnerKind::Wine, "windows", now);
    er_game.id = er_id;
    er_game.slug = "elden-ring".into();
    er_game.install_state = InstallState::Installed;
    er_game.install_dir = Some("/home/xyz/Games/ELDEN RING/Game".into());
    er_game.playtime_seconds = 533_520;
    er_game.last_played_at = Some(now - 86_400);
    er_game.favorite = true;
    let er_detail = GameDetail {
        game: er_game,
        targets: vec![LaunchTarget::new(er_id, "Primary", "eldenring.exe")],
        sessions: vec![],
        categories: vec![],
        snapshots: vec![],
        media: vec![MediaAsset {
            game_id: er_id,
            kind: MediaKind::Cover,
            local_path: art_dir.join("elden-cover.jpg"),
            width: 600,
            height: 900,
            accent_oklch: Some([0.78, 0.14, 72.0]),
            secondary_oklch: None,
            source: "steam".into(),
        }],
        sources: vec![GameSource {
            id: SourceId::new(),
            game_id: er_id,
            provider: "steam".into(),
            external_id: "1245620".into(),
            metadata: Default::default(),
        }],
        metadata: Some(GameMetadata {
            game_id: er_id,
            summary: Some(
                "Rise, Tarnished, and be guided by grace to brandish the power of the Elden Ring and become an Elden Lord in the Lands Between."
                    .into(),
            ),
            developers: vec!["FromSoftware".into()],
            publishers: vec!["Bandai Namco".into()],
            genres: vec!["Action".into(), "RPG".into()],
            metacritic_score: Some(94),
            protondb_tier: Some("gold".into()),
            protondb_confidence: Some("strong".into()),
            steam_deck_status: Some("verified".into()),
            steam_appid: Some("1245620".into()),
            source: "steam".into(),
            updated_at: now,
        }),
        achievements: vec![],
    };
    app.detail = Some(Box::new(er_detail));
    app.hero = Some(load_artwork_file(&art_dir.join("elden-hero.jpg"), 2, true));

    let runner = ConfigPatch {
        esync: Some(true),
        runtime_id: Some("wine:GE-Proton10-34".into()),
        ..ConfigPatch::default()
    };
    let game_layer = ConfigPatch {
        sandbox: Some(SandboxSpec {
            enabled: true,
            isolate_home: true,
            isolate_network: false,
            read_only_game_dir: true,
            allow_controllers: true,
            extra_ro_binds: vec!["/home/xyz/Mods/SeamlessCoop".into()],
            extra_rw_binds: vec![],
        }),
        ..ConfigPatch::default()
    };
    let resolved = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        Some(&runner),
        Some(&game_layer),
        None,
    );
    app.inspector.open = true;
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Loaded(Ok(Box::new(Loaded {
            game: er_id,
            patch: Some(game_layer),
            resolved: Box::new(resolved),
            runtimes: vec![RuntimeSummary {
                id: "wine:GE-Proton10-34".into(),
                kind: "proton".into(),
                name: "GE-Proton10-34".into(),
                path: "/home/xyz/.local/share/sable/runtimes/GE-Proton10-34".into(),
                managed: true,
            }],
            gpus: vec![],
        })))),
    );
    app.inspector.tab = Tab::Sandbox;
    render_out(&app, (1600.0, 960.0), "inspector");
    app.inspector.open = false;

    // 4. Interactive Artwork Picker (Elden Ring)
    let _ = update(&mut app, Message::Artwork(ArtworkMsg::Open));
    let cands = vec![
        ArtworkCandidate {
            url: "https://cdn.cloudflare.steamstatic.com/steam/apps/1245620/library_600x900_2x.jpg"
                .into(),
            thumb_url: "".into(),
            thumb_path: Some(art_dir.join("elden-cover.jpg")),
            source: "Steam CDN".into(),
            title: "Elden Ring".into(),
            width: Some(600),
            height: Some(900),
        },
        ArtworkCandidate {
            url: "https://cdn2.steamgriddb.com/grid/elden-alt.jpg".into(),
            thumb_url: "".into(),
            thumb_path: Some(art_dir.join("elden-capsule.jpg")),
            source: "Steam Store".into(),
            title: "Elden Ring Capsule".into(),
            width: Some(616),
            height: Some(353),
        },
        ArtworkCandidate {
            url: "https://cdn2.steamgriddb.com/grid/elden-gold.jpg".into(),
            thumb_url: "".into(),
            thumb_path: Some(art_dir.join("elden-bg.jpg")),
            source: "SteamGridDB".into(),
            title: "Elden Ring Key Art".into(),
            width: Some(1438),
            height: Some(810),
        },
        ArtworkCandidate {
            url: "https://cdn.cloudflare.steamstatic.com/steam/apps/1245620/header.jpg".into(),
            thumb_url: "".into(),
            thumb_path: Some(art_dir.join("elden-header.jpg")),
            source: "Steam Store".into(),
            title: "Header Capsule".into(),
            width: Some(460),
            height: Some(215),
        },
    ];
    let seq = app.artwork.search_seq;
    let _ = update(
        &mut app,
        Message::Artwork(ArtworkMsg::Results(er_id, MediaKind::Cover, seq, Ok(cands))),
    );
    render_out(&app, (1600.0, 960.0), "artwork");
    app.artwork.open = false;

    // 5. Stores & Imports page
    app.detail = None;
    app.hero = None;
    app.section = Section::Stores;
    app.services = vec![
        ServiceStatus {
            id: "gog".into(),
            name: "GOG".into(),
            kind: ServiceKind::Store,
            connected: true,
            detail: Some("Signed in as jolovic · Cloud saves enabled".into()),
            login_url: None,
            hint: "Sync your GOG Galaxy library and download installers.".into(),
        },
        ServiceStatus {
            id: "itch".into(),
            name: "itch.io".into(),
            kind: ServiceKind::Store,
            connected: false,
            detail: None,
            login_url: Some("https://itch.io/user/settings/api-keys".into()),
            hint: "Paste your itch.io API key to browse and install games.".into(),
        },
        ServiceStatus {
            id: "epic".into(),
            name: "Epic Games".into(),
            kind: ServiceKind::Store,
            connected: true,
            detail: Some("Authenticated via legendary".into()),
            login_url: None,
            hint: "Uses legendary to sync and download Epic titles.".into(),
        },
        ServiceStatus {
            id: "amazon".into(),
            name: "Amazon Games".into(),
            kind: ServiceKind::Store,
            connected: false,
            detail: None,
            login_url: None,
            hint: "Uses nile to sign in and sync your Prime Gaming library.".into(),
        },
        ServiceStatus {
            id: "steamgriddb".into(),
            name: "SteamGridDB".into(),
            kind: ServiceKind::Artwork,
            connected: true,
            detail: Some("API key configured".into()),
            login_url: None,
            hint: "Adds custom grids, heroes, logos, and icons to the Artwork picker.".into(),
        },
        ServiceStatus {
            id: "retroachievements".into(),
            name: "RetroAchievements".into(),
            kind: ServiceKind::Achievements,
            connected: true,
            detail: Some("Signed in as jolovic".into()),
            login_url: None,
            hint: "Track emulator achievements across Dolphin, PCSX2, DuckStation, and RetroArch."
                .into(),
        },
    ];
    app.service_auth_open = None;
    render_out(&app, (1600.0, 960.0), "stores");

    // 6. Full-bleed Deck Mode (1280x800, Cyberpunk 2077 focused with real hero backdrop)
    let mut deck = App::new(Mode::Deck);
    deck.now = now;
    deck.window = iced::Size::new(1280.0, 800.0);
    deck.sort = Sort::Name;
    deck.games = games;
    deck.refilter();
    // In alphabetical order, Cyberpunk 2077 is index 3 (Baldur's Gate 3, Black Myth, Celeste, Control, Cyberpunk 2077 -> check exact pos)
    let cp_pos = deck
        .visible
        .iter()
        .position(|&idx| deck.games[idx].title == "Cyberpunk 2077")
        .unwrap_or(1);
    deck.focus = cp_pos;
    deck.zone = sable_ui::focus::Zone::Grid(cp_pos);
    deck.pad = Some(sable_ui::gamepad::Family::PlayStation);
    deck.deck_hero = Some(load_artwork_file(
        &art_dir.join("cyberpunk-hero.jpg"),
        3,
        false,
    ));
    render_out(&deck, (1280.0, 800.0), "deck");
}

#[test]
fn deck_mode_renders_launch_and_connection_errors() {
    let dir = out_dir();
    let (detail, art, summary) = sample_detail(&dir, "Baldur's Gate 3", false);

    let mut deck = App::new(Mode::Deck);
    deck.now = 1_796_000_000;
    deck.window = iced::Size::new(1280.0, 800.0);
    deck.games = vec![summary];
    deck.refilter();
    deck.notice = Some(("Wine runtime not found".into(), true));

    // Deck library layout renders the launch error visibly.
    {
        let mut sim = iced_test::Simulator::with_size(
            settings(),
            (1280.0, 800.0),
            sable_ui::app::view(&deck),
        );
        assert!(
            sim.find("Wine runtime not found").is_ok(),
            "Deck library view must render launch errors"
        );
    }

    // Deck detail layout also renders the launch error visibly.
    deck.detail = Some(Box::new(detail));
    deck.hero = Some(art);
    {
        let mut sim_detail = iced_test::Simulator::with_size(
            settings(),
            (1280.0, 800.0),
            sable_ui::app::view(&deck),
        );
        assert!(
            sim_detail.find("Wine runtime not found").is_ok(),
            "Deck detail view must render launch errors"
        );
    }

    // Dismissing the notice reveals daemon connection errors when disconnected.
    let _ = update(&mut deck, Message::DismissNotice);
    deck.connection_error = Some("socket closed".into());
    {
        let mut sim_conn = iced_test::Simulator::with_size(
            settings(),
            (1280.0, 800.0),
            sable_ui::app::view(&deck),
        );
        assert!(
            sim_conn
                .find("Reconnecting to sabled: socket closed")
                .is_ok(),
            "Deck mode must render daemon connection errors"
        );
    }
}
