//! Update-loop behaviour without a window.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use sable_core::records::{Achievement, MediaKind};
use sable_core::{GameId, InstallState, SessionId, SessionState};
use sable_ipc::{
    ArtworkCandidate, CheckStatus, DoctorCheck, DoctorReport, EmulatorSummary, Event, GameSummary,
    LogLine, LogStream, RuntimeSummary, ServiceKind, ServiceStatus, SessionInfo, StatusReport,
};
use sable_ui::app::{AchievementFilter, App, DetailTab, GlobalEdit, Message, Mode, update};
use sable_ui::daemon::Link;
use sable_ui::inspector::SandboxToggle;
use sable_ui::model::{Filter, Scope, Section, Sort};

fn game(title: &str, running: Option<SessionState>) -> GameSummary {
    GameSummary {
        id: GameId::new(),
        slug: sable_core::text::slugify(title),
        title: title.into(),
        sort_title: sable_core::text::sort_title(title),
        runner_kind: "linux-native".into(),
        platform: "linux".into(),
        install_state: InstallState::Installed,
        playtime_seconds: 0,
        last_played_at: None,
        release_year: None,
        favorite: false,
        hidden: false,
        categories: vec![],
        providers: vec!["local".into()],
        cover: None,
        running,
        protondb_tier: None,
        achievements_unlocked: 0,
        achievements_total: 0,
        sandbox_enabled: false,
    }
}

fn detail(title: &str) -> sable_ipc::GameDetail {
    sable_ipc::GameDetail {
        game: sable_core::Game::new(title, sable_core::RunnerKind::Wine, "windows", 0),
        targets: vec![],
        sessions: vec![],
        categories: vec![],
        snapshots: vec![],
        media: vec![],
        sources: vec![],
        metadata: None,
        achievements: vec![],
    }
}

fn session(game: &GameSummary, started_at: i64) -> SessionInfo {
    SessionInfo {
        kind: Default::default(),
        id: SessionId::new(),
        game_id: game.id,
        game_slug: game.slug.clone(),
        game_title: game.title.clone(),
        state: SessionState::Running,
        started_at,
        ended_at: None,
        duration_seconds: 0,
        exit_code: None,
        failure_reason: None,
        log_path: "/tmp/x.log".into(),
        pid: Some(1),
        cgroup_unit: None,
    }
}

/// A freshly opened UI learns about a game that kept running while no UI was open.
#[test]
fn reopened_ui_restores_running_session_timer_and_logs() {
    let mut app = App::new(Mode::Grid);
    let running = game("Celeste", Some(SessionState::Running));
    let idle = game("Tunic", None);
    let info = session(&running, 1_000);

    let _ = update(&mut app, Message::Games(Ok(vec![running.clone(), idle])));
    let _ = update(
        &mut app,
        Message::Status(Ok(StatusReport {
            version: "0".into(),
            pid: 1,
            uptime_seconds: 5,
            supervisor_backend: "subreaper".into(),
            game_count: 2,
            sessions: vec![info.clone()],
        })),
    );
    assert_eq!(app.running_session(running.id).map(|s| s.id), Some(info.id));

    let _ = update(&mut app, Message::Filter(Filter::Scope(Scope::Running)));
    assert_eq!(app.visible.len(), 1);
    assert_eq!(app.games[app.visible[0]].title, "Celeste");

    // Live log lines stream in for the session; the buffer is bounded.
    for chunk in 0..30 {
        let lines = (0..100)
            .map(|i| LogLine {
                seq: chunk * 100 + i,
                ts_ms: 0,
                stream: LogStream::Stdout,
                text: format!("line {}", chunk * 100 + i),
            })
            .collect();
        let _ = update(
            &mut app,
            Message::Link(Link::Event(Box::new(Event::Log {
                session: info.id,
                lines,
            }))),
        );
    }
    let buf = &app.logs[&info.id];
    assert_eq!(buf.len(), 2000);
    assert_eq!(buf.back().unwrap().text, "line 2999");

    // The session ends: the indicator clears.
    let mut ended = info.clone();
    ended.state = SessionState::Exited;
    let _ = update(
        &mut app,
        Message::Link(Link::Event(Box::new(Event::Session(ended)))),
    );
    assert!(app.running_session(running.id).is_none());
    assert!(app.games.iter().all(|g| g.running.is_none()));
}

#[test]
fn palette_ranks_games_and_commands_and_closes_on_escape() {
    let mut app = App::new(Mode::Grid);
    let _ = update(
        &mut app,
        Message::Games(Ok(vec![
            game("Hades II", None),
            game("Hollow Knight", None),
        ])),
    );
    let _ = update(&mut app, Message::PaletteOpen);
    assert!(app.palette.open);
    let _ = update(&mut app, Message::PaletteQuery("hollow".into()));
    let first = app.palette.results[0];
    assert_eq!(app.palette_items[first].label, "Hollow Knight");
    let _ = update(&mut app, Message::PaletteQuery("health".into()));
    assert_eq!(
        app.palette_items[app.palette.results[0]].label,
        "Go to System health"
    );
    let esc = iced::keyboard::Event::KeyPressed {
        key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
        modified_key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
        physical_key: iced::keyboard::key::Physical::Unidentified(
            iced::keyboard::key::NativeCode::Unidentified,
        ),
        location: iced::keyboard::Location::Standard,
        modifiers: iced::keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    };
    let _ = update(&mut app, Message::Key(esc));
    assert!(!app.palette.open);
}

#[test]
fn install_prompts_reach_the_wizard_and_finish() {
    use sable_ipc::{InstallPrompt, PromptKind};
    use sable_ui::panels::{WizardKind, WizardMsg};
    let mut app = App::new(Mode::Grid);
    let _ = update(&mut app, Message::Wizard(WizardMsg::Open));
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Choose(WizardKind::InstallFile)),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Started(Ok("install-1".into()))),
    );
    assert_eq!(app.wizard.progress.as_deref(), Some("Starting"));

    let other = InstallPrompt {
        task_id: "install-2".into(),
        prompt_id: "p0".into(),
        message: "x".into(),
        kind: PromptKind::File,
    };
    let _ = update(
        &mut app,
        Message::Link(Link::Event(Box::new(Event::InstallPrompt(other)))),
    );
    assert!(app.wizard.prompt.is_none());

    let prompt = InstallPrompt {
        task_id: "install-1".into(),
        prompt_id: "p1".into(),
        message: "Choose the game language".into(),
        kind: PromptKind::Choice {
            options: vec![
                ("en".into(), "English".into()),
                ("de".into(), "Deutsch".into()),
            ],
            preselect: Some("de".into()),
        },
    };
    let _ = update(
        &mut app,
        Message::Link(Link::Event(Box::new(Event::InstallPrompt(prompt)))),
    );
    assert_eq!(
        app.wizard.prompt.as_ref().map(|p| p.prompt_id.as_str()),
        Some("p1")
    );
    assert_eq!(
        app.wizard.answer, "de",
        "preselected option is the default answer"
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::AnswerText("en".into())),
    );
    assert_eq!(app.wizard.answer, "en");

    let _ = update(
        &mut app,
        Message::Link(Link::Event(Box::new(Event::InstallDone {
            task_id: "install-1".into(),
            game: Some("tux-demo".into()),
            error: None,
        }))),
    );
    assert_eq!(app.wizard.done.as_deref(), Some("tux-demo"));
    assert!(app.wizard.prompt.is_none());
}

#[test]
fn inspector_edits_sandbox_and_resets_the_game_layer() {
    use sable_core::config::SandboxSpec;
    use sable_core::{ConfigPatch, resolve_config};
    use sable_ui::inspector::{Edit, Switch};
    use sable_ui::panels::{InspectorField, InspectorMsg, Loaded};
    let mut app = App::new(Mode::Grid);
    let runner = ConfigPatch {
        esync: Some(false),
        ..ConfigPatch::default()
    };
    let resolved = resolve_config(
        &ConfigPatch::builtin_defaults(),
        None,
        Some(&runner),
        None,
        None,
    );
    let shown = detail("Shown");
    let game = shown.game.id;
    let _ = update(&mut app, Message::Detail(Ok(Box::new(shown))));
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Loaded(Ok(Box::new(Loaded {
            game,
            patch: None,
            resolved: Box::new(resolved),
            runtimes: vec![],
            gpus: vec![],
        })))),
    );
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Edit(Edit::Switch(Switch::Esync, true))),
    );
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::EnvKey("PROTON_LOG".into())),
    );
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::EnvValue("1".into())),
    );
    let _ = update(&mut app, Message::Inspector(InspectorMsg::EnvAdd));
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Edit(Edit::SandboxToggle {
            toggle: SandboxToggle::Enabled,
            value: true,
            base: SandboxSpec::default(),
        })),
    );
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Field(
            InspectorField::SandboxHome,
            "/tmp/sb-home".into(),
        )),
    );
    let _ = update(&mut app, Message::Inspector(InspectorMsg::SandboxHomeSave));
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Field(
            InspectorField::SandboxRo,
            "/opt/mods".into(),
        )),
    );
    let _ = update(&mut app, Message::Inspector(InspectorMsg::SandboxBindsSave));
    assert_eq!(app.inspector.patch.esync, Some(true));
    assert!(app.inspector.patch.env.contains_key("PROTON_LOG"));
    assert!(app.inspector.patch.sandbox.as_ref().unwrap().enabled);
    assert_eq!(
        app.inspector.patch.sandbox.as_ref().unwrap().extra_ro_binds,
        vec![camino::Utf8PathBuf::from("/opt/mods")]
    );
    assert_eq!(
        app.inspector
            .patch
            .sandbox_home
            .as_ref()
            .map(|p| p.as_str()),
        Some("/tmp/sb-home")
    );
    assert!(app.inspector.env_key.is_empty());

    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Reset("esync".into())),
    );
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Reset("env.PROTON_LOG".into())),
    );
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Reset("sandbox".into())),
    );
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Reset("sandbox_home".into())),
    );
    assert!(app.inspector.patch.is_empty());
}

#[test]
fn deck_mode_navigates_the_grid_and_scopes_with_keys_and_controller() {
    use sable_ui::focus::Zone;
    use sable_ui::gamepad::Pad;
    let mut app = App::new(Mode::Deck);
    app.window = iced::Size::new(1280.0, 800.0);
    let games: Vec<GameSummary> = (0..12).map(|i| game(&format!("Game {i}"), None)).collect();
    let _ = update(&mut app, Message::Games(Ok(games)));
    let cols = sable_ui::app::layout(&app).columns;
    assert!(cols >= 2);
    let key = |named| iced::keyboard::Event::KeyPressed {
        key: iced::keyboard::Key::Named(named),
        modified_key: iced::keyboard::Key::Named(named),
        physical_key: iced::keyboard::key::Physical::Unidentified(
            iced::keyboard::key::NativeCode::Unidentified,
        ),
        location: iced::keyboard::Location::Standard,
        modifiers: iced::keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    };
    use iced::keyboard::key::Named;
    let _ = update(&mut app, Message::Key(key(Named::ArrowRight)));
    assert_eq!(app.zone, Zone::Grid(1));
    assert_eq!(app.focus, 1);
    let _ = update(&mut app, Message::Pad(Pad::Down));
    assert_eq!(app.zone, Zone::Grid(1 + cols));
    assert_eq!(app.focus, 1 + cols);
    let _ = update(&mut app, Message::Pad(Pad::Up));
    assert_eq!(app.zone, Zone::Grid(1));
    let _ = update(&mut app, Message::Pad(Pad::Up));
    assert_eq!(app.zone, Zone::Scope(0));
    let _ = update(&mut app, Message::Pad(Pad::Right));
    assert_eq!(app.zone, Zone::Scope(1));
    let _ = update(&mut app, Message::Pad(Pad::Down));
    assert_eq!(app.zone, Zone::Grid(0));

    // LB / RB cycle Deck scope pills.
    let _ = update(&mut app, Message::Pad(Pad::NextTab));
    assert_eq!(app.zone, Zone::Scope(1));
    assert_eq!(app.filter, Filter::Scope(Scope::Installed));
    let _ = update(&mut app, Message::Pad(Pad::PrevTab));
    assert_eq!(app.zone, Zone::Scope(0));
    assert_eq!(app.filter, Filter::Scope(Scope::All));

    // The guide button leaves deck mode; any other button returns to it.
    let _ = update(&mut app, Message::Pad(Pad::Guide));
    assert_eq!(app.mode, Mode::Grid);
    let _ = update(&mut app, Message::Pad(Pad::Confirm));
    assert_eq!(app.mode, Mode::Deck);
}

#[test]
fn removing_open_game_closes_detail_without_error() {
    let mut app = App::new(Mode::Grid);
    let target = game("Hades", None);
    let other = game("Celeste", None);
    let detail = sable_ipc::GameDetail {
        game: sable_core::Game {
            id: target.id,
            ..sable_core::Game::new("Hades", sable_core::RunnerKind::LinuxNative, "linux", 0)
        },
        targets: vec![],
        media: vec![],
        categories: vec![],
        sources: vec![],
        sessions: vec![],
        snapshots: vec![],
        metadata: None,
        achievements: vec![],
    };
    let _ = update(
        &mut app,
        Message::Games(Ok(vec![target.clone(), other.clone()])),
    );
    let _ = update(&mut app, Message::Detail(Ok(Box::new(detail))));
    app.inspector.open = true;
    assert!(app.detail.is_some());

    let _ = update(&mut app, Message::Games(Ok(vec![other])));
    assert!(app.detail.is_none());
    assert!(!app.inspector.open);
    assert!(app.notice.is_none());
}

#[test]
fn palette_results_follow_a_library_refresh() {
    let mut app = App::new(Mode::Grid);
    let (hades, hollow) = (game("Hades II", None), game("Hollow Knight", None));
    let _ = update(
        &mut app,
        Message::Games(Ok(vec![hades.clone(), hollow.clone()])),
    );
    let _ = update(&mut app, Message::PaletteOpen);
    let _ = update(&mut app, Message::PaletteQuery("h".into()));
    let at = app
        .palette
        .results
        .iter()
        .position(|&i| app.palette_items[i].label == "Hollow Knight")
        .unwrap();
    app.palette.selected = at;

    let _ = update(
        &mut app,
        Message::Games(Ok(vec![game("Celeste", None), hades, hollow])),
    );
    let selected = app.palette.results[app.palette.selected];
    assert_eq!(app.palette_items[selected].label, "Hollow Knight");

    let _ = update(&mut app, Message::Games(Ok(vec![])));
    assert!(
        app.palette
            .results
            .iter()
            .all(|&i| i < app.palette_items.len())
    );
}

#[test]
fn inspector_layer_stays_with_its_game() {
    use sable_core::{ConfigPatch, resolve_config};
    use sable_ui::inspector::{Edit, Switch};
    use sable_ui::panels::{InspectorMsg, Loaded};
    let mut app = App::new(Mode::Grid);
    let (alpha, beta) = (detail("Alpha"), detail("Beta"));
    let alpha_id = alpha.game.id;
    let alpha_layer = ConfigPatch {
        prefix_path: Some("/games/alpha/prefix".into()),
        ..ConfigPatch::default()
    };
    let loaded = |game| {
        Message::Inspector(InspectorMsg::Loaded(Ok(Box::new(Loaded {
            game,
            patch: Some(alpha_layer.clone()),
            resolved: Box::new(resolve_config(
                &ConfigPatch::builtin_defaults(),
                None,
                None,
                Some(&alpha_layer),
                None,
            )),
            runtimes: vec![],
            gpus: vec![],
        }))))
    };
    let _ = update(&mut app, Message::Detail(Ok(Box::new(alpha))));
    let _ = update(&mut app, Message::Inspector(InspectorMsg::Open));
    let _ = update(&mut app, loaded(alpha_id));
    assert!(app.inspector.patch.prefix_path.is_some());

    let _ = update(&mut app, Message::Detail(Ok(Box::new(beta))));
    let _ = update(&mut app, loaded(alpha_id));
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Edit(Edit::Switch(Switch::Esync, true))),
    );
    assert!(app.inspector.patch.prefix_path.is_none());
    assert!(app.inspector.patch.is_empty());
}

fn install_prompt(task: &str) -> Message {
    Message::Link(Link::Event(Box::new(Event::InstallPrompt(
        sable_ipc::InstallPrompt {
            task_id: task.into(),
            prompt_id: "p1".into(),
            message: "Insert disc 2".into(),
            kind: sable_ipc::PromptKind::File,
        },
    ))))
}

fn start_install(app: &mut App) {
    use sable_ui::panels::{WizardKind, WizardMsg};
    let _ = update(app, Message::Wizard(WizardMsg::Open));
    let _ = update(
        app,
        Message::Wizard(WizardMsg::Choose(WizardKind::InstallFile)),
    );
    let _ = update(
        app,
        Message::Wizard(WizardMsg::Started(Ok("install-1".into()))),
    );
}

#[test]
fn reopening_the_wizard_keeps_a_running_install() {
    use sable_ui::panels::WizardMsg;
    let mut app = App::new(Mode::Grid);
    start_install(&mut app);
    let _ = update(&mut app, Message::Wizard(WizardMsg::Close));
    assert!(!app.wizard.open);
    assert_eq!(app.wizard.task.as_deref(), Some("install-1"));
    assert!(app.wizard.progress.is_some());
    let _ = update(&mut app, Message::Wizard(WizardMsg::Open));
    assert!(app.wizard.open);
    assert_eq!(app.wizard.task.as_deref(), Some("install-1"));
    let _ = update(&mut app, install_prompt("install-1"));
    assert!(app.wizard.prompt.is_some());
    let _ = update(&mut app, Message::Wizard(WizardMsg::Cancel));
    assert!(!app.wizard.open);
    assert!(app.wizard.prompt.is_none());
}

#[test]
fn browsing_in_a_prompt_fills_its_answer() {
    use sable_ui::panels::WizardMsg;
    let mut app = App::new(Mode::Grid);
    start_install(&mut app);
    let _ = update(&mut app, install_prompt("install-1"));
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Picked(Some("/media/disc2.iso".into()))),
    );
    assert_eq!(app.wizard.answer, "/media/disc2.iso");
    assert!(app.wizard.path.is_empty());
}

#[test]
fn deck_focus_only_reaches_switches_on_the_shown_tab() {
    use iced::keyboard::key::Named;
    use sable_core::{ConfigPatch, resolve_config};
    use sable_ui::focus::Zone;
    use sable_ui::inspector::Tab;
    use sable_ui::panels::{InspectorMsg, Loaded};
    let key = |named| {
        Message::Key(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(named),
            modified_key: iced::keyboard::Key::Named(named),
            physical_key: iced::keyboard::key::Physical::Unidentified(
                iced::keyboard::key::NativeCode::Unidentified,
            ),
            location: iced::keyboard::Location::Standard,
            modifiers: iced::keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        })
    };
    let mut app = App::new(Mode::Deck);
    let shown = detail("Alpha");
    let game = shown.game.id;
    let _ = update(&mut app, Message::Detail(Ok(Box::new(shown))));
    let _ = update(&mut app, Message::Inspector(InspectorMsg::Open));
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Loaded(Ok(Box::new(Loaded {
            game,
            patch: None,
            resolved: Box::new(resolve_config(
                &ConfigPatch::builtin_defaults(),
                None,
                None,
                None,
                None,
            )),
            runtimes: vec![],
            gpus: vec![],
        })))),
    );
    assert_eq!(app.inspector.tab, Tab::Launch);
    let _ = update(&mut app, key(Named::ArrowRight));
    let _ = update(&mut app, key(Named::ArrowRight));
    for _ in 0..10 {
        let _ = update(&mut app, key(Named::ArrowDown));
    }
    assert_eq!(app.zone, Zone::Inspector(Tab::Launch.switches().len() - 1));
    for _ in 0..2 {
        let _ = update(&mut app, key(Named::ArrowUp));
    }
    let _ = update(&mut app, key(Named::Enter));
    assert_eq!(app.inspector.patch.wine_wayland, None);
    assert_eq!(app.inspector.patch.hdr, None);
    assert!(app.inspector.patch.ntsync.is_some());
}

#[test]
fn the_logs_tab_shows_the_latest_game_session() {
    use sable_core::records::SessionKind;
    let mut app = App::new(Mode::Grid);
    let summary = game("Alpha", None);
    let mut shown = detail("Alpha");
    shown.game.id = summary.id;
    let mut tool = session(&summary, 2_000);
    tool.kind = SessionKind::Tool("winecfg".into());
    let played = session(&summary, 1_000);
    shown.sessions = vec![tool, played.clone()];
    let _ = update(&mut app, Message::Detail(Ok(Box::new(shown))));
    assert_eq!(app.log_session().map(|s| s.id), Some(played.id));
}

#[test]
fn sections_search_sort_and_continue_playing_update_cleanly() {
    let mut app = App::new(Mode::Grid);
    let mut a = game("Elden Ring", None);
    a.playtime_seconds = 10_000;
    a.last_played_at = Some(500);
    let mut b = game("Balatro", None);
    b.playtime_seconds = 36_000;
    b.last_played_at = Some(1_000);
    let mut c = game("Uninstalled Game", None);
    c.install_state = InstallState::Uninstalled;
    c.last_played_at = Some(2_000);

    let _ = update(&mut app, Message::Games(Ok(vec![a, b, c])));
    assert_eq!(app.continue_playing.len(), 2);
    assert_eq!(app.games[app.continue_playing[0]].title, "Balatro");

    let _ = update(&mut app, Message::Sort(Sort::Playtime));
    assert_eq!(app.games[app.visible[0]].title, "Balatro");
    let _ = update(&mut app, Message::Sort(Sort::Name));
    assert_eq!(app.games[app.visible[0]].title, "Balatro");

    let _ = update(&mut app, Message::Query("elden".into()));
    assert_eq!(app.visible.len(), 1);
    assert_eq!(app.games[app.visible[0]].title, "Elden Ring");
    let _ = update(&mut app, Message::ClearQuery);
    assert_eq!(app.visible.len(), 3);

    let _ = update(&mut app, Message::Section(Section::Stores));
    assert_eq!(app.section, Section::Stores);
    assert!(app.detail.is_none());
}

#[test]
fn artwork_picker_filters_stale_results_and_closes_on_apply() {
    use sable_ui::panels::ArtworkMsg;
    let mut app = App::new(Mode::Grid);
    let shown = detail("Cyberpunk 2077");
    let gid = shown.game.id;
    let _ = update(&mut app, Message::Detail(Ok(Box::new(shown))));
    let _ = update(&mut app, Message::Artwork(ArtworkMsg::Open));
    assert!(app.artwork.open);
    assert_eq!(app.artwork.query, "Cyberpunk 2077");
    assert_eq!(app.artwork.kind, MediaKind::Cover);

    let cand = ArtworkCandidate {
        url: "https://example.invalid/cover.png".into(),
        thumb_url: "https://example.invalid/thumb.png".into(),
        thumb_path: None,
        source: "steamgriddb".into(),
        title: "Cyberpunk 2077".into(),
        width: Some(600),
        height: Some(900),
    };
    let seq = app.artwork.search_seq;
    // Result for a different kind is ignored.
    let _ = update(
        &mut app,
        Message::Artwork(ArtworkMsg::Results(
            gid,
            MediaKind::HeroBanner,
            seq,
            Ok(vec![cand.clone()]),
        )),
    );
    assert!(app.artwork.candidates.is_empty());

    // Matching result populates candidates.
    let _ = update(
        &mut app,
        Message::Artwork(ArtworkMsg::Results(
            gid,
            MediaKind::Cover,
            seq,
            Ok(vec![cand]),
        )),
    );
    assert_eq!(app.artwork.candidates.len(), 1);

    let slug = app.artwork.game_slug.clone();
    let _ = update(
        &mut app,
        Message::Artwork(ArtworkMsg::Applied(gid, slug, Ok(()))),
    );
    assert!(!app.artwork.open);
}

#[test]
fn achievements_tab_and_management_data_update_state() {
    let mut app = App::new(Mode::Grid);
    let mut shown = detail("Hades II");
    shown.achievements = vec![
        Achievement {
            game_id: shown.game.id,
            provider: "steam".into(),
            external_id: "a1".into(),
            name: "First Boon".into(),
            description: Some("Receive an Olympian boon".into()),
            icon_url: None,
            unlocked: true,
            unlocked_at: Some(1_700_000_000),
            rarity_percent: Some(82.5),
            hidden: false,
        },
        Achievement {
            game_id: shown.game.id,
            provider: "steam".into(),
            external_id: "a2".into(),
            name: "Secret Ending".into(),
            description: None,
            icon_url: None,
            unlocked: false,
            unlocked_at: None,
            rarity_percent: Some(4.2),
            hidden: true,
        },
    ];
    let _ = update(&mut app, Message::Detail(Ok(Box::new(shown))));
    let _ = update(&mut app, Message::Tab(DetailTab::Achievements));
    assert_eq!(app.tab, DetailTab::Achievements);
    let _ = update(
        &mut app,
        Message::AchievementFilter(AchievementFilter::Unlocked),
    );
    assert_eq!(app.achievement_filter, AchievementFilter::Unlocked);

    let _ = update(
        &mut app,
        Message::ServicesLoaded(Ok(vec![ServiceStatus {
            id: "gog".into(),
            name: "GOG".into(),
            kind: ServiceKind::Store,
            connected: false,
            detail: None,
            login_url: Some("https://auth.gog.com/example".into()),
            hint: "Paste the code from the redirect URL".into(),
        }])),
    );
    assert_eq!(app.services.len(), 1);
    let _ = update(&mut app, Message::ServiceLoginOpen("gog".into()));
    let _ = update(&mut app, Message::ServiceLoginInput("abc123".into()));
    assert_eq!(app.service_auth_open.as_deref(), Some("gog"));
    assert_eq!(app.service_auth_input, "abc123");
    let _ = update(&mut app, Message::ServiceLoginCancel);
    assert!(app.service_auth_open.is_none());

    let _ = update(
        &mut app,
        Message::RuntimesLoaded(Ok((
            vec![RuntimeSummary {
                id: "ge-proton:GE-Proton10-1".into(),
                kind: "ge-proton".into(),
                name: "GE-Proton10-1".into(),
                path: "/opt/ge-proton".into(),
                managed: true,
            }],
            vec![EmulatorSummary {
                id: "dolphin".into(),
                display_name: "Dolphin".into(),
                platforms: vec!["gc_wii".into()],
                rom_extensions: vec!["iso".into()],
                installed: Some("/usr/bin/dolphin-emu".into()),
                options: vec![],
            }],
        ))),
    );
    assert_eq!(app.runtimes.len(), 1);
    assert_eq!(app.emulators.len(), 1);

    let _ = update(
        &mut app,
        Message::DoctorLoaded(Ok(DoctorReport {
            checks: vec![DoctorCheck {
                id: "bwrap".into(),
                title: "Bubblewrap sandbox".into(),
                status: CheckStatus::Pass,
                detail: "bwrap 0.11.0 available".into(),
                hint: None,
            }],
        })),
    );
    assert_eq!(app.doctor.as_ref().unwrap().checks.len(), 1);

    let _ = update(
        &mut app,
        Message::GlobalLoaded(Ok(Box::new((None, vec![])))),
    );
    assert!(app.global_settings.loaded);
    let _ = update(
        &mut app,
        Message::GlobalEdit(GlobalEdit::SandboxToggle(SandboxToggle::Enabled, true)),
    );
    assert!(app.global_settings.patch.sandbox.as_ref().unwrap().enabled);
}

fn dummy_client() -> (
    std::sync::Arc<sable_ipc::client::Client>,
    tokio::runtime::Runtime,
    std::path::PathBuf,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let sock = std::env::temp_dir().join(format!(
        "sable-ui-test-{}-{}.sock",
        std::process::id(),
        GameId::new()
    ));
    let _ = std::fs::remove_file(&sock);
    let utf8 = camino::Utf8PathBuf::from_path_buf(sock.clone()).unwrap();
    let client = rt.block_on(async {
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let _accept = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        sable_ipc::client::Client::connect(&utf8).await.unwrap()
    });
    (std::sync::Arc::new(client), rt, sock)
}

#[test]
fn service_sync_and_store_install_handle_responses_and_notices() {
    use sable_ipc::ImportSummary;
    let mut app = App::new(Mode::Grid);
    let (client, _rt, sock) = dummy_client();
    app.client = Some(client);

    let t = update(&mut app, Message::StoreInstall("witcher-3".into()));
    assert!(t.units() > 0);
    let _ = update(&mut app, Message::Done(Ok("Store install started".into())));
    assert_eq!(app.notice, Some(("Store install started".into(), false)));

    let t = update(&mut app, Message::ServiceSync("gog".into()));
    assert!(t.units() > 0);
    let t = update(
        &mut app,
        Message::ServiceSynced(Ok(ImportSummary {
            added: vec!["a".into(), "b".into()],
            updated: 3,
            unchanged: 0,
            warnings: vec![],
        })),
    );
    assert!(t.units() > 0);
    assert_eq!(
        app.notice,
        Some(("Synced: 2 added, 3 updated".into(), false))
    );

    let _ = update(
        &mut app,
        Message::ServiceSynced(Err("store offline".into())),
    );
    assert_eq!(app.notice, Some(("store offline".into(), true)));
    let _ = std::fs::remove_file(sock);
}

#[test]
fn wizard_import_clears_progress_closes_on_success_and_reports_errors() {
    use sable_ipc::{ImportSource, ImportSummary};
    use sable_ui::panels::{WizardKind, WizardMsg};
    let mut app = App::new(Mode::Grid);
    let (client, _rt, sock) = dummy_client();
    app.client = Some(client);

    let _ = update(&mut app, Message::Wizard(WizardMsg::Open));
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Choose(WizardKind::Import)),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Import(ImportSource::Steam)),
    );
    assert_eq!(app.wizard.progress.as_deref(), Some("Importing"));

    let first_token = app.wizard.import_token;
    assert!(first_token.is_some());
    let _ = update(
        &mut app,
        Message::Imported(first_token, Err("steam not found".into())),
    );
    assert!(app.wizard.progress.is_none());
    assert!(app.wizard.open);
    assert_eq!(app.wizard.error.as_deref(), Some("steam not found"));

    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Import(ImportSource::Lutris)),
    );
    assert_eq!(app.wizard.progress.as_deref(), Some("Importing"));
    assert!(app.wizard.error.is_none());
    let second_token = app.wizard.import_token;
    assert_ne!(second_token, first_token);

    let _ = update(
        &mut app,
        Message::Imported(
            second_token,
            Ok(ImportSummary {
                added: vec!["hades".into()],
                updated: 1,
                unchanged: 0,
                warnings: vec![],
            }),
        ),
    );
    assert!(app.wizard.progress.is_none());
    assert!(!app.wizard.open);
    assert!(app.wizard.error.is_none());
    assert_eq!(
        app.notice,
        Some(("Imported: 1 added, 1 updated".into(), false))
    );
    let _ = std::fs::remove_file(sock);
}

#[test]
fn wine_tool_sessions_do_not_mutate_game_running_state() {
    use sable_core::records::SessionKind;
    let mut app = App::new(Mode::Grid);
    let g = game("Witcher", None);
    let _ = update(&mut app, Message::Games(Ok(vec![g.clone()])));

    let mut tool = session(&g, 1_000);
    tool.kind = SessionKind::Tool("winecfg".into());
    let _ = update(
        &mut app,
        Message::Link(Link::Event(Box::new(Event::Session(tool.clone())))),
    );
    assert!(app.games[0].running.is_none());
    assert!(app.running_session(g.id).is_none());
    assert!(app.sessions.contains_key(&tool.id));

    let play = session(&g, 1_050);
    let _ = update(
        &mut app,
        Message::Link(Link::Event(Box::new(Event::Session(play.clone())))),
    );
    assert_eq!(app.games[0].running, Some(SessionState::Running));

    tool.state = SessionState::Exited;
    let _ = update(
        &mut app,
        Message::Link(Link::Event(Box::new(Event::Session(tool)))),
    );
    assert_eq!(app.games[0].running, Some(SessionState::Running));
}

#[test]
fn filter_closes_open_inspector_and_artwork_and_resets_scroll() {
    use sable_ui::panels::{ArtworkMsg, InspectorMsg};
    let mut app = App::new(Mode::Grid);
    let shown = detail("Hollow Knight");
    let _ = update(&mut app, Message::Detail(Ok(Box::new(shown))));
    let _ = update(&mut app, Message::Inspector(InspectorMsg::Open));
    let _ = update(&mut app, Message::Artwork(ArtworkMsg::Open));
    app.grid_offset = 420.0;
    assert!(app.inspector.open);
    assert!(app.artwork.open);

    let _ = update(&mut app, Message::Filter(Filter::Scope(Scope::Installed)));
    assert!(app.detail.is_none());
    assert!(!app.inspector.open);
    assert!(!app.artwork.open);
    assert_eq!(app.grid_offset, 0.0);

    app.grid_offset = 300.0;
    let _ = update(&mut app, Message::Sort(Sort::Name));
    assert_eq!(app.grid_offset, 0.0);
}

#[test]
fn global_settings_ignores_config_mutations_until_loaded() {
    let mut app = App::new(Mode::Grid);
    assert!(!app.global_settings.loaded);

    let _ = update(
        &mut app,
        Message::GlobalEdit(GlobalEdit::Runtime(Some("ge-proton:10".into()))),
    );
    let _ = update(&mut app, Message::GlobalEdit(GlobalEdit::GameMode(true)));
    let _ = update(&mut app, Message::GlobalEdit(GlobalEdit::MangoHud(true)));
    let _ = update(
        &mut app,
        Message::GlobalEdit(GlobalEdit::InhibitSleep(false)),
    );
    let _ = update(
        &mut app,
        Message::GlobalEdit(GlobalEdit::SandboxToggle(SandboxToggle::Enabled, true)),
    );
    let _ = update(
        &mut app,
        Message::GlobalEdit(GlobalEdit::SandboxHomeField("/tmp/ignored".into())),
    );
    let _ = update(&mut app, Message::GlobalEdit(GlobalEdit::SandboxHomeSave));
    assert!(app.global_settings.patch.is_empty());
    assert!(app.global_settings.sandbox_home.is_empty());

    let _ = update(
        &mut app,
        Message::GlobalLoaded(Ok(Box::new((None, vec![])))),
    );
    assert!(app.global_settings.loaded);
    let _ = update(&mut app, Message::GlobalEdit(GlobalEdit::GameMode(true)));
    assert_eq!(app.global_settings.patch.gamemode, Some(true));
}

#[test]
fn reset_sandbox_syncs_bind_fields_after_saved_resolved_arrives() {
    use sable_core::config::SandboxSpec;
    use sable_core::{ConfigPatch, resolve_config};
    use sable_ui::panels::{InspectorMsg, Loaded};

    let mut app = App::new(Mode::Grid);
    let global = ConfigPatch {
        sandbox: Some(SandboxSpec {
            enabled: false,
            extra_ro_binds: vec!["/global/ro".into()],
            extra_rw_binds: vec!["/global/rw".into()],
            ..SandboxSpec::default()
        }),
        ..ConfigPatch::default()
    };
    let game_patch = ConfigPatch {
        sandbox: Some(SandboxSpec {
            enabled: true,
            extra_ro_binds: vec!["/game/ro".into()],
            extra_rw_binds: vec!["/game/rw".into()],
            ..SandboxSpec::default()
        }),
        sandbox_home: Some("/game/sb".into()),
        ..ConfigPatch::default()
    };
    let resolved_with_game = resolve_config(
        &ConfigPatch::builtin_defaults(),
        Some(&global),
        None,
        Some(&game_patch),
        None,
    );
    let resolved_inherited = resolve_config(
        &ConfigPatch::builtin_defaults(),
        Some(&global),
        None,
        None,
        None,
    );

    let shown = detail("Shown");
    let gid = shown.game.id;
    let _ = update(&mut app, Message::Detail(Ok(Box::new(shown))));
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Loaded(Ok(Box::new(Loaded {
            game: gid,
            patch: Some(game_patch),
            resolved: Box::new(resolved_with_game),
            runtimes: vec![],
            gpus: vec![],
        })))),
    );
    assert_eq!(app.inspector.sandbox_ro, "/game/ro");
    assert_eq!(app.inspector.sandbox_rw, "/game/rw");
    assert_eq!(app.inspector.sandbox_home, "/game/sb");

    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Reset("sandbox".into())),
    );
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Reset("sandbox_home".into())),
    );
    assert!(app.inspector.patch.is_empty());
    assert_eq!(app.inspector.sandbox_ro, "/game/ro");

    let seq = app.inspector.save_seq;
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Saved(
            gid,
            seq,
            Ok(Box::new(resolved_inherited)),
        )),
    );
    assert_eq!(app.inspector.sandbox_ro, "/global/ro");
    assert_eq!(app.inspector.sandbox_rw, "/global/rw");
    assert_eq!(app.inspector.sandbox_home, "");
}

#[test]
fn deck_mode_triggers_store_install_for_uninstalled_store_games_and_guards_modals() {
    use iced::keyboard::key::Named;
    use sable_core::records::GameSource;
    use sable_core::{ConfigPatch, resolve_config};
    use sable_ui::focus::Zone;
    use sable_ui::gamepad::Pad;
    use sable_ui::inspector::Tab;
    use sable_ui::panels::{InspectorMsg, Loaded, WizardMsg};

    let mut app = App::new(Mode::Deck);
    let (client, _rt, sock) = dummy_client();
    app.client = Some(client);

    let mut store_uninstalled = game("Store Uninstalled", None);
    store_uninstalled.install_state = InstallState::Uninstalled;
    store_uninstalled.providers = vec!["gog".into()];

    let mut local_uninstalled = game("Local Uninstalled", None);
    local_uninstalled.install_state = InstallState::Uninstalled;
    local_uninstalled.providers = vec![];

    let _ = update(
        &mut app,
        Message::Games(Ok(vec![store_uninstalled.clone(), local_uninstalled])),
    );

    // Inspect on uninstalled store game dispatches StoreInstall task.
    app.focus = app
        .visible
        .iter()
        .position(|&i| app.games[i].id == store_uninstalled.id)
        .unwrap();
    let task = update(&mut app, Message::Pad(Pad::Inspect));
    assert!(task.units() > 0);

    // Inspect on uninstalled game without store providers does nothing.
    app.focus = app
        .visible
        .iter()
        .position(|&i| app.games[i].id != store_uninstalled.id)
        .unwrap();
    let task = update(&mut app, Message::Pad(Pad::Inspect));
    assert_eq!(task.units(), 0);

    // Detail Zone::Play triggers StoreInstall for uninstalled store game.
    let mut d = detail("Store Uninstalled");
    d.game.id = store_uninstalled.id;
    d.game.slug = store_uninstalled.slug.clone();
    d.game.install_state = InstallState::Uninstalled;
    d.sources.push(GameSource {
        id: sable_core::SourceId::new(),
        game_id: d.game.id,
        provider: "gog".into(),
        external_id: "123".into(),
        metadata: Default::default(),
    });
    let gid = d.game.id;
    let _ = update(&mut app, Message::Detail(Ok(Box::new(d))));
    app.zone = Zone::Play;
    let enter = iced::keyboard::Event::KeyPressed {
        key: iced::keyboard::Key::Named(Named::Enter),
        modified_key: iced::keyboard::Key::Named(Named::Enter),
        physical_key: iced::keyboard::key::Physical::Unidentified(
            iced::keyboard::key::NativeCode::Unidentified,
        ),
        location: iced::keyboard::Location::Standard,
        modifiers: iced::keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    };
    let task = update(&mut app, Message::Key(enter));
    assert!(task.units() > 0);

    // Open wizard modal: Deck pad/key navigation must not leak behind it, Back closes it.
    let _ = update(&mut app, Message::Wizard(WizardMsg::Open));
    assert!(app.wizard.open);
    let _ = update(&mut app, Message::Pad(Pad::Right));
    assert_eq!(app.zone, Zone::Play);
    let _ = update(&mut app, Message::Pad(Pad::Back));
    assert!(!app.wizard.open);
    assert!(app.detail.is_some());

    // Sandbox tab switches are reachable and toggleable in Deck mode.
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::OpenTab(Tab::Sandbox)),
    );
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Loaded(Ok(Box::new(Loaded {
            game: gid,
            patch: None,
            resolved: Box::new(resolve_config(
                &ConfigPatch::builtin_defaults(),
                None,
                None,
                None,
                None,
            )),
            runtimes: vec![],
            gpus: vec![],
        })))),
    );
    app.zone = Zone::Inspector(0);
    let _ = update(&mut app, Message::Pad(Pad::Confirm));
    assert!(app.inspector.patch.sandbox.as_ref().unwrap().enabled);

    let _ = std::fs::remove_file(sock);
}

#[test]
fn ui_bugfix_regressions() {
    use sable_core::records::GameSource;
    use sable_core::{ConfigPatch, resolve_config};
    use sable_ui::focus::Zone;
    use sable_ui::gamepad::{Family, Pad};
    use sable_ui::panels::{ArtworkMsg, InspectorField, InspectorMsg, Loaded};

    let mut app = App::new(Mode::Deck);
    let (client, _rt, sock) = dummy_client();
    app.client = Some(client);

    let mut steam_uninstalled = game("Steam Only", None);
    steam_uninstalled.install_state = InstallState::Uninstalled;
    steam_uninstalled.providers = vec!["steam".into()];
    let mut ra_only = game("Retro Local", None);
    ra_only.install_state = InstallState::Uninstalled;
    ra_only.providers = vec!["retroachievements".into()];
    let mut gog_uninstalled = game("GOG Game", None);
    gog_uninstalled.install_state = InstallState::Uninstalled;
    gog_uninstalled.providers = vec!["gog".into()];

    let _ = update(
        &mut app,
        Message::Games(Ok(vec![
            steam_uninstalled.clone(),
            ra_only.clone(),
            gog_uninstalled.clone(),
        ])),
    );

    // Unfocused window ignores gamepad buttons except Pad::Connected.
    let _ = update(&mut app, Message::WindowFocused(false));
    let _ = update(&mut app, Message::Pad(Pad::Connected(Family::PlayStation)));
    assert_eq!(app.pad, Some(Family::PlayStation));
    let before_zone = app.zone;
    let _ = update(&mut app, Message::Pad(Pad::Right));
    assert_eq!(app.zone, before_zone);
    let _ = update(&mut app, Message::WindowFocused(true));

    // ResetFilters clears both filter and search query.
    let _ = update(&mut app, Message::Filter(Filter::Scope(Scope::Favorites)));
    let _ = update(&mut app, Message::Query("nonexistent".into()));
    assert!(app.visible.is_empty());
    let _ = update(&mut app, Message::ResetFilters);
    assert_eq!(app.filter, Filter::Scope(Scope::All));
    assert!(app.query.is_empty());
    assert_eq!(app.visible.len(), 3);

    // StoreInstall via gamepad Inspect is restricted to supported stores (gog/itch/epic/amazon).
    app.focus = app
        .visible
        .iter()
        .position(|&i| app.games[i].id == steam_uninstalled.id)
        .unwrap();
    assert_eq!(update(&mut app, Message::Pad(Pad::Inspect)).units(), 0);
    app.focus = app
        .visible
        .iter()
        .position(|&i| app.games[i].id == ra_only.id)
        .unwrap();
    assert_eq!(update(&mut app, Message::Pad(Pad::Inspect)).units(), 0);
    app.focus = app
        .visible
        .iter()
        .position(|&i| app.games[i].id == gog_uninstalled.id)
        .unwrap();
    assert!(update(&mut app, Message::Pad(Pad::Inspect)).units() > 0);

    // Opening detail, closing inspector resets Zone::Inspector, and dirty text fields survive Saved.
    let mut d = detail("Steam Only");
    d.game.id = steam_uninstalled.id;
    d.game.slug = steam_uninstalled.slug.clone();
    d.sources.push(GameSource {
        id: sable_core::SourceId::new(),
        game_id: d.game.id,
        provider: "steam".into(),
        external_id: "570".into(),
        metadata: Default::default(),
    });
    let gid = d.game.id;
    let _ = update(&mut app, Message::Detail(Ok(Box::new(d))));
    let resolved = resolve_config(&ConfigPatch::builtin_defaults(), None, None, None, None);
    let _ = update(&mut app, Message::Inspector(InspectorMsg::Open));
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Loaded(Ok(Box::new(Loaded {
            game: gid,
            patch: None,
            resolved: Box::new(resolved.clone()),
            runtimes: vec![],
            gpus: vec![],
        })))),
    );
    app.zone = Zone::Inspector(0);
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Field(
            InspectorField::Prefix,
            "/unsaved/prefix".into(),
        )),
    );
    let seq = app.inspector.save_seq;
    let _ = update(
        &mut app,
        Message::Inspector(InspectorMsg::Saved(gid, seq, Ok(Box::new(resolved)))),
    );
    assert_eq!(app.inspector.prefix, "/unsaved/prefix");

    let _ = update(&mut app, Message::Inspector(InspectorMsg::Close));
    assert!(!app.inspector.open);
    assert_eq!(app.zone, Zone::Inspect);

    // SyncAchievementsDone / RefreshMetadataDone do not hijack navigation after leaving detail.
    let _ = update(&mut app, Message::Back);
    assert!(app.detail.is_none());
    let t1 = update(
        &mut app,
        Message::SyncAchievementsDone(Some("steam-only".into()), Ok(())),
    );
    assert_eq!(t1.units(), 0);
    assert!(app.detail.is_none());
    let t2 = update(
        &mut app,
        Message::RefreshMetadataDone(Some("steam-only".into()), Ok(())),
    );
    assert_eq!(t2.units(), 0);
    assert!(app.detail.is_none());

    // Custom artwork query updates query and dispatches search.
    let mut d2 = detail("Steam Only");
    d2.sources.push(GameSource {
        id: sable_core::SourceId::new(),
        game_id: d2.game.id,
        provider: "steam".into(),
        external_id: "570".into(),
        metadata: Default::default(),
    });
    let _ = update(&mut app, Message::Detail(Ok(Box::new(d2))));
    let _ = update(&mut app, Message::Artwork(ArtworkMsg::Open));
    assert_eq!(app.artwork.steam_appid.as_deref(), Some("570"));
    let _ = update(
        &mut app,
        Message::Artwork(ArtworkMsg::Query("Different Game".into())),
    );
    let search_task = update(&mut app, Message::Artwork(ArtworkMsg::Search));
    assert!(search_task.units() > 0);

    let _ = std::fs::remove_file(sock);
}

#[test]
fn background_import_does_not_close_unrelated_add_game_wizard() {
    use sable_ipc::{ImportSource, ImportSummary};
    use sable_ui::panels::{WizardField, WizardKind, WizardMsg};

    let mut app = App::new(Mode::Grid);
    let (client, _rt, sock) = dummy_client();
    app.client = Some(client);

    // Trigger a background ImportAll from Stores, then open the Add Game wizard and fill it in.
    let _ = update(&mut app, Message::ImportAll);
    let _ = update(&mut app, Message::Wizard(WizardMsg::Open));
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Choose(WizardKind::AddLocal)),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Field(WizardField::Title, "My Local Game".into())),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Field(
            WizardField::Path,
            "/games/my-game/run.sh".into(),
        )),
    );

    // Background import completes (token = None): must NOT close or mutate the open wizard.
    let _ = update(
        &mut app,
        Message::Imported(
            None,
            Ok(ImportSummary {
                added: vec!["steam-game".into()],
                updated: 0,
                unchanged: 0,
                warnings: vec![],
            }),
        ),
    );
    assert!(app.wizard.open, "background import closed unrelated wizard");
    assert_eq!(app.wizard.kind, WizardKind::AddLocal);
    assert_eq!(app.wizard.title, "My Local Game");
    assert_eq!(app.wizard.path, "/games/my-game/run.sh");
    assert!(app.wizard.error.is_none());

    // Background import failure must NOT inject an error into the unrelated Add Game wizard.
    let _ = update(
        &mut app,
        Message::Imported(None, Err("heroic not installed".into())),
    );
    assert!(app.wizard.open);
    assert!(app.wizard.error.is_none());
    assert_eq!(app.notice, Some(("heroic not installed".into(), true)));

    // Starting a wizard import then switching away to AddLocal invalidates its token.
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Choose(WizardKind::Import)),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Import(ImportSource::Steam)),
    );
    let stale_token = app.wizard.import_token;
    assert!(stale_token.is_some());
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Choose(WizardKind::AddLocal)),
    );
    assert!(app.wizard.import_token.is_none());
    let _ = update(
        &mut app,
        Message::Imported(
            stale_token,
            Ok(ImportSummary {
                added: vec![],
                updated: 1,
                unchanged: 0,
                warnings: vec![],
            }),
        ),
    );
    assert!(app.wizard.open, "stale wizard import closed AddLocal step");
    let _ = std::fs::remove_file(sock);
}

#[test]
fn global_settings_saved_merges_external_cli_changes_and_preserves_unsaved_home() {
    use sable_core::ConfigPatch;
    use sable_ui::app::GlobalEdit;

    let mut app = App::new(Mode::Grid);
    let (client, _rt, sock) = dummy_client();
    app.client = Some(client);

    // Load initial global config with runtime A and sandbox_home /a.
    let initial = ConfigPatch {
        runtime_id: Some("wine-old".into()),
        sandbox_home: Some("/a".into()),
        ..ConfigPatch::default()
    };
    let _ = update(
        &mut app,
        Message::GlobalLoaded(Ok(Box::new((Some(initial), vec![])))),
    );
    assert_eq!(app.global_settings.sandbox_home, "/a");

    // User edits GameMode while typing an unsaved sandbox_home draft.
    let _ = update(
        &mut app,
        Message::GlobalEdit(GlobalEdit::SandboxHomeField("/draft".into())),
    );
    let task = update(&mut app, Message::GlobalEdit(GlobalEdit::GameMode(true)));
    assert!(task.units() > 0);

    // Daemon responds to PatchConfig with the merged server config (including CLI's runtime_id = wine-new).
    let merged = ConfigPatch {
        runtime_id: Some("wine-new".into()),
        gamemode: Some(true),
        sandbox_home: Some("/a".into()),
        ..ConfigPatch::default()
    };
    let _ = update(&mut app, Message::GlobalSaved(Ok(Some(Box::new(merged)))));
    assert_eq!(
        app.global_settings.patch.runtime_id.as_deref(),
        Some("wine-new")
    );
    assert_eq!(app.global_settings.patch.gamemode, Some(true));
    assert_eq!(app.global_settings.sandbox_home, "/draft");
    let _ = std::fs::remove_file(sock);
}

#[test]
fn library_changed_events_coalesce_while_games_refresh_is_in_flight() {
    let mut app = App::new(Mode::Grid);
    let (client, _rt, sock) = dummy_client();
    app.client = Some(client);

    // First LibraryChanged dispatches a list_games task.
    let first = update(
        &mut app,
        Message::Link(Link::Event(Box::new(Event::LibraryChanged { game: None }))),
    );
    assert!(first.units() > 0);

    // Subsequent events arriving while in flight coalesce into zero immediate tasks.
    for _ in 0..50 {
        let coalesced = update(
            &mut app,
            Message::Link(Link::Event(Box::new(Event::LibraryChanged { game: None }))),
        );
        assert_eq!(coalesced.units(), 0);
    }

    // Completing the first refresh schedules exactly one trailing refresh for the coalesced events.
    let trailing = update(&mut app, Message::Games(Ok(vec![game("Celeste", None)])));
    assert!(trailing.units() > 0);

    // Completing the trailing refresh with no new events schedules no further list_games call.
    let idle = update(&mut app, Message::Games(Ok(vec![game("Celeste", None)])));
    assert_eq!(idle.units(), 0);

    // DismissNotice clears an active notice.
    app.notice = Some(("wine missing".into(), true));
    let _ = update(&mut app, Message::DismissNotice);
    assert!(app.notice.is_none());
    let _ = std::fs::remove_file(sock);
}

#[test]
fn wizard_shows_uac_lockout_prompt_for_windows_exe_and_allows_manual_opt_out() {
    use sable_ui::app::GlobalEdit;
    use sable_ui::panels::{WizardField, WizardKind, WizardMsg};

    let mut app = App::new(Mode::Grid);
    let (client, _rt, sock) = dummy_client();
    app.client = Some(client);

    // 1. Custom setup.exe opens the UAC-style Lockout prompt with Lockout ON by default.
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Choose(WizardKind::Setup)),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Field(
            WizardField::Path,
            "/downloads/Repack/setup.exe".into(),
        )),
    );
    let _ = update(&mut app, Message::Wizard(WizardMsg::Submit));
    assert!(
        app.wizard.lockout_prompt,
        "setup.exe must trigger Lockout prompt"
    );
    assert!(app.wizard.lockout_enabled, "Lockout must default to ON");
    assert!(
        app.wizard.lockout_read_only_game_dir,
        "Setup installer should default read_only_game_dir ON"
    );

    // Manual opt-out flips lockout_enabled OFF; Back returns to the form.
    let _ = update(&mut app, Message::Wizard(WizardMsg::LockoutToggle(false)));
    assert!(!app.wizard.lockout_enabled);
    let _ = update(&mut app, Message::Wizard(WizardMsg::LockoutBack));
    assert!(!app.wizard.lockout_prompt);

    // 2. AddLocal with a Windows .exe triggers the UAC-style Lockout prompt defaulting ON,
    // with read_only_game_dir OFF so portable games can save next to their .exe.
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Choose(WizardKind::AddLocal)),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Field(WizardField::Title, "Repack Game".into())),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Field(
            WizardField::Path,
            "/games/repack/Game.exe".into(),
        )),
    );
    let _ = update(&mut app, Message::Wizard(WizardMsg::Submit));
    assert!(app.wizard.lockout_prompt);
    assert!(app.wizard.lockout_enabled);
    assert!(
        !app.wizard.lockout_read_only_game_dir,
        "AddLocal portable .exe must default read_only_game_dir OFF"
    );

    // 3. Native Linux executable skips the Windows Lockout prompt.
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Choose(WizardKind::AddLocal)),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Field(WizardField::Title, "Celeste".into())),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Field(
            WizardField::Path,
            "/games/celeste/Celeste".into(),
        )),
    );
    let _ = update(
        &mut app,
        Message::Wizard(WizardMsg::Field(WizardField::Runner, "linux-native".into())),
    );
    let _ = update(&mut app, Message::Wizard(WizardMsg::Submit));
    assert!(!app.wizard.lockout_prompt);

    // 4. GlobalEdit::SandboxLockout enables all Lockout toggles on the global layer.
    let _ = update(
        &mut app,
        Message::GlobalLoaded(Ok(Box::new((None, vec![])))),
    );
    let _ = update(&mut app, Message::GlobalEdit(GlobalEdit::SandboxLockout));
    let sb = app.global_settings.patch.sandbox.as_ref().unwrap();
    assert!(sb.enabled);
    assert!(sb.isolate_home);
    assert!(sb.isolate_network);
    assert!(sb.read_only_game_dir);
    assert!(sb.sandbox_installers);

    let _ = std::fs::remove_file(sock);
}
