//! Headless rendering of the main views for visual review, plus library-scale
//! performance checks. PNGs are written to `target/visual/`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Instant;

use camino::Utf8PathBuf;
use image::{Rgb, RgbImage};
use sable_core::records::{MediaAsset, MediaKind, SaveSnapshot, SnapshotTrigger};
use sable_core::{Game, GameId, InstallState, RunnerKind, SessionId, SessionState, SnapshotId};
use sable_ipc::{GameDetail, GameSummary, MediaRef, SessionInfo};
use sable_ui::app::{App, Mode};
use sable_ui::hero::Artwork;
use sable_ui::{model, theme};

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
    std::thread::sleep(std::time::Duration::from_millis(1500));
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

#[test]
fn library_grid_renders_at_1080p() {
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
    // One cover settled in its hovered state.
    let hovered = app.games[app.visible[9]].id;
    app.hover.insert(hovered, iced::Animation::new(true));
    let path = render(&app, (1920.0, 1080.0), "library-grid");
    eprintln!(
        "library grid first frame (2500 games): {:?} -> {path}",
        start.elapsed()
    );

    app.mode = Mode::Table;
    render(&app, (1920.0, 1080.0), "library-table");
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
    // Warm up allocation, then time a keystroke.
    let _ = search.rank("cyb", titles.iter().copied());
    let start = Instant::now();
    let hits = search.rank("witcher", titles.iter().copied());
    let elapsed = start.elapsed();
    assert!(!hits.is_empty());
    assert!(games[hits[0]].title.starts_with("The Witcher"));
    assert!(elapsed.as_micros() < 1000, "search took {elapsed:?}");
    eprintln!("fuzzy search over 2500 titles: {elapsed:?}");

    let win = model::grid_window(2500, 1640.0, 50_000.0, 1024.0);
    let built = (win.last_row - win.first_row) * win.columns;
    assert!(
        built <= (4 + 2 * model::BUFFER_ROWS) * win.columns,
        "built {built} cards"
    );
}

#[test]
fn game_detail_hero_renders_at_1080p() {
    let dir = out_dir();
    let hero_path = dir.join("hero.png");
    let hero = cover_art(3, 1920, 620);
    hero.save(&hero_path).unwrap();
    let thumb = image::DynamicImage::ImageRgb8(hero)
        .thumbnail(960, 960)
        .to_rgba8();
    let mut game = Game::new(
        "Baldur's Gate 3",
        RunnerKind::ProtonUmu,
        "windows",
        1_700_000_000,
    );
    game.install_state = InstallState::Installed;
    game.install_dir = Some("/home/u/Games/disco-elysium".into());
    game.playtime_seconds = 403_200;
    game.last_played_at = Some(1_796_000_000 - 86_400);
    let target = sable_core::LaunchTarget::new(game.id, "Primary", "bin/bg3.exe");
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
    let media = MediaAsset {
        game_id: game.id,
        kind: MediaKind::HeroBanner,
        local_path: hero_path.clone(),
        width: 1920,
        height: 620,
        accent_oklch: Some([0.74, 0.12, 40.0]),
        secondary_oklch: Some([0.2, 0.04, 40.0]),
        source: "test".into(),
    };
    let mut app = App::new(Mode::Grid);
    app.now = 1_796_000_000;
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
    let cover_path = dir.join("cover-5.png");
    cover_art(5, 300, 450).save(&cover_path).unwrap();
    let cover = MediaAsset {
        kind: MediaKind::Cover,
        local_path: cover_path,
        width: 300,
        height: 450,
        ..media.clone()
    };
    app.detail = Some(Box::new(GameDetail {
        game,
        targets: vec![target],
        sessions,
        categories: vec![],
        snapshots: vec![snapshot],
        media: vec![media, cover],
        sources: vec![],
    }));
    app.hero = Some(Arc::new(Artwork {
        key: 1,
        width: thumb.width(),
        height: thumb.height(),
        rgba: thumb.into_raw(),
    }));
    render(&app, (1920.0, 1080.0), "game-detail");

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
}

#[test]
fn inspector_and_deck_mode_render() {
    use sable_core::{ConfigPatch, EnvOp, resolve_config};
    use sable_ui::focus::Zone;
    use sable_ui::panels::Loaded;
    let dir = out_dir();
    let mut app = App::new(Mode::Grid);
    app.now = 1_796_000_000;
    let mut game = Game::new(
        "Disco Elysium",
        RunnerKind::ProtonUmu,
        "windows",
        1_700_000_000,
    );
    game.install_state = InstallState::Installed;
    let hero_path = dir.join("hero-2.png");
    let hero = cover_art(11, 1920, 620);
    hero.save(&hero_path).unwrap();
    let thumb = image::DynamicImage::ImageRgb8(hero)
        .thumbnail(960, 960)
        .to_rgba8();
    app.hero = Some(Arc::new(Artwork {
        key: 2,
        width: thumb.width(),
        height: thumb.height(),
        rgba: thumb.into_raw(),
    }));
    app.detail = Some(Box::new(GameDetail {
        game,
        targets: vec![],
        sessions: vec![],
        categories: vec![],
        snapshots: vec![],
        media: vec![],
        sources: vec![],
    }));
    let runner = ConfigPatch {
        esync: Some(false),
        runtime_id: Some("ge-proton:GE-Proton11-15".into()),
        env: [("DXVK_ASYNC".to_string(), EnvOp::set("1"))].into(),
        ..ConfigPatch::default()
    };
    let game_layer = ConfigPatch {
        fsync: Some(false),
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
    let _ = sable_ui::app::update(
        &mut app,
        sable_ui::app::Message::Inspector(sable_ui::panels::InspectorMsg::Loaded(Ok(Box::new(
            Loaded {
                game: shown,
                patch: Some(game_layer),
                resolved: Box::new(resolved),
                runtimes: vec![sable_ipc::RuntimeSummary {
                    id: "ge-proton:GE-Proton11-15".into(),
                    kind: "ge-proton".into(),
                    name: "GE-Proton11-15".into(),
                    path: "/rt".into(),
                    managed: false,
                }],
                gpus: vec![],
            },
        )))),
    );
    render(&app, (1920.0, 1080.0), "inspector");
    app.inspector.tab = sable_ui::inspector::Tab::Environment;
    render(&app, (1920.0, 1080.0), "inspector-environment");
    app.inspector.tab = sable_ui::inspector::Tab::Saves;
    app.inspector.uninstall = Some(sable_ipc::UninstallPlan {
        title: "Disco Elysium".into(),
        running: false,
        files: Some(sable_ipc::RemovablePath {
            path: "/home/u/Games/disco-elysium".into(),
            bytes: 128_849_018_880,
            removable: true,
            reason: None,
        }),
        prefix: Some(sable_ipc::RemovablePath {
            path: "/home/u/Games/shared-prefix".into(),
            bytes: 1_073_741_824,
            removable: false,
            reason: Some("Divinity: Original Sin 2 also uses it".into()),
        }),
        can_keep_in_library: true,
    });
    app.inspector.delete_files = true;
    render(&app, (1920.0, 1080.0), "inspector-remove");

    let mut deck = App::new(Mode::Deck);
    deck.now = 1_796_000_000;
    deck.window = iced::Size::new(1280.0, 800.0);
    deck.games = library(&dir, 60);
    deck.refilter();
    deck.zone = Zone::Grid(1);
    deck.pad = Some(sable_ui::gamepad::Family::PlayStation);
    render(&deck, (1280.0, 800.0), "deck-mode");
}
