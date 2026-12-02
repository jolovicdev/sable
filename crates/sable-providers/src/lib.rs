//! Store providers and importers for existing game libraries.

pub mod achievements;
pub mod cli_stores;
pub mod gog;
pub mod heroic;
pub mod itch;
pub mod lutris;
pub mod metadata;
pub mod model;
pub mod secrets;
pub mod steam;
pub mod store;
pub mod vdf;

pub use model::{ImportReport, ImportedGame};

use camino::{Utf8Path, Utf8PathBuf};
use serde_json::Value;

pub(crate) fn json_arr(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

pub(crate) fn json_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str()
}

pub(crate) fn read_json(path: &Utf8Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(crate) fn xdg_dir(var: &str, home: &Utf8Path, fallback: &str) -> Utf8PathBuf {
    std::env::var(var)
        .ok()
        .filter(|v| !v.is_empty())
        .map(Utf8PathBuf::from)
        .unwrap_or_else(|| home.join(fallback))
}
