//! Application state, messages, and shared async tasks.

mod events;
mod input;
mod update;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::keyboard;
use iced::widget::scrollable;
use iced::{Color, Element, Subscription, Task, Theme};
use sable_core::records::MediaKind;
use sable_core::{ConfigPatch, GameId, SessionId, SnapshotId};
use sable_ipc::client::Client;
use sable_ipc::{
    ConfigScopeRef, DoctorReport, EmulatorSummary, Event, GameDetail, GameSummary, ImportSource,
    ImportSummary, LogLine, Request, Response, RuntimeSummary, ServiceStatus, SessionInfo,
};

use crate::daemon::{self, Link};
use crate::focus::Zone;
use crate::gamepad::{Family, Pad};
use crate::hero::Artwork;
use crate::inspector::SandboxToggle;
use crate::model::{self, Filter, Search, Section, Sort};
use crate::panels::{
    ArtworkMsg, ArtworkPickerState, InspectorMsg, InspectorState, WizardMsg, WizardState,
};
use crate::theme;

pub use input::layout;
pub use update::update;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Grid,
    List,
    Deck,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DetailTab {
    #[default]
    Overview,
    Achievements,
    Sessions,
    Snapshots,
    Logs,
}

impl DetailTab {
    pub const ALL: [Self; 5] = [
        Self::Overview,
        Self::Achievements,
        Self::Sessions,
        Self::Snapshots,
        Self::Logs,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AchievementFilter {
    #[default]
    All,
    Unlocked,
    Locked,
}

#[derive(Clone, Debug)]
pub enum Command {
    Launch(String),
    Open(String),
    SetMode(Mode),
    Section(Section),
    Import(ImportSource),
    InstallProton,
    InstallUmu,
    AddGame,
    Doctor,
    RefreshArtwork,
    RefreshMetadata,
    SyncAchievements,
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

#[derive(Default)]
pub struct GlobalSettingsState {
    pub patch: ConfigPatch,
    pub runtimes: Vec<RuntimeSummary>,
    pub sandbox_home: String,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum GlobalEdit {
    Runtime(Option<String>),
    SandboxToggle(SandboxToggle, bool),
    SandboxLockout,
    SandboxHomeField(String),
    SandboxHomeSave,
    BrowseSandboxHome,
    SandboxHomePicked(Option<String>),
    GameMode(bool),
    MangoHud(bool),
    InhibitSleep(bool),
    RefreshAllMedia,
    RefreshAllMetadata,
    SyncAllAchievements,
}

pub type GlobalLoadedPayload = Box<(Option<ConfigPatch>, Vec<RuntimeSummary>)>;

#[derive(Clone, Debug)]
pub enum Message {
    Link(Link),
    Games(Result<Vec<GameSummary>, String>),
    Status(Result<sable_ipc::StatusReport, String>),
    Detail(Result<Box<GameDetail>, String>),
    DetailLoaded(u64, Result<Box<GameDetail>, String>),
    Hero(u64, Option<Arc<Artwork>>),
    DeckHero(u64, Option<Arc<Artwork>>),
    Logs(SessionId, Result<Vec<LogLine>, String>),
    Done(Result<String, String>),
    Section(Section),
    Filter(Filter),
    ResetFilters,
    Query(String),
    ClearQuery,
    Sort(Sort),
    Mode(Mode),
    Open(String),
    Back,
    Play,
    Stop,
    LaunchGame(String),
    StopGame(String),
    StoreInstall(String),
    ToggleFavorite,
    Tab(DetailTab),
    AchievementFilter(AchievementFilter),
    SyncAchievements(Option<String>),
    SyncAchievementsDone(Option<String>, Result<(), String>),
    RefreshMetadata(Option<String>),
    RefreshMetadataDone(Option<String>, Result<(), String>),
    RefreshMedia(Option<String>),
    RestoreSnapshot(SnapshotId),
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
    Artwork(ArtworkMsg),
    Wizard(WizardMsg),
    Pad(Pad),
    Resized(iced::Size),
    WindowFocused(bool),
    Hover(GameId, bool),
    Frame(Instant),
    // Management sections
    ServicesLoaded(Result<Vec<ServiceStatus>, String>),
    ImportSource(ImportSource),
    ImportAll,
    Imported(Option<u64>, Result<ImportSummary, String>),
    DismissNotice,
    ServiceLoginOpen(String),
    ServiceLoginCancel,
    ServiceLoginInput(String),
    ServiceLoginSubmit(String),
    ServiceLoginDone(String, Result<Vec<ServiceStatus>, String>),
    ServiceSync(String),
    ServiceSynced(Result<ImportSummary, String>),
    ServiceLogout(String),
    OpenExternalUrl(String),
    RuntimesLoaded(Result<(Vec<RuntimeSummary>, Vec<EmulatorSummary>), String>),
    InstallGeProton,
    InstallUmu,
    DoctorRun,
    DoctorLoaded(Result<DoctorReport, String>),
    GlobalLoaded(Result<GlobalLoadedPayload, String>),
    GlobalSaved(Result<Option<Box<ConfigPatch>>, String>),
    GlobalEdit(GlobalEdit),
    Capture,
    Captured(iced::window::Screenshot),
}

/// Writes one screenshot of the window once the library has loaded, then exits.
#[derive(Clone, Debug, Default)]
pub struct CapturePlan {
    pub path: std::path::PathBuf,
    /// Game to open before capturing.
    pub open: Option<String>,
    pub(crate) scheduled: bool,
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

pub(super) const LOG_LINES: usize = 2000;

pub struct App {
    pub client: Option<Arc<Client>>,
    pub connection_error: Option<String>,
    pub games_loaded: bool,
    pub games_refreshing: bool,
    pub games_dirty: bool,
    pub section: Section,
    pub games: Vec<GameSummary>,
    pub filter: Filter,
    pub query: String,
    pub sort: Sort,
    pub mode: Mode,
    pub visible: Vec<usize>,
    pub continue_playing: Vec<usize>,
    pub grid_offset: f32,
    pub grid_height: f32,
    pub detail: Option<Box<GameDetail>>,
    pub detail_seq: u64,
    pub detail_scrolled: bool,
    pub tab: DetailTab,
    pub achievement_filter: AchievementFilter,
    pub target: Option<String>,
    pub hero: Option<Arc<Artwork>>,
    pub deck_hero: Option<Arc<Artwork>>,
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
    pub artwork: ArtworkPickerState,
    pub wizard: WizardState,
    pub import_seq: u64,
    pub services: Vec<ServiceStatus>,
    pub services_loading: bool,
    pub service_auth_open: Option<String>,
    pub service_auth_input: String,
    pub service_auth_submitting: bool,
    pub service_auth_error: Option<String>,
    pub runtimes: Vec<RuntimeSummary>,
    pub emulators: Vec<EmulatorSummary>,
    pub runtimes_loading: bool,
    pub doctor: Option<DoctorReport>,
    pub doctor_loading: bool,
    pub global_settings: GlobalSettingsState,
    /// Connected controller, for button glyphs.
    pub pad: Option<Family>,
    pub window: iced::Size,
    pub window_focused: bool,
    /// Hover state per cover, eased for the lift effect.
    pub hover: HashMap<GameId, iced::Animation<bool>>,
    /// Time of the current frame, for interpolating animations.
    pub instant: Instant,
    pub capture: Option<CapturePlan>,
}

impl App {
    pub fn new(mode: Mode) -> Self {
        let (window, grid_height) = if mode == Mode::Deck {
            (iced::Size::new(1280.0, 800.0), 620.0)
        } else {
            (iced::Size::new(1600.0, 960.0), 880.0)
        };
        Self {
            client: None,
            connection_error: None,
            games_loaded: false,
            games_refreshing: false,
            games_dirty: false,
            section: Section::Library,
            games: Vec::new(),
            filter: Filter::default(),
            query: String::new(),
            sort: Sort::Recent,
            mode,
            visible: Vec::new(),
            continue_playing: Vec::new(),
            grid_offset: 0.0,
            grid_height,
            detail: None,
            detail_seq: 0,
            detail_scrolled: false,
            tab: DetailTab::Overview,
            achievement_filter: AchievementFilter::All,
            target: None,
            hero: None,
            deck_hero: None,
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
            artwork: ArtworkPickerState::default(),
            wizard: WizardState::default(),
            import_seq: 0,
            services: Vec::new(),
            services_loading: false,
            service_auth_open: None,
            service_auth_input: String::new(),
            service_auth_submitting: false,
            service_auth_error: None,
            runtimes: Vec::new(),
            emulators: Vec::new(),
            runtimes_loading: false,
            doctor: None,
            doctor_loading: false,
            global_settings: GlobalSettingsState::default(),
            pad: None,
            window,
            window_focused: true,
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
            None => match self.section {
                Section::Library => "Sable".into(),
                Section::Stores => "Stores & imports · Sable".into(),
                Section::Runtimes => "Runtimes · Sable".into(),
                Section::Health => "System health · Sable".into(),
                Section::Settings => "Settings · Sable".into(),
            },
        }
    }

    /// Accent colour of the game being viewed, the focused Deck game, or the cobalt default.
    pub fn accent(&self) -> Color {
        let detail_oklch = self.detail.as_ref().and_then(|d| {
            d.media
                .iter()
                .find(|m| m.kind == MediaKind::HeroBanner && m.accent_oklch.is_some())
                .or_else(|| d.media.iter().find(|m| m.accent_oklch.is_some()))
                .and_then(|m| m.accent_oklch)
        });
        if detail_oklch.is_some() {
            return theme::accent_from(detail_oklch);
        }
        if self.mode == Mode::Deck
            && let Some(g) = self.focused_game()
            && let Some(c) = &g.cover
            && c.accent.is_some()
        {
            return theme::accent_from(c.accent);
        }
        theme::ACCENT_DEFAULT
    }

    pub fn theme(&self) -> Theme {
        theme::theme(self.accent())
    }

    pub fn focused_game(&self) -> Option<&GameSummary> {
        self.visible
            .get(self.focus)
            .and_then(|&idx| self.games.get(idx))
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            Subscription::run(daemon::connect).map(Message::Link),
            keyboard::listen().map(Message::Key),
            Subscription::run(crate::gamepad::events).map(Message::Pad),
            iced::window::resize_events().map(|(_, s)| Message::Resized(s)),
            iced::event::listen_with(|event, _, _| match event {
                iced::Event::Window(iced::window::Event::Focused) => {
                    Some(Message::WindowFocused(true))
                }
                iced::Event::Window(iced::window::Event::Unfocused) => {
                    Some(Message::WindowFocused(false))
                }
                _ => None,
            }),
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
        self.visible = model::visible_with(
            &self.games,
            &self.filter,
            &self.query,
            self.sort,
            &mut self.search,
        );
        self.continue_playing = model::continue_playing(&self.games);
        self.focus = self.focus.min(self.visible.len().saturating_sub(1));
        if matches!(self.zone, Zone::Grid(_)) {
            self.zone = Zone::Grid(self.focus);
        }
    }

    /// Hover lift of a cover, 0 at rest and 1 when hovered.
    pub fn lift(&self, game: GameId) -> f32 {
        self.hover
            .get(&game)
            .map_or(0.0, |a| a.interpolate(0.0, 1.0, self.instant))
    }

    /// The session whose log the Logs tab shows: the latest game session of the game on screen.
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
            ("Go to Library", Command::Section(Section::Library)),
            ("Go to Stores & imports", Command::Section(Section::Stores)),
            ("Go to Runtimes", Command::Section(Section::Runtimes)),
            ("Go to System health", Command::Section(Section::Health)),
            ("Go to Settings", Command::Section(Section::Settings)),
            ("Switch to grid", Command::SetMode(Mode::Grid)),
            ("Switch to list", Command::SetMode(Mode::List)),
            ("Switch to deck mode", Command::SetMode(Mode::Deck)),
            ("Import from Lutris", Command::Import(ImportSource::Lutris)),
            ("Import from Heroic", Command::Import(ImportSource::Heroic)),
            ("Import from Steam", Command::Import(ImportSource::Steam)),
            ("Add game", Command::AddGame),
            ("Install GE-Proton", Command::InstallProton),
            ("Install umu-launcher", Command::InstallUmu),
            ("Run system health checks", Command::Doctor),
            ("Refresh all artwork", Command::RefreshArtwork),
            ("Refresh all metadata", Command::RefreshMetadata),
            ("Sync all achievements", Command::SyncAchievements),
        ];
        items.extend(cmds.into_iter().map(|(l, c)| item(l.into(), "Command", c)));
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

    pub(super) fn rank_palette(&mut self) {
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

/// Whether `provider` supports `Request::StoreInstall` in the daemon.
pub(crate) fn is_installable_store(provider: &str) -> bool {
    matches!(provider, "gog" | "itch" | "epic" | "amazon")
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

pub(crate) fn import_task(
    client: Arc<Client>,
    source: ImportSource,
    wizard_token: Option<u64>,
) -> Task<Message> {
    Task::perform(
        async move { client.import(vec![source]).await.map_err(err) },
        move |res| Message::Imported(wizard_token, res),
    )
}

pub(super) fn load_services_task(client: Arc<Client>) -> Task<Message> {
    Task::perform(
        async move { client.list_services().await.map_err(err) },
        Message::ServicesLoaded,
    )
}

pub(super) fn load_runtimes_task(client: Arc<Client>) -> Task<Message> {
    Task::perform(
        async move {
            let rt = client.runtimes().await.map_err(err)?;
            let em = client.emulators().await.map_err(err)?;
            Ok((rt, em))
        },
        Message::RuntimesLoaded,
    )
}

pub(super) fn load_doctor_task(client: Arc<Client>) -> Task<Message> {
    Task::perform(
        async move { client.doctor().await.map_err(err) },
        Message::DoctorLoaded,
    )
}

pub(super) fn load_global_task(client: Arc<Client>) -> Task<Message> {
    Task::perform(
        async move {
            let patch = match client
                .call(Request::GetConfig {
                    scope: ConfigScopeRef::Global,
                })
                .await
            {
                Ok(Response::Config(c)) => c,
                Ok(other) => return Err(format!("unexpected response: {other:?}")),
                Err(e) => return Err(e.to_string()),
            };
            let runtimes = client.runtimes().await.map_err(err)?;
            Ok(Box::new((patch, runtimes)))
        },
        Message::GlobalLoaded,
    )
}

pub(super) fn patch_global_task(
    client: Arc<Client>,
    set: ConfigPatch,
    clear: Vec<String>,
    sandbox: Option<sable_core::config::SandboxPatch>,
    mangohud_enabled: Option<bool>,
) -> Task<Message> {
    Task::perform(
        async move {
            match client
                .call(Request::PatchConfig {
                    scope: ConfigScopeRef::Global,
                    set,
                    clear,
                    sandbox,
                    mangohud_enabled,
                })
                .await
            {
                Ok(Response::Config(c)) => Ok(c.map(Box::new)),
                Ok(other) => Err(format!("unexpected response: {other:?}")),
                Err(e) => Err(err(e)),
            }
        },
        Message::GlobalSaved,
    )
}

pub(super) fn load_section_data(app: &mut App, section: Section) -> Task<Message> {
    let Some(c) = app.client.clone() else {
        return Task::none();
    };
    match section {
        Section::Library => Task::none(),
        Section::Stores => {
            app.services_loading = true;
            load_services_task(c)
        }
        Section::Runtimes => {
            app.runtimes_loading = true;
            load_runtimes_task(c)
        }
        Section::Health => {
            app.doctor_loading = true;
            load_doctor_task(c)
        }
        Section::Settings => {
            app.global_settings.loading = true;
            app.global_settings.loaded = false;
            app.global_settings.error = None;
            load_global_task(c)
        }
    }
}

pub(super) fn sync_deck_hero(app: &mut App) -> Task<Message> {
    if app.mode != Mode::Deck || app.detail.is_some() {
        return Task::none();
    }
    let Some(cover) = app.focused_game().and_then(|g| g.cover.as_ref()) else {
        app.deck_hero = None;
        return Task::none();
    };
    let key = hash_path(cover.path.as_str());
    if app.deck_hero.as_ref().is_some_and(|h| h.key == key) {
        return Task::none();
    }
    let path = cover.path.clone();
    Task::perform(load_artwork(key, path, false), |(k, a)| {
        Message::DeckHero(k, a)
    })
}

pub(super) fn reset_grid_scroll() -> Task<Message> {
    iced::widget::operation::scroll_to(
        crate::view::GRID_ID.clone(),
        scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
    )
}

pub fn load_games(client: Arc<Client>) -> Task<Message> {
    Task::perform(
        async move { client.list_games().await.map_err(err) },
        Message::Games,
    )
}

/// Coalesces overlapping library reloads: at most one `list_games` request runs at a time,
/// and any arrival while in flight schedules one trailing refresh once it completes.
pub(crate) fn request_games_refresh(app: &mut App, client: Arc<Client>) -> Task<Message> {
    if app.games_refreshing {
        app.games_dirty = true;
        return Task::none();
    }
    app.games_refreshing = true;
    app.games_dirty = false;
    load_games(client)
}

pub fn load_detail(client: Arc<Client>, slug: String) -> Task<Message> {
    Task::perform(
        async move { client.get_game(slug).await.map_err(err) },
        Message::Detail,
    )
}

pub(crate) fn load_detail_for(app: &mut App, client: Arc<Client>, slug: String) -> Task<Message> {
    app.detail_seq = app.detail_seq.wrapping_add(1);
    let seq = app.detail_seq;
    Task::perform(
        async move { client.get_game(slug).await.map_err(err) },
        move |res| Message::DetailLoaded(seq, res),
    )
}

pub(super) fn hash_path(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(s, &mut h);
    std::hash::Hasher::finish(&h)
}

/// Artwork shown on the hero stage: the hero banner (crisp), else the cover (blurred).
pub fn hero_source(detail: &GameDetail) -> Option<(u64, camino::Utf8PathBuf, bool)> {
    use sable_core::records::MediaKind::{Cover, HeroBanner};
    if let Some(asset) = detail.media.iter().find(|m| m.kind == HeroBanner) {
        return Some((
            hash_path(asset.local_path.as_str()),
            asset.local_path.clone(),
            true,
        ));
    }
    let asset = detail.media.iter().find(|m| m.kind == Cover)?;
    Some((
        hash_path(asset.local_path.as_str()),
        asset.local_path.clone(),
        false,
    ))
}

/// Decodes artwork for the hero shader. Crisp banners decode up to 1920x1080; cover fallbacks downscale for blur.
pub async fn load_artwork(
    key: u64,
    path: camino::Utf8PathBuf,
    crisp: bool,
) -> (u64, Option<Arc<Artwork>>) {
    let art = tokio::task::spawn_blocking(move || {
        let (max_w, max_h) = if crisp { (1920, 1080) } else { (960, 960) };
        let img = image::open(&path).ok()?.thumbnail(max_w, max_h).to_rgba8();
        Some(Arc::new(Artwork::new(
            key,
            img.width(),
            img.height(),
            img.into_raw(),
            crisp,
        )))
    })
    .await
    .ok()
    .flatten();
    (key, art)
}

pub fn view(app: &App) -> Element<'_, Message> {
    crate::view::root(app)
}
