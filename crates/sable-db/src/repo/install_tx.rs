use rusqlite::{Connection, params};
use sable_core::TxId;
use sable_core::records::{InstallTransaction, InstallTxState};

use crate::Result;
use crate::sql::*;

table_model!(InstallTransaction, "install_transactions", [
    id: str, game_slug: raw, state: str, plan_json => plan: json, current_step: raw,
    staging_dir: path, target_dir: path, error_text: raw, created_at: raw, updated_at: raw
]);

crud_fns!(insert InstallTransaction; get TxId => InstallTransaction;);

pub fn update_progress(
    conn: &Connection,
    id: TxId,
    state: InstallTxState,
    current_step: i64,
    error_text: Option<&str>,
    now: i64,
) -> Result<()> {
    let sql = "UPDATE install_transactions SET state = ?2, current_step = ?3, error_text = ?4, \
         updated_at = ?5 WHERE id = ?1";
    exec(
        conn,
        sql,
        params![
            id.to_string(),
            state.as_str(),
            current_step,
            error_text,
            now
        ],
    )
}

/// Transactions interrupted before reaching a terminal state.
pub fn list_unfinished(conn: &Connection) -> Result<Vec<InstallTransaction>> {
    T.many(
        conn,
        "WHERE state NOT IN ('completed', 'rolled_back', 'failed') ORDER BY created_at",
        [],
    )
}
