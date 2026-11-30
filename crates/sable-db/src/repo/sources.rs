use rusqlite::{Connection, params};
use sable_core::records::GameSource;

use crate::Result;
use crate::sql::*;

table_model!(GameSource, "game_sources", [
    id: str, game_id: str, provider: raw, external_id: raw, metadata_json => metadata: json
]);

/// Inserts the source, or refreshes metadata when `(provider, external_id)` already exists.
pub fn upsert(conn: &Connection, source: &GameSource) -> Result<()> {
    let sql = format!(
        "{} ON CONFLICT (provider, external_id) DO UPDATE SET metadata_json = excluded.metadata_json",
        T.insert_sql()
    );
    row_exec(conn, &sql, source, None)?;
    Ok(())
}

pub fn find(conn: &Connection, provider: &str, external_id: &str) -> Result<Option<GameSource>> {
    T.one(
        conn,
        "WHERE provider = ?1 AND external_id = ?2",
        params![provider, external_id],
    )
}

crud_fns!(list_all "" => GameSource; list_for_game "" => GameSource;);
