use rusqlite::{Connection, params};
use sable_core::records::Session;
use sable_core::{GameId, SessionId, SessionState};

use crate::Result;
use crate::sql::*;

table_model!(Session, "sessions", [
    id: str, game_id: str, target_id: str_opt, state: str, cgroup_unit: raw, shim_pid: raw,
    boot_id: raw, started_at: raw, ended_at: raw, duration_seconds: raw, exit_code: raw,
    failure_reason: raw, log_path: path, kind: db, effective_home: path_opt
]);

crud_fns!(insert Session; get SessionId => Session;);

pub fn set_state(conn: &Connection, id: SessionId, state: SessionState) -> Result<()> {
    exec(
        conn,
        "UPDATE sessions SET state = ?2 WHERE id = ?1",
        params![id.to_string(), state.as_str()],
    )
}

pub fn set_supervision(
    conn: &Connection,
    id: SessionId,
    cgroup_unit: Option<&str>,
    shim_pid: Option<i32>,
) -> Result<()> {
    let sql = "UPDATE sessions SET cgroup_unit = ?2, shim_pid = ?3 WHERE id = ?1";
    exec(conn, sql, params![id.to_string(), cgroup_unit, shim_pid])
}

/// Final outcome of a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub state: SessionState,
    pub ended_at: i64,
    pub duration_seconds: i64,
    pub exit_code: Option<i32>,
    pub failure_reason: Option<String>,
}

pub fn finish(conn: &Connection, id: SessionId, c: &Completion) -> Result<()> {
    let sql = "UPDATE sessions SET state = ?2, ended_at = ?3, duration_seconds = ?4, \
         exit_code = ?5, failure_reason = ?6 WHERE id = ?1";
    exec(
        conn,
        sql,
        params![
            id.to_string(),
            c.state.as_str(),
            c.ended_at,
            c.duration_seconds,
            c.exit_code,
            c.failure_reason
        ],
    )
}

/// Sessions that never reached a terminal state, oldest first.
pub fn list_unfinished(conn: &Connection) -> Result<Vec<Session>> {
    T.many(
        conn,
        "WHERE state NOT IN ('exited', 'failed') ORDER BY started_at",
        [],
    )
}

pub fn list_for_game(conn: &Connection, game_id: GameId, limit: u32) -> Result<Vec<Session>> {
    let clause = "WHERE game_id = ?1 ORDER BY started_at DESC, id DESC LIMIT ?2";
    T.many(conn, clause, params![game_id.to_string(), limit])
}

pub fn latest_for_game(conn: &Connection, game_id: GameId) -> Result<Option<Session>> {
    Ok(list_for_game(conn, game_id, 1)?.into_iter().next())
}
