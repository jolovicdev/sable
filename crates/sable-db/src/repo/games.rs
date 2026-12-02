use rusqlite::{Connection, params};
use sable_core::{Game, GameId, InstallState};

use crate::Result;
use crate::sql::*;

table_model!(Game, "games", [
    id: str, slug: raw, title: raw, sort_title: raw, runner_kind: str, platform: raw,
    install_state: str, install_dir: path_opt, default_target_id: str_opt, release_year: raw,
    playtime_seconds: raw, last_played_at: raw, installed_at: raw, favorite: raw, hidden: raw,
    umu_id: raw, discord_app_id: raw, notes: raw, updated_at: raw, install_dir_managed: raw,
    created_at: raw
]);

crud_fns!(insert Game; get GameId => Game; delete GameId;);

/// Replaces every mutable column of an existing row. Returns whether a row was updated.
pub fn update(conn: &Connection, game: &Game) -> Result<bool> {
    let sql = "UPDATE games SET slug=?2, title=?3, sort_title=?4, runner_kind=?5, platform=?6, \
         install_state=?7, install_dir=?8, default_target_id=?9, release_year=?10, \
         playtime_seconds=?11, last_played_at=?12, installed_at=?13, favorite=?14, hidden=?15, \
         umu_id=?16, discord_app_id=?17, notes=?18, updated_at=?19, install_dir_managed=?20 \
         WHERE id=?1";
    Ok(row_exec(conn, sql, game, Some(20))? == 1)
}

pub fn get_by_slug(conn: &Connection, slug: &str) -> Result<Option<Game>> {
    T.one(conn, "WHERE slug = ?1", [slug])
}

/// All games ordered by sort title.
pub fn list(conn: &Connection) -> Result<Vec<Game>> {
    T.many(conn, "ORDER BY sort_title, slug", [])
}

pub fn count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM games", [], |r| r.get(0))?)
}

/// Adds finished session time and records when the game was last played.
pub fn add_playtime(conn: &Connection, id: GameId, seconds: i64, played_at: i64) -> Result<()> {
    let sql = "UPDATE games SET playtime_seconds = playtime_seconds + ?2, \
         last_played_at = MAX(COALESCE(last_played_at, 0), ?3), updated_at = ?3 WHERE id = ?1";
    exec(
        conn,
        sql,
        params![id.to_string(), seconds.max(0), played_at],
    )
}

pub fn set_install_state(
    conn: &Connection,
    id: GameId,
    state: InstallState,
    now: i64,
) -> Result<()> {
    let sql = "UPDATE games SET install_state = ?2, updated_at = ?3, \
         installed_at = CASE WHEN ?2 = 'installed' THEN COALESCE(installed_at, ?3) ELSE installed_at END \
         WHERE id = ?1";
    exec(conn, sql, params![id.to_string(), state.as_str(), now])
}

pub fn set_favorite(conn: &Connection, id: GameId, favorite: bool, now: i64) -> Result<bool> {
    let sql = "UPDATE games SET favorite = ?2, updated_at = ?3 WHERE id = ?1";
    Ok(conn.execute(sql, params![id.to_string(), favorite, now])? == 1)
}

pub fn set_release_year_if_unset(
    conn: &Connection,
    id: GameId,
    year: i32,
    updated_at: i64,
) -> Result<bool> {
    let sql = "UPDATE games SET release_year = ?2, updated_at = ?3 WHERE id = ?1 AND release_year IS NULL";
    Ok(conn.execute(sql, params![id.to_string(), year, updated_at])? == 1)
}

/// `base` if unused, otherwise `base-2`, `base-3`, ...
pub fn unique_slug(conn: &Connection, base: &str) -> Result<String> {
    let mut stmt = conn.prepare_cached("SELECT 1 FROM games WHERE slug = ?1")?;
    if !stmt.exists([base])? {
        return Ok(base.to_string());
    }
    let mut n = 2u64;
    loop {
        let candidate = format!("{base}-{n}");
        if !stmt.exists([&candidate])? {
            return Ok(candidate);
        }
        n += 1;
    }
}
