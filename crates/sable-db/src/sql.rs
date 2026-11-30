//! Column conversion, table mapping and query helpers shared by the repositories.

use std::error::Error;

use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Params, Row};

use crate::Result;

fn conv_err(idx: usize, err: impl Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, Box::new(err))
}

pub(crate) fn decode<T, E: Error + Send + Sync + 'static>(
    r: &Row<'_>,
    i: usize,
    f: impl FnOnce(&str) -> std::result::Result<T, E>,
) -> rusqlite::Result<T> {
    f(&r.get::<_, String>(i)?).map_err(|e| conv_err(i, e))
}

pub(crate) fn decode_opt<T, E: Error + Send + Sync + 'static>(
    r: &Row<'_>,
    i: usize,
    f: impl FnOnce(&str) -> std::result::Result<T, E>,
) -> rusqlite::Result<Option<T>> {
    r.get::<_, Option<String>>(i)?
        .map(|t| f(&t).map_err(|e| conv_err(i, e)))
        .transpose()
}

pub(crate) fn exec(conn: &Connection, sql: &str, params: impl Params) -> Result<()> {
    conn.execute(sql, params)?;
    Ok(())
}

pub(crate) fn query_opt<T>(
    conn: &Connection,
    sql: &str,
    params: impl Params,
    f: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Option<T>> {
    Ok(conn.query_row(sql, params, f).optional()?)
}

pub(crate) fn query_list<T>(
    conn: &Connection,
    sql: &str,
    params: impl Params,
    f: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(params, f)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) struct Table<T> {
    pub name: &'static str,
    pub cols: &'static str,
    pub map: fn(&Row<'_>) -> rusqlite::Result<T>,
}

impl<T> Table<T> {
    pub(crate) fn one(&self, conn: &Connection, clause: &str, p: impl Params) -> Result<Option<T>> {
        let sql = format!("SELECT {} FROM {} {clause}", self.cols, self.name);
        query_opt(conn, &sql, p, self.map)
    }

    pub(crate) fn many(&self, conn: &Connection, clause: &str, p: impl Params) -> Result<Vec<T>> {
        let sql = format!("SELECT {} FROM {} {clause}", self.cols, self.name);
        query_list(conn, &sql, p, self.map)
    }

    pub(crate) fn insert_sql(&self) -> String {
        let q = vec!["?"; self.cols.split(',').count()].join(",");
        format!("INSERT INTO {} ({}) VALUES ({q})", self.name, self.cols)
    }
}

macro_rules! col_read {
    ($r:expr, $i:expr, raw) => {
        $r.get($i)?
    };
    ($r:expr, $i:expr, str) => {
        $crate::sql::decode($r, $i, str::parse)?
    };
    ($r:expr, $i:expr, db) => {
        $crate::sql::decode($r, $i, str::parse)?
    };
    ($r:expr, $i:expr, str_opt) => {
        $crate::sql::decode_opt($r, $i, str::parse)?
    };
    ($r:expr, $i:expr, path) => {
        $r.get::<_, String>($i)?.into()
    };
    ($r:expr, $i:expr, path_opt) => {
        $r.get::<_, Option<String>>($i)?.map(Into::into)
    };
    ($r:expr, $i:expr, json) => {
        $crate::sql::decode($r, $i, |s| serde_json::from_str(s))?
    };
    ($r:expr, $i:expr, json_opt) => {
        $crate::sql::decode_opt($r, $i, |s| serde_json::from_str(s))?
    };
}
pub(crate) use col_read;

macro_rules! col_val {
    ($v:expr, raw) => {
        $v
    };
    ($v:expr, str) => {
        $v.to_string()
    };
    ($v:expr, db) => {
        $v.as_db()
    };
    ($v:expr, str_opt) => {
        $v.as_ref().map(ToString::to_string)
    };
    ($v:expr, path) => {
        $v.as_str()
    };
    ($v:expr, path_opt) => {
        $v.as_ref().map(|p| p.as_str())
    };
    ($v:expr, json) => {
        serde_json::to_string(&$v)?
    };
    ($v:expr, json_opt) => {
        $v.as_ref().map(serde_json::to_string).transpose()?
    };
}
pub(crate) use col_val;

macro_rules! table_model {
    (@norm $ty:ident $tbl:literal [$($acc:tt)*]) => {
        $crate::sql::table_model!(@emit $ty $tbl [$($acc)*]);
    };
    (@norm $ty:ident $tbl:literal [$($acc:tt)*] $col:ident => $field:ident : $kind:ident $(, $($rest:tt)*)?) => {
        $crate::sql::table_model!(@norm $ty $tbl [$($acc)* ($col, $field, $kind)] $($($rest)*)?);
    };
    (@norm $ty:ident $tbl:literal [$($acc:tt)*] $col:ident : $kind:ident $(, $($rest:tt)*)?) => {
        $crate::sql::table_model!(@norm $ty $tbl [$($acc)* ($col, $col, $kind)] $($($rest)*)?);
    };
    ($ty:ident, $tbl:literal, [$($cols:tt)*]) => {
        $crate::sql::table_model!(@norm $ty $tbl [] $($cols)*);
    };
    (@emit $ty:ident $tbl:literal [($c0:ident, $f0:ident, $k0:ident) $(($c:ident, $f:ident, $k:ident))*]) => {
        const T: $crate::sql::Table<$ty> = $crate::sql::Table {
            name: $tbl,
            cols: concat!(stringify!($c0), $(", ", stringify!($c)),*),
            map: from_row,
        };
        #[allow(unused_assignments)]
        fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<$ty> {
            let mut i = 0usize;
            Ok($ty {
                $f0: { let v = $crate::sql::col_read!(r, i, $k0); i += 1; v },
                $($f: { let v = $crate::sql::col_read!(r, i, $k); i += 1; v },)*
            })
        }
        fn row_exec(conn: &rusqlite::Connection, sql: &str, v: &$ty, limit: Option<usize>) -> crate::Result<usize> {
            let p = rusqlite::params![$crate::sql::col_val!(v.$f0, $k0), $($crate::sql::col_val!(v.$f, $k),)*];
            Ok(conn.execute(sql, match limit { Some(n) => &p[..n], None => p })?)
        }
    };
}
pub(crate) use table_model;

macro_rules! crud_fns {
    ($(insert $ins_ty:ty;)? $(get $id:ty => $ty:ty;)? $(delete $del_id:ty;)? $(list_all $all_ord:literal => $all_ty:ty;)? $(list_for_game $g_ord:literal => $g_ty:ty;)?) => {
        $(pub fn insert(conn: &rusqlite::Connection, v: &$ins_ty) -> crate::Result<()> { row_exec(conn, &T.insert_sql(), v, None)?; Ok(()) })?
        $(pub fn get(conn: &rusqlite::Connection, id: $id) -> crate::Result<Option<$ty>> { T.one(conn, "WHERE id = ?1", [id.to_string()]) })?
        $(pub fn delete(conn: &rusqlite::Connection, id: $del_id) -> crate::Result<bool> {
            Ok(conn.execute(&format!("DELETE FROM {} WHERE id = ?1", T.name), [id.to_string()])? == 1)
        })?
        $(pub fn list_all(conn: &rusqlite::Connection) -> crate::Result<Vec<$all_ty>> { T.many(conn, $all_ord, []) })?
        $(pub fn list_for_game(conn: &rusqlite::Connection, game_id: sable_core::GameId) -> crate::Result<Vec<$g_ty>> {
            T.many(conn, concat!("WHERE game_id = ?1 ", $g_ord), [game_id.to_string()])
        })?
    };
}
pub(crate) use crud_fns;
