use std::collections::HashMap;

use rusqlite::{Connection, Row, params};
use sable_core::GameId;
use sable_core::records::Achievement;

use crate::Result;
use crate::sql::{decode, query_list};

const COLS: &str = "game_id, provider, external_id, name, description, icon_url, unlocked, \
                    unlocked_at, rarity_percent, hidden";

fn map_row(r: &Row<'_>) -> rusqlite::Result<Achievement> {
    Ok(Achievement {
        game_id: decode(r, 0, str::parse)?,
        provider: r.get(1)?,
        external_id: r.get(2)?,
        name: r.get(3)?,
        description: r.get(4)?,
        icon_url: r.get(5)?,
        unlocked: r.get(6)?,
        unlocked_at: r.get(7)?,
        rarity_percent: r.get::<_, Option<f64>>(8)?.map(|v| v as f32),
        hidden: r.get(9)?,
    })
}

pub fn replace_for_provider(
    conn: &Connection,
    game_id: GameId,
    provider: &str,
    items: &[Achievement],
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare_cached(&format!(
        "INSERT INTO game_achievements ({COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
         ON CONFLICT (game_id, provider, external_id) DO UPDATE SET \
         name = excluded.name, \
         description = COALESCE(excluded.description, description), \
         icon_url = COALESCE(excluded.icon_url, icon_url), \
         unlocked = excluded.unlocked, \
         unlocked_at = CASE WHEN excluded.unlocked = 1 THEN COALESCE(excluded.unlocked_at, unlocked_at) ELSE NULL END, \
         rarity_percent = COALESCE(excluded.rarity_percent, rarity_percent), \
         hidden = excluded.hidden"
    ))?;
    let gid = game_id.to_string();
    let mut keep = std::collections::HashSet::with_capacity(items.len());
    for item in items {
        keep.insert(item.external_id.as_str());
        stmt.execute(params![
            gid,
            provider,
            item.external_id,
            item.name,
            item.description,
            item.icon_url,
            item.unlocked,
            item.unlocked_at,
            item.rarity_percent.map(f64::from),
            item.hidden,
        ])?;
    }
    let existing: Vec<String> = query_list(
        conn,
        "SELECT external_id FROM game_achievements WHERE game_id = ?1 AND provider = ?2",
        params![&gid, provider],
        |r| r.get(0),
    )?;
    let mut del = conn.prepare_cached(
        "DELETE FROM game_achievements WHERE game_id = ?1 AND provider = ?2 AND external_id = ?3",
    )?;
    for ext in existing {
        if !keep.contains(ext.as_str()) {
            del.execute(params![&gid, provider, ext])?;
        }
    }
    Ok(())
}

pub fn clear_for_provider(conn: &Connection, provider: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM game_achievements WHERE provider = ?1",
        params![provider],
    )?;
    Ok(())
}

pub fn list_for_game(conn: &Connection, game_id: GameId) -> Result<Vec<Achievement>> {
    query_list(
        conn,
        &format!(
            "SELECT {COLS} FROM game_achievements WHERE game_id = ?1 \
             ORDER BY unlocked DESC, unlocked_at DESC, name ASC"
        ),
        [game_id.to_string()],
        map_row,
    )
}

pub fn counts_by_game(conn: &Connection) -> Result<HashMap<GameId, (u32, u32)>> {
    let rows = query_list(
        conn,
        "SELECT game_id, SUM(unlocked), COUNT(*) FROM game_achievements GROUP BY game_id",
        [],
        |r| {
            Ok((
                decode(r, 0, str::parse)?,
                (
                    u32::try_from(r.get::<_, i64>(1)?.max(0)).unwrap_or(u32::MAX),
                    u32::try_from(r.get::<_, i64>(2)?.max(0)).unwrap_or(u32::MAX),
                ),
            ))
        },
    )?;
    Ok(rows.into_iter().collect())
}
