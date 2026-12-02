use std::collections::HashMap;

use rusqlite::Connection;
use sable_core::GameId;
use sable_core::records::GameMetadata;

use crate::Result;
use crate::sql::*;

table_model!(GameMetadata, "game_metadata", [
    game_id: str,
    summary: raw,
    developers_json => developers: json,
    publishers_json => publishers: json,
    genres_json => genres: json,
    metacritic_score: raw,
    protondb_tier: raw,
    protondb_confidence: raw,
    steam_deck_status: raw,
    steam_appid: raw,
    source: raw,
    updated_at: raw
]);

pub fn upsert(conn: &Connection, meta: &GameMetadata) -> Result<()> {
    let sql = format!(
        "{} ON CONFLICT (game_id) DO UPDATE SET \
         summary = excluded.summary, \
         developers_json = excluded.developers_json, \
         publishers_json = excluded.publishers_json, \
         genres_json = excluded.genres_json, \
         metacritic_score = excluded.metacritic_score, \
         protondb_tier = excluded.protondb_tier, \
         protondb_confidence = excluded.protondb_confidence, \
         steam_deck_status = excluded.steam_deck_status, \
         steam_appid = excluded.steam_appid, \
         source = excluded.source, \
         updated_at = excluded.updated_at",
        T.insert_sql()
    );
    row_exec(conn, &sql, meta, None)?;
    Ok(())
}

pub fn get(conn: &Connection, game_id: GameId) -> Result<Option<GameMetadata>> {
    T.one(conn, "WHERE game_id = ?1", [game_id.to_string()])
}

pub fn delete(conn: &Connection, game_id: GameId) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM game_metadata WHERE game_id = ?1",
        [game_id.to_string()],
    )? == 1)
}

pub fn list_all_tiers(conn: &Connection) -> Result<HashMap<GameId, String>> {
    let rows = query_list(
        conn,
        "SELECT game_id, protondb_tier FROM game_metadata WHERE protondb_tier IS NOT NULL",
        [],
        |r| Ok((decode(r, 0, str::parse)?, r.get::<_, String>(1)?)),
    )?;
    Ok(rows.into_iter().collect())
}
