use std::collections::BTreeMap;

use camino::Utf8PathBuf;
use sable_core::records::{
    Achievement, Category, GameMetadata, GameSource, MediaAsset, MediaKind, Oklch, SaveSnapshot,
    Session,
};
use sable_core::{
    ConfigPatch, Game, GameId, LaunchTarget, ResolvedConfig, SableError, SessionId, SessionState,
};
use serde::{Deserialize, Serialize};

pub type GameRef = String;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClientMessage {
    pub id: u64,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant, reason = "wire messages are short-lived")]
pub enum ServerMessage {
    Reply {
        id: u64,
        result: Result<Response, SableError>,
    },
    Event(Event),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant, reason = "wire messages are short-lived")]
pub enum Request {
    Ping,
    Status,
    ListGames,
    GetGame {
        game: GameRef,
    },
    AddLocalGame(AddLocalGame),
    RemoveGame {
        game: GameRef,
        #[serde(default)]
        delete_files: bool,
        #[serde(default)]
        keep_in_library: bool,
    },
    InspectUninstall {
        game: GameRef,
    },
    SetFavorite {
        game: GameRef,
        favorite: bool,
    },
    Launch {
        game: GameRef,
        target: Option<String>,
    },
    Stop {
        game: GameRef,
    },
    RunWineTool {
        game: GameRef,
        tool: sable_core::WineTool,
    },
    StopSession {
        session: SessionId,
    },
    KillWineServer {
        game: GameRef,
        force: bool,
    },
    Logs {
        game: GameRef,
        session: Option<SessionId>,
        tail: u32,
    },
    GetConfig {
        scope: ConfigScopeRef,
    },
    SetConfig {
        scope: ConfigScopeRef,
        patch: ConfigPatch,
    },
    /// Atomically updates only the specified fields of a configuration layer,
    /// returning `Response::Config` with the resulting stored layer.
    PatchConfig {
        scope: ConfigScopeRef,
        #[serde(default)]
        set: ConfigPatch,
        #[serde(default)]
        clear: Vec<String>,
        #[serde(default)]
        sandbox: Option<sable_core::config::SandboxPatch>,
        #[serde(default)]
        mangohud_enabled: Option<bool>,
    },
    ResolveConfig {
        game: GameRef,
        target: Option<String>,
    },
    Doctor,
    ListRuntimes,
    InstallRuntime(RuntimeInstall),
    ListGpus,
    ListEmulators,
    Import(Vec<ImportSource>),
    Install(InstallRequest),
    AnswerPrompt {
        task_id: String,
        prompt_id: String,
        answer: Option<String>,
    },
    CancelTask {
        task_id: String,
    },
    StoreLoginUrl {
        store: String,
    },
    StoreLogin {
        store: String,
        code: String,
    },
    StoreSync {
        store: String,
    },
    StoreInstall {
        game: GameRef,
    },
    InspectExecutable {
        path: Utf8PathBuf,
    },
    RestoreSnapshot {
        snapshot: sable_core::SnapshotId,
    },
    DiagnosticReport {
        game: GameRef,
    },
    Export {
        game: GameRef,
        dest: Utf8PathBuf,
        include_files: bool,
    },
    ImportArchive {
        path: Utf8PathBuf,
        install_dir: Option<Utf8PathBuf>,
    },
    RefreshMedia {
        game: Option<GameRef>,
    },
    SearchArtwork {
        query: String,
        kind: MediaKind,
        steam_appid: Option<String>,
    },
    SetMedia {
        game: GameRef,
        kind: MediaKind,
        input: MediaInput,
    },
    RefreshMetadata {
        game: Option<GameRef>,
    },
    SyncAchievements {
        game: Option<GameRef>,
    },
    ListServices,
    ServiceLogout {
        service: String,
    },
    Subscribe(Subscription),
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaInput {
    Url(String),
    LocalFile(Utf8PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceKind {
    Store,
    Artwork,
    Achievements,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub id: String,
    pub name: String,
    pub kind: ServiceKind,
    pub connected: bool,
    pub detail: Option<String>,
    pub login_url: Option<String>,
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtworkCandidate {
    pub url: String,
    pub thumb_url: String,
    pub thumb_path: Option<Utf8PathBuf>,
    pub source: String,
    pub title: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigScopeRef {
    Global,
    Runner(String),
    Game(GameRef),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddLocalGame {
    pub title: String,
    pub executable: Utf8PathBuf,
    pub runner: String,
    pub platform: Option<String>,
    pub args: Vec<String>,
    pub working_dir: Option<Utf8PathBuf>,
    pub install_dir: Option<Utf8PathBuf>,
    #[serde(default)]
    pub sandbox: Option<sable_core::config::SandboxSpec>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    pub logs: LogFilter,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogFilter {
    #[default]
    None,
    All,
    Session(SessionId),
}

impl LogFilter {
    pub fn matches(&self, session: SessionId) -> bool {
        matches!(self, Self::All) || matches!(self, Self::Session(id) if *id == session)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant, reason = "wire messages are short-lived")]
pub enum Response {
    UninstallPlan(UninstallPlan),
    Pong,
    Ack,
    Status(StatusReport),
    Games(Vec<GameSummary>),
    Game(Box<GameDetail>),
    Session(SessionInfo),
    Logs(Vec<LogLine>),
    Config(Option<ConfigPatch>),
    ResolvedConfig(Box<ResolvedConfig>),
    Doctor(DoctorReport),
    Runtimes(Vec<RuntimeSummary>),
    Task(String),
    Gpus(Vec<GpuSummary>),
    Emulators(Vec<EmulatorSummary>),
    Imported(ImportSummary),
    LoginUrl(Option<String>),
    Executable(ExecutableInfo),
    Text(String),
    ArtworkCandidates(Vec<ArtworkCandidate>),
    Services(Vec<ServiceStatus>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutableInfo {
    pub kind: String,
    pub runner: String,
    pub title: String,
    pub icon: Option<Utf8PathBuf>,
    pub installer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Session(SessionInfo),
    Log {
        session: SessionId,
        lines: Vec<LogLine>,
    },
    LogDropped {
        session: SessionId,
        count: u64,
    },
    LibraryChanged {
        game: Option<GameId>,
    },
    Progress(Progress),
    InstallPrompt(InstallPrompt),
    InstallDone {
        task_id: String,
        game: Option<String>,
        error: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportSource {
    Lutris,
    Heroic,
    Steam,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    pub added: Vec<String>,
    pub updated: u32,
    pub unchanged: u32,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallSource {
    File(Utf8PathBuf),
    Lutris(String),
    Setup {
        path: Utf8PathBuf,
        title: Option<String>,
        runner: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRequest {
    pub source: InstallSource,
    pub version: Option<String>,
    pub target_dir: Option<Utf8PathBuf>,
    pub inputs: BTreeMap<String, String>,
    pub files: BTreeMap<String, Utf8PathBuf>,
    #[serde(default)]
    pub sandbox: Option<sable_core::config::SandboxSpec>,
    /// Optional display environment forwarded by the invoking UI/CLI (`WAYLAND_DISPLAY`,
    /// `XDG_RUNTIME_DIR`, `DISPLAY`, `XAUTHORITY`) as a fallback when `sabled` started
    /// without the graphical session environment imported.
    #[serde(default)]
    pub display_env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptKind {
    Choice {
        options: Vec<(String, String)>,
        preselect: Option<String>,
    },
    File,
    Disc {
        requires: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallPrompt {
    pub task_id: String,
    pub prompt_id: String,
    pub message: String,
    pub kind: PromptKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub task_id: String,
    pub label: String,
    pub bytes_done: u64,
    pub bytes_total: Option<u64>,
    pub bytes_per_second: u64,
    pub finished: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuntimeInstall {
    GeProton { tag: Option<String> },
    Umu,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSummary {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub path: Utf8PathBuf,
    pub managed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuSummary {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: String,
    pub driver_version: String,
    pub pci_bus: Option<String>,
    pub device_uuid: String,
    pub vram_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmulatorOption {
    pub key: String,
    pub label: String,
    pub kind: String,
    pub choices: Vec<String>,
    pub default: Option<String>,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmulatorSummary {
    pub id: String,
    pub display_name: String,
    pub platforms: Vec<String>,
    pub rom_extensions: Vec<String>,
    pub installed: Option<String>,
    pub options: Vec<EmulatorOption>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogStream {
    Stdout,
    Stderr,
    Sable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    pub seq: u64,
    pub ts_ms: i64,
    pub stream: LogStream,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: SessionId,
    pub game_id: GameId,
    #[serde(default)]
    pub kind: sable_core::records::SessionKind,
    pub game_slug: String,
    pub game_title: String,
    pub state: SessionState,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub duration_seconds: i64,
    pub exit_code: Option<i32>,
    pub failure_reason: Option<String>,
    pub log_path: Utf8PathBuf,
    pub pid: Option<i32>,
    pub cgroup_unit: Option<String>,
}

impl SessionInfo {
    pub fn from_session(session: &Session, game: &Game) -> Self {
        Self {
            id: session.id,
            game_id: session.game_id,
            kind: session.kind.clone(),
            game_slug: game.slug.clone(),
            game_title: game.title.clone(),
            state: session.state,
            started_at: session.started_at,
            ended_at: session.ended_at,
            duration_seconds: session.duration_seconds,
            exit_code: session.exit_code,
            failure_reason: session.failure_reason.clone(),
            log_path: session.log_path.clone(),
            pid: session.shim_pid,
            cgroup_unit: session.cgroup_unit.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaRef {
    pub path: Utf8PathBuf,
    pub width: u32,
    pub height: u32,
    pub accent: Option<Oklch>,
    pub secondary: Option<Oklch>,
}

impl From<&MediaAsset> for MediaRef {
    fn from(asset: &MediaAsset) -> Self {
        Self {
            path: asset.local_path.clone(),
            width: asset.width,
            height: asset.height,
            accent: asset.accent_oklch,
            secondary: asset.secondary_oklch,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GameSummary {
    pub id: GameId,
    pub slug: String,
    pub title: String,
    pub sort_title: String,
    pub runner_kind: String,
    pub platform: String,
    pub install_state: sable_core::InstallState,
    pub playtime_seconds: i64,
    pub last_played_at: Option<i64>,
    pub release_year: Option<i32>,
    pub favorite: bool,
    pub hidden: bool,
    pub categories: Vec<String>,
    pub providers: Vec<String>,
    pub cover: Option<MediaRef>,
    pub running: Option<SessionState>,
    #[serde(default)]
    pub protondb_tier: Option<String>,
    #[serde(default)]
    pub achievements_unlocked: u32,
    #[serde(default)]
    pub achievements_total: u32,
    #[serde(default)]
    pub sandbox_enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GameDetail {
    pub game: Game,
    pub targets: Vec<LaunchTarget>,
    pub sessions: Vec<SessionInfo>,
    pub categories: Vec<Category>,
    pub snapshots: Vec<SaveSnapshot>,
    pub media: Vec<MediaAsset>,
    pub sources: Vec<GameSource>,
    #[serde(default)]
    pub metadata: Option<GameMetadata>,
    #[serde(default)]
    pub achievements: Vec<Achievement>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusReport {
    pub version: String,
    pub pid: u32,
    pub uptime_seconds: u64,
    pub supervisor_backend: String,
    pub game_count: i64,
    pub sessions: Vec<SessionInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub title: String,
    pub status: CheckStatus,
    pub detail: String,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub checks: Vec<DoctorCheck>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovablePath {
    pub path: Utf8PathBuf,
    pub bytes: u64,
    pub removable: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UninstallPlan {
    pub title: String,
    pub running: bool,
    pub files: Option<RemovablePath>,
    pub prefix: Option<RemovablePath>,
    pub can_keep_in_library: bool,
}

#[cfg(test)]
mod tests {
    use sable_core::{EnvOp, RunnerKind};

    use super::*;
    use crate::frame::{decode, encode};

    fn round_trip<T: Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
        decode(&encode(value).unwrap()[4..]).unwrap()
    }

    #[test]
    fn requests_with_config_patches_round_trip() {
        let mut patch = ConfigPatch {
            fsync: Some(false),
            ..ConfigPatch::default()
        };
        patch.env = BTreeMap::from([
            (
                "PATH".into(),
                EnvOp::PrependPath {
                    separator: ':',
                    value: "/opt/bin".into(),
                },
            ),
            ("DXVK_HUD".into(), EnvOp::Unset),
        ]);
        let msg = ClientMessage {
            id: 7,
            request: Request::SetConfig {
                scope: ConfigScopeRef::Game("celeste".into()),
                patch,
            },
        };
        assert_eq!(round_trip(&msg), msg);
    }

    #[test]
    fn replies_carry_typed_errors() {
        let msg = ServerMessage::Reply {
            id: 1,
            result: Err(SableError::not_found("game", "nope")),
        };
        assert_eq!(round_trip(&msg), msg);
        let ok = ServerMessage::Reply {
            id: 2,
            result: Ok(Response::Game(Box::new(GameDetail {
                game: Game::new("X", RunnerKind::Emulator("dolphin".into()), "gc_wii", 1),
                targets: vec![],
                sessions: vec![],
                categories: vec![],
                snapshots: vec![],
                media: vec![],
                sources: vec![],
                metadata: None,
                achievements: vec![],
            }))),
        };
        assert_eq!(round_trip(&ok), ok);
    }

    #[test]
    fn log_events_round_trip() {
        let msg = ServerMessage::Event(Event::Log {
            session: SessionId::new(),
            lines: vec![LogLine {
                seq: 1,
                ts_ms: 5,
                stream: LogStream::Stderr,
                text: "fixme:d3d:wined3d_guess_card".into(),
            }],
        });
        assert_eq!(round_trip(&msg), msg);
    }
}
