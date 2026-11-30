use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use camino::Utf8PathBuf;
use serde::{Deserialize, Serialize};

use crate::config::EnvOp;
use crate::ids::{GameId, TargetId};

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant,)* }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text,)* }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
        }

        impl std::str::FromStr for $name {
            type Err = crate::game::UnknownVariant;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($text => Ok(Self::$variant),)*
                    other => Err(crate::game::UnknownVariant { kind: stringify!($name), value: other.into() }),
                }
            }
        }
    };
}
pub(crate) use string_enum;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {kind} value {value:?}")]
pub struct UnknownVariant {
    pub kind: &'static str,
    pub value: String,
}

string_enum!(InstallState {
    Uninstalled => "uninstalled",
    Installing => "installing",
    Installed => "installed",
    Broken => "broken",
});

string_enum!(
    /// Lifecycle of a supervised play session.
    SessionState {
        Preparing => "preparing",
        Bootstrapping => "bootstrapping",
        Running => "running",
        Draining => "draining",
        PostExit => "post_exit",
        Exited => "exited",
        Failed => "failed",
    }
);

impl SessionState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Exited | Self::Failed)
    }
}

/// Runner that executes a game, stored as its stable string form.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RunnerKind {
    ProtonUmu,
    Wine,
    LinuxNative,
    Steam,
    Flatpak,
    Emulator(String),
}

impl RunnerKind {
    pub fn as_string(&self) -> String {
        match self {
            Self::ProtonUmu => "proton-umu".into(),
            Self::Wine => "wine".into(),
            Self::LinuxNative => "linux-native".into(),
            Self::Steam => "steam".into(),
            Self::Flatpak => "flatpak".into(),
            Self::Emulator(id) => format!("emulator:{id}"),
        }
    }

    /// Key used for the runner configuration layer.
    pub fn config_key(&self) -> String {
        self.as_string()
    }

    pub fn uses_wine(&self) -> bool {
        matches!(self, Self::ProtonUmu | Self::Wine)
    }
}

impl fmt::Display for RunnerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_string())
    }
}

impl FromStr for RunnerKind {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "proton-umu" => Ok(Self::ProtonUmu),
            "wine" => Ok(Self::Wine),
            "linux-native" => Ok(Self::LinuxNative),
            "steam" => Ok(Self::Steam),
            "flatpak" => Ok(Self::Flatpak),
            _ => match s.strip_prefix("emulator:") {
                Some(id) if !id.is_empty() => Ok(Self::Emulator(id.into())),
                _ => Err(UnknownVariant {
                    kind: "RunnerKind",
                    value: s.into(),
                }),
            },
        }
    }
}

impl Serialize for RunnerKind {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.as_string())
    }
}

impl<'de> Deserialize<'de> for RunnerKind {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Game {
    pub id: GameId,
    pub slug: String,
    pub title: String,
    pub sort_title: String,
    pub runner_kind: RunnerKind,
    pub platform: String,
    pub install_state: InstallState,
    pub install_dir: Option<Utf8PathBuf>,
    /// Sable created `install_dir`, so uninstalling may delete it.
    pub install_dir_managed: bool,
    pub default_target_id: Option<TargetId>,
    pub release_year: Option<i32>,
    pub playtime_seconds: i64,
    pub last_played_at: Option<i64>,
    pub installed_at: Option<i64>,
    pub favorite: bool,
    pub hidden: bool,
    pub umu_id: Option<String>,
    pub discord_app_id: Option<String>,
    pub notes: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Game {
    /// New uninstalled library entry with derived slug and sort key.
    pub fn new(title: &str, runner_kind: RunnerKind, platform: &str, now: i64) -> Self {
        Self {
            id: GameId::new(),
            slug: crate::text::slugify(title),
            title: title.into(),
            sort_title: crate::text::sort_title(title),
            runner_kind,
            platform: platform.into(),
            install_state: InstallState::Uninstalled,
            install_dir: None,
            install_dir_managed: false,
            default_target_id: None,
            release_year: None,
            playtime_seconds: 0,
            last_played_at: None,
            installed_at: None,
            favorite: false,
            hidden: false,
            umu_id: None,
            discord_app_id: None,
            notes: String::new(),
            created_at: now,
            updated_at: now,
        }
    }
}

/// One executable entry point of a game.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchTarget {
    pub id: TargetId,
    pub game_id: GameId,
    pub name: String,
    /// Relative to the game's install directory, or absolute.
    pub executable: Utf8PathBuf,
    pub working_dir: Option<Utf8PathBuf>,
    /// Passed to the process verbatim. Never shell-split.
    pub args: Vec<String>,
    pub env_patch: BTreeMap<String, EnvOp>,
    pub sort_order: i64,
}

impl LaunchTarget {
    pub fn new(game_id: GameId, name: &str, executable: impl Into<Utf8PathBuf>) -> Self {
        Self {
            id: TargetId::new(),
            game_id,
            name: name.into(),
            executable: executable.into(),
            working_dir: None,
            args: Vec::new(),
            env_patch: BTreeMap::new(),
            sort_order: 0,
        }
    }

    /// Executable path resolved against the install directory.
    pub fn resolved_executable(&self, install_dir: Option<&camino::Utf8Path>) -> Utf8PathBuf {
        match install_dir {
            Some(dir) if self.executable.is_relative() => dir.join(&self.executable),
            _ => self.executable.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_kind_round_trips() {
        for t in [
            "proton-umu",
            "wine",
            "linux-native",
            "steam",
            "flatpak",
            "emulator:dolphin",
        ] {
            assert_eq!(t.parse::<RunnerKind>().unwrap().as_string(), t);
        }
        assert!("emulator:".parse::<RunnerKind>().is_err());
        assert!("dosbox".parse::<RunnerKind>().is_err());
    }

    #[test]
    fn session_state_strings_match_schema() {
        assert_eq!(SessionState::PostExit.as_str(), "post_exit");
        assert_eq!(
            "draining".parse::<SessionState>().unwrap(),
            SessionState::Draining
        );
        assert!(SessionState::Failed.is_terminal() && !SessionState::Running.is_terminal());
    }

    #[test]
    fn relative_executables_resolve_against_install_dir() {
        let dir = Some("/games/x".into());
        let rel = LaunchTarget::new(GameId::new(), "Primary", "bin/game.exe");
        let abs = LaunchTarget::new(GameId::new(), "Primary", "/usr/bin/true");
        assert_eq!(
            rel.resolved_executable(dir),
            Utf8PathBuf::from("/games/x/bin/game.exe")
        );
        assert_eq!(
            abs.resolved_executable(dir),
            Utf8PathBuf::from("/usr/bin/true")
        );
    }
}
