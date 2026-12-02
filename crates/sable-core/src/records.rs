//! Persisted records other than games and launch targets.

use camino::Utf8PathBuf;
use serde::{Deserialize, Serialize};

use crate::game::{SessionState, UnknownVariant, string_enum};
use crate::ids::{CategoryId, GameId, LeaseId, SessionId, SnapshotId, SourceId, TargetId, TxId};

string_enum!(LeaseKind {
    PortalInhibit => "portal_inhibit",
    Gamemode => "gamemode",
    PowerProfile => "power_profile",
    TempFile => "temp_file",
    PrefixLock => "prefix_lock",
});

string_enum!(MediaKind {
    Cover => "cover_2x3",
    HeroBanner => "hero_banner",
    Logo => "logo_png",
    Icon => "icon_square",
});

string_enum!(SnapshotTrigger {
    PreLaunch => "pre_launch",
    PostExit => "post_exit",
    Manual => "manual",
    CloudConflict => "cloud_conflict",
});

string_enum!(InstallTxState {
    Planned => "planned",
    Downloading => "downloading",
    Staging => "staging",
    Committing => "committing",
    Completed => "completed",
    RolledBack => "rolled_back",
    Failed => "failed",
});

/// What a session runs: the game, or a Wine tool in the game's prefix.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionKind {
    #[default]
    Game,
    /// `winecfg`, `regedit`, `winetricks`, `console` or `run`.
    Tool(String),
}

impl SessionKind {
    pub fn is_game(&self) -> bool {
        matches!(self, Self::Game)
    }

    pub fn as_db(&self) -> String {
        match self {
            Self::Game => "game".into(),
            Self::Tool(name) => format!("tool:{name}"),
        }
    }
}

impl std::str::FromStr for SessionKind {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "game" {
            return Ok(Self::Game);
        }
        match s.strip_prefix("tool:") {
            Some(name) if !name.is_empty() => Ok(Self::Tool(name.to_string())),
            _ => Err(UnknownVariant {
                kind: "session kind",
                value: s.to_string(),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub game_id: GameId,
    pub kind: SessionKind,
    pub target_id: Option<TargetId>,
    pub state: SessionState,
    pub cgroup_unit: Option<String>,
    pub shim_pid: Option<i32>,
    pub boot_id: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub duration_seconds: i64,
    pub exit_code: Option<i32>,
    pub failure_reason: Option<String>,
    pub log_path: Utf8PathBuf,
    #[serde(default)]
    pub effective_home: Option<Utf8PathBuf>,
}

/// Host-state mutation owned by a session, recorded so it can be rolled back after a crash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub id: LeaseId,
    pub session_id: SessionId,
    pub kind: LeaseKind,
    pub payload: serde_json::Value,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub id: CategoryId,
    pub name: String,
    pub sort_order: i64,
}

/// OKLCH color as `[lightness, chroma, hue_degrees]`.
pub type Oklch = [f32; 3];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaAsset {
    pub game_id: GameId,
    pub kind: MediaKind,
    pub local_path: Utf8PathBuf,
    pub width: u32,
    pub height: u32,
    pub accent_oklch: Option<Oklch>,
    pub secondary_oklch: Option<Oklch>,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveSnapshot {
    pub id: SnapshotId,
    pub game_id: GameId,
    pub session_id: Option<SessionId>,
    pub archive_path: Utf8PathBuf,
    pub byte_size: i64,
    pub sha256: String,
    pub trigger: SnapshotTrigger,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameSource {
    pub id: SourceId,
    pub game_id: GameId,
    pub provider: String,
    pub external_id: String,
    pub metadata: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallTransaction {
    pub id: TxId,
    pub game_slug: String,
    pub state: InstallTxState,
    pub plan: serde_json::Value,
    pub current_step: i64,
    pub staging_dir: Utf8PathBuf,
    pub target_dir: Utf8PathBuf,
    pub error_text: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameMetadata {
    pub game_id: GameId,
    pub summary: Option<String>,
    pub developers: Vec<String>,
    pub publishers: Vec<String>,
    pub genres: Vec<String>,
    pub metacritic_score: Option<i32>,
    pub protondb_tier: Option<String>,
    pub protondb_confidence: Option<String>,
    pub steam_deck_status: Option<String>,
    pub steam_appid: Option<String>,
    pub source: String,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Achievement {
    pub game_id: GameId,
    pub provider: String,
    pub external_id: String,
    pub name: String,
    pub description: Option<String>,
    pub icon_url: Option<String>,
    pub unlocked: bool,
    pub unlocked_at: Option<i64>,
    pub rarity_percent: Option<f32>,
    pub hidden: bool,
}
