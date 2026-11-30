use std::collections::BTreeMap;

use camino::Utf8PathBuf;
use sable_core::EnvOp;
use sable_core::records::MediaKind;
use serde::{Deserialize, Serialize};

/// A game found in another launcher's library, ready to be written to Sable's database.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportedGame {
    pub title: String,
    pub slug: String,
    /// Sable runner string (`proton-umu`, `wine`, `linux-native`, `steam`, `emulator:<id>`).
    pub runner: String,
    pub platform: String,
    pub installed: bool,
    pub install_dir: Option<Utf8PathBuf>,
    pub executable: Option<String>,
    pub args: Vec<String>,
    pub working_dir: Option<Utf8PathBuf>,
    pub prefix: Option<Utf8PathBuf>,
    pub win32: bool,
    /// Requested runtime (for example `GE-Proton9-27`), if the source launcher pinned one.
    pub runtime: Option<String>,
    pub playtime_seconds: i64,
    pub last_played_at: Option<i64>,
    pub installed_at: Option<i64>,
    pub release_year: Option<i32>,
    pub favorite: bool,
    pub hidden: bool,
    pub categories: Vec<String>,
    pub env: BTreeMap<String, EnvOp>,
    /// Store provider and id, e.g. `("gog", "1207658924")`.
    pub source: (String, String),
    pub media: Vec<(MediaKind, Utf8PathBuf)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    pub games: Vec<ImportedGame>,
    /// Problems with individual entries that were skipped.
    pub warnings: Vec<String>,
}
