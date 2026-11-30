use rusqlite::{Connection, params};
use sable_core::GameId;
use sable_core::records::{MediaAsset, MediaKind};

use crate::Result;
use crate::sql::*;

table_model!(MediaAsset, "media_assets", [
    game_id: str, kind: str, local_path: path, width: raw, height: raw,
    accent_oklch: json_opt, secondary_oklch: json_opt, source: raw
]);

pub fn upsert(conn: &Connection, asset: &MediaAsset) -> Result<()> {
    let sql = format!(
        "{} ON CONFLICT (game_id, kind) DO UPDATE SET local_path = excluded.local_path, \
         width = excluded.width, height = excluded.height, accent_oklch = excluded.accent_oklch, \
         secondary_oklch = excluded.secondary_oklch, source = excluded.source",
        T.insert_sql()
    );
    row_exec(conn, &sql, asset, None)?;
    Ok(())
}

pub fn get(conn: &Connection, game_id: GameId, kind: MediaKind) -> Result<Option<MediaAsset>> {
    T.one(
        conn,
        "WHERE game_id = ?1 AND kind = ?2",
        params![game_id.to_string(), kind.as_str()],
    )
}

crud_fns!(list_for_game "" => MediaAsset;);

pub fn list_by_kind(conn: &Connection, kind: MediaKind) -> Result<Vec<MediaAsset>> {
    T.many(conn, "WHERE kind = ?1", [kind.as_str()])
}
