use rusqlite::{Connection, params};
use sable_core::records::Category;
use sable_core::{CategoryId, GameId};

use crate::Result;
use crate::sql::*;

table_model!(Category, "categories", [id: str, name: raw, sort_order: raw]);

/// Returns the category with `name`, creating it if needed.
pub fn ensure(conn: &Connection, name: &str) -> Result<Category> {
    if let Some(existing) = T.one(conn, "WHERE name = ?1", [name])? {
        return Ok(existing);
    }
    let sort_order: i64 = conn.query_row(
        "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM categories",
        [],
        |r| r.get(0),
    )?;
    let cat = Category {
        id: CategoryId::new(),
        name: name.to_string(),
        sort_order,
    };
    row_exec(conn, &T.insert_sql(), &cat, None)?;
    Ok(cat)
}

pub fn list(conn: &Connection) -> Result<Vec<Category>> {
    T.many(conn, "ORDER BY sort_order, name", [])
}

pub fn assign(conn: &Connection, game_id: GameId, category_id: CategoryId) -> Result<()> {
    exec(
        conn,
        "INSERT OR IGNORE INTO game_categories (game_id, category_id) VALUES (?1, ?2)",
        params![game_id.to_string(), category_id.to_string()],
    )
}

pub fn list_for_game(conn: &Connection, game_id: GameId) -> Result<Vec<Category>> {
    let sql = "SELECT c.id, c.name, c.sort_order FROM categories c \
         JOIN game_categories gc ON gc.category_id = c.id \
         WHERE gc.game_id = ?1 ORDER BY c.sort_order, c.name";
    query_list(conn, sql, [game_id.to_string()], from_row)
}

/// Every `(game, category)` membership, for building client-side filters in one query.
pub fn memberships(conn: &Connection) -> Result<Vec<(GameId, CategoryId)>> {
    query_list(
        conn,
        "SELECT game_id, category_id FROM game_categories",
        [],
        |r| Ok((decode(r, 0, str::parse)?, decode(r, 1, str::parse)?)),
    )
}
