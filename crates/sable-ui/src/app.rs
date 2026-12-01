//! Application state and update logic.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::keyboard::{self, Key, key::Named};
use iced::widget::scrollable;
use iced::{Color, Element, Subscription, Task, Theme};
use sable_core::{GameId, SessionId, SessionState};
use sable_ipc::client::Client;
use sable_ipc::{Event, GameDetail, GameSummary, ImportSource, LogLine, Request, SessionInfo};

use crate::daemon::{self, Link};
use crate::focus::{self, Dir, Layout, Zone};
use crate::gamepad::{Family, Pad};
use crate::hero::Artwork;
use crate::model::{self, Filter, GridWindow, Search};
use crate::panels::{self, InspectorMsg, InspectorState, WizardMsg, WizardState};
use crate::theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Grid,
    Table,
    Deck,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DetailTab {
    #[default]
    Overview,
    Sessions,
    Snapshots,
    Logs,
}

impl DetailTab {
    pub const ALL: [Self; 4] = [Self::Overview, Self::Sessions, Self::Snapshots, Self::Logs];
}

#[derive(Clone, Debug)]
pub enum Command {
    Launch(String),
    Open(String),
    SetMode(Mode),
    Import(ImportSource),
    InstallProton,
    InstallUmu,
    AddGame,
    Doctor,
    RefreshArtwork,
}

#[derive(Clone, Debug)]
pub struct PaletteItem {
    pub label: String,
    pub hint: String,
    pub command: Command,
}

#[derive(Default)]
pub struct Palette {
    pub open: bool,
    pub query: String,
    pub results: Vec<usize>,
    pub selected: usize,
}

#[derive(Clone, Debug)]
pub enum Message {
    Link(Link),
    Games(Result<Vec<GameSummary>, String>),
    Status(Result<sable_ipc::StatusReport, String>),
    Detail(Result<Box<GameDetail>, String>),
    Hero(u64, Option<Arc<Artwork>>),
    Logs(SessionId, Result<Vec<LogLine>, String>),
    Done(Result<String, String>),
    Filter(Filter),
    Mode(Mode),
    Open(String),
    Back,
    Play,
    Stop,
    ToggleFavorite,
    Tab(DetailTab),
    Target(String),
    GridScrolled(scrollable::Viewport),
    DetailScrolled(scrollable::Viewport),
    PaletteOpen,
    PaletteClose,
    PaletteQuery(String),
    PaletteRun(usize),
    LogFilter(String),
    ToggleFixme(bool),
    Key(keyboard::Event),
    Tick,
    Inspector(InspectorMsg),
    Wizard(WizardMsg),
    Pad(Pad),
    Resized(iced::Size),
    Hover(GameId, bool),
    Frame(Instant),
    Capture,
    Captured(iced::window::Screenshot),
}

/// Writes one screenshot of the window once the library has loaded, then exits.
#[derive(Clone, Debug, Default)]
pub struct CapturePlan {
    pub path: std::path::PathBuf,
    /// Game to open before capturing.
    pub open: Option<String>,
    scheduled: bool,
}

impl CapturePlan {
    pub fn new(path: std::path::PathBuf, open: Option<String>) -> Self {
        Self {
            path,
            open,
            scheduled: false,
        }
    }
}

const LOG_LINES: usize = 2000;

pub struct App {
    pub client: Option<Arc<Client>>,
    pub connection_error: Option<String>,
    pub games: Vec<GameSummary>,
    pub filter: Filter,
    pub mode: Mode,
    pub visible: Vec<usize>,
    pub grid_offset: f32,
    pub grid_height: f32,
    pub detail: Option<Box<GameDetail>>,
    pub detail_scrolled: bool,
    pub tab: DetailTab,
    pub target: Option<String>,
    pub hero: Option<Arc<Artwork>>,
    pub sessions: HashMap<SessionId, SessionInfo>,
    pub logs: HashMap<SessionId, VecDeque<LogLine>>,
    pub log_filter: String,
    pub hide_fixme: bool,
    pub palette: Palette,
    pub palette_items: Vec<PaletteItem>,
    pub search: Search,
    pub notice: Option<(String, bool)>,
    pub progress: HashMap<String, sable_ipc::Progress>,
    pub now: i64,
    pub focus: usize,
    pub zone: Zone,
    pub inspector: InspectorState,
    pub wizard: WizardState,
    /// Connected controller, for button glyphs.
    pub pad: Option<Family>,
    pub window: iced::Size,
    /// Hover state per cover, eased for the lift effect.
    pub hover: HashMap<GameId, iced::Animation<bool>>,
    /// Time of the current frame, for interpolating animations.
    pub instant: Instant,
    pub capture: Option<CapturePlan>,
}

impl App {
    pub fn new(mode: Mode) -> Self {
        Self {
            client: None,
            connection_error: None,
            games: Vec::new(),
            filter: Filter::default(),
            mode,
            visible: Vec::new(),
            grid_offset: 0.0,
            grid_height: 900.0,
            detail: None,
            detail_scrolled: false,
            tab: DetailTab::Overview,
            target: None,
            hero: None,
            sessions: HashMap::new(),
            logs: HashMap::new(),
            log_filter: String::new(),
            hide_fixme: true,
            palette: Palette::default(),
            palette_items: Vec::new(),
            search: Search::default(),
            notice: None,
            progress: HashMap::new(),
            now: sable_core::time::unix_now(),
            focus: 0,
            zone: Zone::Grid(0),
            inspector: InspectorState::default(),
            wizard: WizardState::default(),
            pad: None,
            window: iced::Size::new(1600.0, 960.0),
            hover: HashMap::new(),
            instant: Instant::now(),
            capture: None,
        }
    }

    pub fn boot(mode: Mode) -> (Self, Task<Message>) {
        (Self::new(mode), Task::none())
    }

    pub fn title(&self) -> String {
        match &self.detail {
            Some(d) => format!("{} · Sable", d.game.title),
            None => "Sable".into(),
        }
    }

    /// Accent colour of the game being viewed, or the default accent.
    pub fn accent(&self) -> Color {
        use sable_core::records::MediaKind::HeroBanner;
        let p = self.detail.as_ref().and_then(|d| {
            d.media
                .iter()
                .find(|m| m.kind == HeroBanner && m.accent_oklch.is_some())
                .or_else(|| d.media.iter().find(|m| m.accent_oklch.is_some()))
                .and_then(|m| m.accent_oklch)
        });
        theme::accent_from(p)
    }

    pub fn theme(&self) -> Theme {
        theme::theme(self.accent())
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            Subscription::run(daemon::connect).map(Message::Link),
            keyboard::listen().map(Message::Key),
            Subscription::run(crate::gamepad::events).map(Message::Pad),
            iced::window::resize_events().map(|(_, s)| Message::Resized(s)),
        ];
        if self.hover.values().any(|a| a.is_animating(self.instant)) {
            subs.push(iced::window::frames().map(Message::Frame));
        }
        if !self.sessions.is_empty() {
            subs.push(iced::time::every(Duration::from_secs(1)).map(|_| Message::Tick));
        }
        Subscription::batch(subs)
    }

    pub fn refilter(&mut self) {
        self.visible = model::visible(&self.games, &self.filter);
        self.focus = self.focus.min(self.visible.len().saturating_sub(1));
    }

    /// Hover lift of a cover, 0 at rest and 1 when hovered.
    pub fn lift(&self, game: GameId) -> f32 {
        self.hover
            .get(&game)
            .map_or(0.0, |a| a.interpolate(0.0, 1.0, self.instant))
    }

    /// The session whose log the Logs tab shows: the latest game session of the game
    /// on screen.
    pub fn log_session(&self) -> Option<&SessionInfo> {
        self.detail
            .as_ref()?
            .sessions
            .iter()
            .find(|s| s.kind.is_game())
    }

    pub fn running_session(&self, game: GameId) -> Option<&SessionInfo> {
        self.sessions
            .values()
            .find(|s| s.game_id == game && s.kind.is_game() && !s.state.is_terminal())
    }

    pub fn rebuild_palette_items(&mut self) {
        let item = |label: String, hint: &str, command| PaletteItem {
            label,
            hint: hint.into(),
            command,
        };
        let mut items: Vec<PaletteItem> = self
            .games
            .iter()
            .map(|g| {
                let inst = g.install_state == sable_core::InstallState::Installed;
                let cmd = if inst {
                    Command::Launch(g.slug.clone())
                } else {
                    Command::Open(g.slug.clone())
                };
                item(g.title.clone(), if inst { "Play" } else { "Open" }, cmd)
            })
            .collect();
        let cmds = [
            ("Switch to grid", Command::SetMode(Mode::Grid)),
            ("Switch to table", Command::SetMode(Mode::Table)),
            ("Switch to deck mode", Command::SetMode(Mode::Deck)),
            ("Import from Lutris", Command::Import(ImportSource::Lutris)),
            ("Import from Heroic", Command::Import(ImportSource::Heroic)),
            ("Import from Steam", Command::Import(ImportSource::Steam)),
            ("Add game", Command::AddGame),
            ("Install GE-Proton", Command::InstallProton),
            ("Install umu-launcher", Command::InstallUmu),
            ("Run Sable doctor", Command::Doctor),
            ("Refresh artwork", Command::RefreshArtwork),
        ];
        items.extend(cmds.into_iter().map(|(l, c)| item(l.into(), "Command", c)));
        // Results index into the items, so an open palette is ranked again, keeping the
        // highlighted entry when it still exists.
        let highlighted = self
            .palette
            .results
            .get(self.palette.selected)
            .and_then(|&i| self.palette_items.get(i))
            .map(|p| (p.label.clone(), p.hint.clone()));
        self.palette_items = items;
        if self.palette.open {
            self.rank_palette();
            if let Some((label, hint)) = highlighted {
                self.palette.selected = self
                    .palette
                    .results
                    .iter()
                    .position(|&i| {
                        let p = &self.palette_items[i];
                        p.label == label && p.hint == hint
                    })
                    .unwrap_or(0);
            }
        }
    }

    fn rank_palette(&mut self) {
        let iter = self
            .palette_items
            .iter()
            .enumerate()
            .map(|(i, p)| (i, p.label.as_str()));
        self.palette.results = self.search.rank(&self.palette.query, iter);
        self.palette.results.truncate(12);
        self.palette.selected = 0;
    }
}

pub(crate) fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub(crate) fn client_slug(app: &App) -> Option<(Arc<Client>, String)> {
    Some((app.client.clone()?, app.detail.as_ref()?.game.slug.clone()))
}

pub(crate) fn ack_task(client: Arc<Client>, req: Request, ok: &'static str) -> Task<Message> {
    Task::perform(
        async move { client.ack(req).await.map(|()| ok.to_string()).map_err(err) },
        Message::Done,
    )
}

pub(crate) fn launch_task(
    client: Arc<Client>,
    slug: String,
    target: Option<String>,
) -> Task<Message> {
    Task::perform(
        async move { client.launch(slug, target).await.map_err(err) },
        |r| match r {
            Ok(info) => Message::Link(Link::Event(Box::new(Event::Session(info)))),
            Err(e) => Message::Done(Err(e)),
        },
    )
}

pub(crate) fn import_task(client: Arc<Client>, source: ImportSource) -> Task<Message> {
    Task::perform(
        async move { client.import(vec![source]).await.map_err(err) },
        |r| {
            Message::Done(
                r.map(|s| format!("{} games added, {} updated", s.added.len(), s.updated)),
            )
        },
    )
}

pub fn update(app: &mut App, message: Message) -> Task<Message> {
    use Message::*;
    match message {
        Link(daemon::Link::Connected(c)) => {
            app.client = Some(c.clone());
            app.connection_error = None;
            let s = c.clone();
            return Task::batch([
                load_games(c),
                Task::perform(async move { s.status().await.map_err(err) }, Status),
            ]);
        }
        Link(daemon::Link::Disconnected(reason)) => {
            app.client = None;
            app.connection_error = Some(reason);
        }
        Link(daemon::Link::Event(event)) => return on_event(app, *event),
        Games(Ok(games)) => {
            app.games = games;
            app.refilter();
            app.rebuild_palette_items();
            if let Some(plan) = app.capture.as_mut()
                && !plan.scheduled
            {
                plan.scheduled = true;
                let wait = Task::perform(tokio::time::sleep(Duration::from_secs(4)), |()| Capture);
                return match (plan.open.clone(), app.client.clone()) {
                    (Some(slug), Some(c)) => Task::batch([load_detail(c, slug), wait]),
                    _ => wait,
                };
            }
            if let Some(detail) = &app.detail {
                if let Some(found) = app.games.iter().find(|g| g.id == detail.game.id) {
                    if let Some(c) = app.client.clone() {
                        return load_detail(c, found.slug.clone());
                    }
                } else {
                    app.detail = None;
                    app.hero = None;
                    app.inspector.open = false;
                    app.inspector.uninstall = None;
                }
            }
        }
        Status(Ok(st)) => app.sessions = st.sessions.into_iter().map(|s| (s.id, s)).collect(),
        Games(Err(e)) | Detail(Err(e)) | Status(Err(e)) | Logs(_, Err(e)) | Done(Err(e)) => {
            app.notice = Some((e, true));
        }
        Detail(Ok(detail)) => {
            if app
                .detail
                .as_ref()
                .is_none_or(|d| d.game.id != detail.game.id)
            {
                app.tab = DetailTab::Overview;
                app.target = None;
                app.detail_scrolled = false;
                // The inspector's layer belongs to the previous game.
                app.inspector = InspectorState::default();
            }
            for s in detail.sessions.iter().filter(|s| !s.state.is_terminal()) {
                app.sessions.insert(s.id, s.clone());
            }
            let art = hero_source(&detail);
            app.detail = Some(detail);
            match art {
                Some((key, path)) if app.hero.as_ref().is_none_or(|h| h.key != key) => {
                    return Task::perform(load_artwork(key, path), |(k, a)| Hero(k, a));
                }
                Some(_) => {}
                None => app.hero = None,
            }
        }
        Hero(key, art) => {
            if app
                .detail
                .as_ref()
                .and_then(|d| hero_source(d))
                .is_some_and(|(k, _)| k == key)
            {
                app.hero = art;
            }
        }
        Logs(session, Ok(lines)) => {
            let buf = app.logs.entry(session).or_default();
            buf.clear();
            buf.extend(lines);
        }
        Done(Ok(text)) if !text.is_empty() => app.notice = Some((text, false)),
        Done(Ok(_)) => {}
        Filter(filter) => {
            app.filter = filter;
            app.detail = None;
            app.grid_offset = 0.0;
            app.refilter();
            return iced::widget::operation::scroll_to(
                crate::view::GRID_ID.clone(),
                scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
            );
        }
        Mode(mode) => app.mode = mode,
        Open(slug) => {
            return app
                .client
                .clone()
                .map_or_else(Task::none, |c| load_detail(c, slug));
        }
        Back => (app.detail, app.hero) = (None, None),
        Play => {
            if let Some((c, slug)) = client_slug(app) {
                return launch_task(c, slug, app.target.clone());
            }
        }
        Stop => {
            if let Some((c, game)) = client_slug(app) {
                return ack_task(c, Request::Stop { game }, "");
            }
        }
        ToggleFavorite => {
            if let (Some(c), Some(d)) = (app.client.clone(), &app.detail) {
                let req = Request::SetFavorite {
                    game: d.game.slug.clone(),
                    favorite: !d.game.favorite,
                };
                return ack_task(c, req, "");
            }
        }
        Tab(tab) => {
            app.tab = tab;
            if tab == DetailTab::Logs
                && let Some(c) = app.client.clone()
                && let Some(s) = app.log_session()
            {
                let (slug, id) = (s.game_slug.clone(), s.id);
                return Task::perform(
                    async move { c.logs(slug, Some(id), 2000).await.map_err(err) },
                    move |r| Logs(id, r),
                );
            }
        }
        Target(name) => app.target = Some(name),
        GridScrolled(vp) => {
            (app.grid_offset, app.grid_height) = (vp.absolute_offset().y, vp.bounds().height)
        }
        DetailScrolled(vp) => {
            app.detail_scrolled = vp.absolute_offset().y > crate::view::HERO_HEIGHT - 64.0
        }
        PaletteOpen => {
            app.palette.open = true;
            app.palette.query.clear();
            app.rank_palette();
            return iced::widget::operation::focus(crate::view::PALETTE_INPUT.clone());
        }
        PaletteClose => app.palette.open = false,
        PaletteQuery(q) => {
            app.palette.query = q;
            app.rank_palette();
        }
        PaletteRun(index) => {
            app.palette.open = false;
            if let Some(item) = app.palette_items.get(index).cloned() {
                return run_command(app, item.command);
            }
        }
        LogFilter(f) => app.log_filter = f,
        ToggleFixme(hide) => app.hide_fixme = hide,
        Key(event) => return on_key(app, event),
        Inspector(msg) => return panels::update_inspector(app, msg),
        Wizard(msg) => return panels::update_wizard(app, msg),
        Pad(pad) => return on_pad(app, pad),
        Hover(game, on) => {
            let now = Instant::now();
            app.instant = now;
            app.hover
                .entry(game)
                .or_insert_with(|| {
                    iced::Animation::new(false)
                        .duration(Duration::from_millis(160))
                        .easing(iced::animation::Easing::EaseOutCubic)
                })
                .go_mut(on, now);
            app.hover.retain(|_, a| a.is_animating(now) || a.value());
        }
        Frame(at) => app.instant = at,
        Resized(size) => app.window = size,
        Tick => app.now = sable_core::time::unix_now(),
        Capture => {
            return iced::window::latest().then(|id| match id {
                Some(id) => iced::window::screenshot(id).map(Captured),
                None => iced::exit(),
            });
        }
        Captured(shot) => {
            if let Some(plan) = &app.capture {
                let raw = shot.rgba.to_vec();
                let img = image::RgbaImage::from_raw(shot.size.width, shot.size.height, raw);
                match img.map(|img| img.save(&plan.path)) {
                    Some(Ok(())) => eprintln!("saved {}", plan.path.display()),
                    Some(Err(e)) => eprintln!("cannot save {}: {e}", plan.path.display()),
                    None => eprintln!("screenshot had an unexpected size"),
                }
            }
            return iced::exit();
        }
    }
    Task::none()
}

fn on_key(app: &mut App, event: keyboard::Event) -> Task<Message> {
    let keyboard::Event::KeyPressed { key, modifiers, .. } = event else {
        return Task::none();
    };
    let msg = match key.as_ref() {
        Key::Character("k") if modifiers.command() => Some(Message::PaletteOpen),
        Key::Character("n") if modifiers.command() => Some(Message::Wizard(WizardMsg::Open)),
        Key::Character("i") if modifiers.command() && app.detail.is_some() => {
            Some(Message::Inspector(InspectorMsg::Open))
        }
        Key::Named(Named::Escape) if app.wizard.open => Some(Message::Wizard(WizardMsg::Close)),
        Key::Named(Named::Escape) if app.inspector.open => {
            Some(Message::Inspector(InspectorMsg::Close))
        }
        Key::Named(Named::Escape) if app.palette.open => Some(Message::PaletteClose),
        Key::Named(Named::Escape) if app.detail.is_some() => Some(Message::Back),
        Key::Named(Named::ArrowDown) if app.palette.open => {
            app.palette.selected =
                (app.palette.selected + 1).min(app.palette.results.len().saturating_sub(1));
            None
        }
        Key::Named(Named::ArrowUp) if app.palette.open => {
            app.palette.selected = app.palette.selected.saturating_sub(1);
            None
        }
        Key::Named(Named::Enter) if app.palette.open => app
            .palette
            .results
            .get(app.palette.selected)
            .copied()
            .map(Message::PaletteRun),
        Key::Named(n) if app.mode == Mode::Deck => {
            return match n {
                Named::ArrowUp => navigate(app, Dir::Up),
                Named::ArrowDown => navigate(app, Dir::Down),
                Named::ArrowLeft => navigate(app, Dir::Left),
                Named::ArrowRight => navigate(app, Dir::Right),
                Named::Enter => activate(app),
                Named::Backspace if app.detail.is_some() => update(app, Message::Back),
                _ => Task::none(),
            };
        }
        _ => None,
    };
    msg.map_or_else(Task::none, |m| update(app, m))
}

fn grid_metrics(app: &App) -> (f32, GridWindow) {
    let scale = if app.mode == Mode::Deck {
        crate::view::DECK_SCALE
    } else {
        1.0
    };
    let usable = (app.window.width - crate::view::SIDEBAR_WIDTH - 48.0).max(1.0) / scale;
    (
        scale,
        model::grid_window(app.visible.len(), usable, 0.0, 1.0),
    )
}

/// What deck-mode navigation can reach on the current screen.
pub fn layout(app: &App) -> Layout {
    Layout {
        sidebar_items: model::sidebar_filters(&app.games).len(),
        grid_items: app.visible.len(),
        columns: grid_metrics(app).1.columns,
        tabs: DetailTab::ALL.len(),
        inspector_fields: if app.inspector.open {
            app.inspector.tab.switches().len()
        } else {
            0
        },
    }
}

fn navigate(app: &mut App, dir: Dir) -> Task<Message> {
    let l = layout(app);
    let from = match (app.detail.is_some(), app.zone) {
        (true, z @ (Zone::Play | Zone::Inspect | Zone::Tab(_) | Zone::Inspector(_))) => z,
        (true, _) => Zone::Play,
        (false, z @ (Zone::Sidebar(_) | Zone::Grid(_))) => z,
        (false, _) => Zone::Grid(app.focus),
    };
    app.zone = focus::step(from, dir, &l);
    if let Zone::Grid(i) = app.zone {
        app.focus = i;
        let (scale, win) = grid_metrics(app);
        let row_h = win.row_height * scale;
        let top = (i / win.columns.max(1)) as f32 * row_h;
        if top < app.grid_offset || top + row_h > app.grid_offset + app.grid_height {
            let y = (top - (app.grid_height - row_h) / 2.0).max(0.0);
            app.grid_offset = y;
            return iced::widget::operation::scroll_to(
                crate::view::GRID_ID.clone(),
                scrollable::AbsoluteOffset { x: 0.0, y },
            );
        }
    }
    Task::none()
}

fn activate(app: &mut App) -> Task<Message> {
    let msg = match app.zone {
        Zone::Grid(i) => app.visible.get(i).map(|&g| {
            app.zone = Zone::Play;
            Message::Open(app.games[g].slug.clone())
        }),
        Zone::Sidebar(i) => model::sidebar_filters(&app.games)
            .get(i)
            .cloned()
            .map(Message::Filter),
        Zone::Play => app.detail.as_ref().map(|d| {
            if app.running_session(d.game.id).is_some() {
                Message::Stop
            } else {
                Message::Play
            }
        }),
        Zone::Inspect => Some(Message::Inspector(InspectorMsg::Open)),
        Zone::Tab(i) => Some(Message::Tab(DetailTab::ALL[i.min(3)])),
        Zone::Inspector(i) => app.inspector.tab.switches().get(i).map(|&sw| {
            let on = app
                .inspector
                .resolved
                .as_ref()
                .is_some_and(|r| sw.resolved(r).0);
            Message::Inspector(InspectorMsg::Edit(crate::inspector::Edit::Switch(sw, !on)))
        }),
    };
    msg.map_or_else(Task::none, |m| update(app, m))
}

fn step_index(cur: usize, len: usize, next: bool) -> usize {
    if next {
        (cur + 1).min(len.saturating_sub(1))
    } else {
        cur.saturating_sub(1)
    }
}

fn on_pad(app: &mut App, pad: Pad) -> Task<Message> {
    use Pad::*;
    match pad {
        Connected(family) => app.pad = Some(family),
        Guide => {
            app.mode = if app.mode == Mode::Deck {
                Mode::Grid
            } else {
                Mode::Deck
            }
        }
        _ if app.mode != Mode::Deck => app.mode = Mode::Deck,
        Up => return navigate(app, Dir::Up),
        Down => return navigate(app, Dir::Down),
        Left => return navigate(app, Dir::Left),
        Right => return navigate(app, Dir::Right),
        Confirm => return activate(app),
        Back if app.palette.open => return update(app, Message::PaletteClose),
        Back if app.inspector.open => return update(app, Message::Inspector(InspectorMsg::Close)),
        Back if app.detail.is_some() => {
            app.zone = Zone::Grid(app.focus);
            return update(app, Message::Back);
        }
        Inspect if app.detail.is_some() => {
            return update(app, Message::Inspector(InspectorMsg::Open));
        }
        Search => return update(app, Message::PaletteOpen),
        PrevTab | NextTab if app.detail.is_some() => {
            let cur = DetailTab::ALL
                .iter()
                .position(|t| *t == app.tab)
                .unwrap_or(0);
            let next = step_index(cur, DetailTab::ALL.len(), pad == NextTab);
            app.zone = Zone::Tab(next);
            return update(app, Message::Tab(DetailTab::ALL[next]));
        }
        PrevTab | NextTab => {
            let filters = model::sidebar_filters(&app.games);
            let cur = filters.iter().position(|f| *f == app.filter).unwrap_or(0);
            if let Some(f) = filters
                .get(step_index(cur, filters.len(), pad == NextTab))
                .cloned()
            {
                return update(app, Message::Filter(f));
            }
        }
        Back | Inspect => {}
    }
    Task::none()
}

fn run_command(app: &mut App, command: Command) -> Task<Message> {
    use Command::*;
    let Some(c) = app.client.clone() else {
        return Task::none();
    };
    match command {
        Launch(slug) => Task::batch([
            load_detail(c.clone(), slug.clone()),
            launch_task(c, slug, None),
        ]),
        Open(slug) => load_detail(c, slug),
        SetMode(mode) => update(app, Message::Mode(mode)),
        AddGame => update(app, Message::Wizard(WizardMsg::Open)),
        Import(source) => import_task(c, source),
        InstallProton => Task::perform(
            async move {
                c.install_runtime(sable_ipc::RuntimeInstall::GeProton { tag: None })
                    .await
                    .map_err(err)
            },
            |r| Message::Done(r.map(|_| "Installing GE-Proton".into())),
        ),
        InstallUmu => Task::perform(
            async move {
                c.install_runtime(sable_ipc::RuntimeInstall::Umu)
                    .await
                    .map_err(err)
            },
            |r| Message::Done(r.map(|_| "Installing umu-launcher".into())),
        ),
        Doctor => Task::perform(async move { c.doctor().await.map_err(err) }, |r| {
            use sable_ipc::CheckStatus::*;
            Message::Done(r.map(|rep| {
                let bad: Vec<&str> = rep
                    .checks
                    .iter()
                    .filter(|c| matches!(c.status, Fail | Warn))
                    .map(|c| c.title.as_str())
                    .collect();
                if bad.is_empty() {
                    "Every check passed".into()
                } else {
                    format!("Needs attention: {}", bad.join(", "))
                }
            }))
        }),
        RefreshArtwork => ack_task(
            c,
            Request::RefreshMedia { game: None },
            "Refreshing artwork",
        ),
    }
}

fn on_event(app: &mut App, event: Event) -> Task<Message> {
    match event {
        Event::Session(info) => {
            let term = info.state.is_terminal();
            if term {
                app.sessions.remove(&info.id);
            } else {
                app.sessions.insert(info.id, info.clone());
            }
            for g in app.games.iter_mut().filter(|g| g.id == info.game_id) {
                g.running = (!term).then_some(info.state);
            }
            if app
                .detail
                .as_ref()
                .is_some_and(|d| d.game.id == info.game_id)
                && (term || info.state == SessionState::Preparing)
                && let Some(c) = app.client.clone()
            {
                return Task::batch([load_detail(c.clone(), info.game_slug), load_games(c)]);
            }
        }
        Event::Log { session, lines } => {
            let buf = app.logs.entry(session).or_default();
            for line in lines {
                if buf.len() == LOG_LINES {
                    buf.pop_front();
                }
                buf.push_back(line);
            }
        }
        Event::LibraryChanged { .. } => {
            if let Some(c) = app.client.clone() {
                return load_games(c);
            }
        }
        Event::Progress(p) => {
            panels::on_progress(app, &p);
            if p.finished {
                app.progress.remove(&p.task_id);
                if let Some(e) = p.error {
                    app.notice = Some((e, true));
                }
            } else {
                app.progress.insert(p.task_id.clone(), p);
            }
        }
        Event::InstallDone {
            task_id,
            game,
            error,
        } => {
            panels::on_install_done(app, &task_id, game.clone(), error.clone());
            app.progress.remove(&task_id);
            app.notice = Some(match (game, error) {
                (Some(slug), _) => (format!("Installed {slug}"), false),
                (_, e) => (e.unwrap_or_else(|| "Install failed".into()), true),
            });
        }
        Event::InstallPrompt(prompt) => panels::on_install_prompt(app, prompt),
        Event::LogDropped { .. } => {}
    }
    Task::none()
}

pub fn load_games(client: Arc<Client>) -> Task<Message> {
    Task::perform(
        async move { client.list_games().await.map_err(err) },
        Message::Games,
    )
}

pub fn load_detail(client: Arc<Client>, slug: String) -> Task<Message> {
    Task::perform(
        async move { client.get_game(slug).await.map_err(err) },
        Message::Detail,
    )
}

/// Artwork shown on the hero stage: the hero banner, else the cover.
pub fn hero_source(detail: &GameDetail) -> Option<(u64, camino::Utf8PathBuf)> {
    use sable_core::records::MediaKind::{Cover, HeroBanner};
    let asset = detail
        .media
        .iter()
        .find(|m| m.kind == HeroBanner)
        .or_else(|| detail.media.iter().find(|m| m.kind == Cover))?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(asset.local_path.as_str(), &mut h);
    Some((std::hash::Hasher::finish(&h), asset.local_path.clone()))
}

/// Decodes artwork for the hero shader, downscaled since it is blurred anyway.
pub async fn load_artwork(key: u64, path: camino::Utf8PathBuf) -> (u64, Option<Arc<Artwork>>) {
    let art = tokio::task::spawn_blocking(move || {
        let img = image::open(&path).ok()?.thumbnail(960, 960).to_rgba8();
        Some(Arc::new(Artwork {
            key,
            width: img.width(),
            height: img.height(),
            rgba: img.into_raw(),
        }))
    })
    .await
    .ok()
    .flatten();
    (key, art)
}

pub fn view(app: &App) -> Element<'_, Message> {
    crate::view::root(app)
}
