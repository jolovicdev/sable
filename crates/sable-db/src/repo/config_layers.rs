use std::collections::HashMap;

use rusqlite::{Connection, params};
use sable_core::{ConfigPatch, GameId};

use crate::Result;
use crate::sql::{decode, exec, query_list, query_opt};

/// All configuration layers fetched in a single query.
#[derive(Clone, Debug, Default)]
pub struct AllConfigLayers {
    pub global: Option<ConfigPatch>,
    pub runners: HashMap<String, ConfigPatch>,
    pub games: HashMap<GameId, ConfigPatch>,
}

/// Owner of a stored configuration layer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ConfigScope {
    Global,
    Runner(String),
    Game(GameId),
}

impl ConfigScope {
    fn kind_key(&self) -> (&'static str, String) {
        match self {
            Self::Global => ("global", "global".into()),
            Self::Runner(key) => ("runner", key.clone()),
            Self::Game(id) => ("game", id.to_string()),
        }
    }
}

pub fn get(conn: &Connection, scope: &ConfigScope) -> Result<Option<ConfigPatch>> {
    let (kind, key) = scope.kind_key();
    let sql = "SELECT patch_json FROM config_layers WHERE scope_kind = ?1 AND scope_key = ?2";
    query_opt(conn, sql, params!(kind, key), |r| {
        decode(r, 0, |s| serde_json::from_str(s))
    })
}

/// Fetches global, runner, and per-game configuration layers in a single SQL query.
pub fn list_all(conn: &Connection) -> Result<AllConfigLayers> {
    let rows: Vec<(String, String, ConfigPatch)> = query_list(
        conn,
        "SELECT scope_kind, scope_key, patch_json FROM config_layers",
        [],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                decode(r, 2, |s| serde_json::from_str(s))?,
            ))
        },
    )?;
    let mut out = AllConfigLayers::default();
    for (kind, key, patch) in rows {
        match kind.as_str() {
            "global" => out.global = Some(patch),
            "runner" => {
                out.runners.insert(key, patch);
            }
            "game" => {
                if let Ok(id) = key.parse::<GameId>() {
                    out.games.insert(id, patch);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Stores a layer, deleting the row when the patch is empty.
pub fn put(conn: &Connection, scope: &ConfigScope, patch: &ConfigPatch, now: i64) -> Result<()> {
    let (kind, key) = scope.kind_key();
    if patch.is_empty() {
        let sql = "DELETE FROM config_layers WHERE scope_kind = ?1 AND scope_key = ?2";
        return exec(conn, sql, params!(kind, key));
    }
    let sql = "INSERT INTO config_layers (scope_kind, scope_key, patch_json, updated_at) \
         VALUES (?1, ?2, ?3, ?4) ON CONFLICT (scope_kind, scope_key) DO UPDATE SET \
         patch_json = excluded.patch_json, updated_at = excluded.updated_at";
    exec(
        conn,
        sql,
        params!(kind, key, serde_json::to_string(patch)?, now),
    )
}

/// Game layers are keyed by id without a foreign key, so they are removed explicitly.
pub fn delete_for_game(conn: &Connection, game_id: GameId) -> Result<()> {
    let sql = "DELETE FROM config_layers WHERE scope_kind = 'game' AND scope_key = ?1";
    exec(conn, sql, [game_id.to_string()])
}
