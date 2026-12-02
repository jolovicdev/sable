use camino::{Utf8Path, Utf8PathBuf};
use rusqlite::Connection;

use crate::{DbError, Result};

const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../migrations/0001_initial.sql")),
    (2, include_str!("../migrations/0002_session_kind.sql")),
    (
        3,
        include_str!("../migrations/0003_managed_install_dir.sql"),
    ),
    (4, include_str!("../migrations/0004_drop_unused_tables.sql")),
    (
        5,
        include_str!("../migrations/0005_metadata_and_achievements.sql"),
    ),
    (
        6,
        include_str!("../migrations/0006_session_effective_home.sql"),
    ),
];

/// Location of the safety copy written before migrating `db_path` to `version`.
pub fn backup_path_for(db_path: &Utf8Path, version: i64) -> Utf8PathBuf {
    let name = db_path.file_name().unwrap_or("library.db");
    db_path.with_file_name(format!("{name}.pre-v{version}.bak"))
}

/// Blocks until no other handle is setting up `db_path`; the returned file holds the
/// lock until dropped.
pub(crate) fn exclusive(db_path: &Utf8Path) -> Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    let name = db_path.file_name().unwrap_or("library.db");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(db_path.with_file_name(format!("{name}.lock")))?;
    // SAFETY: flock only takes a lock on a descriptor this function owns.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(file)
}

pub(crate) fn run(conn: &mut Connection, db_path: &Utf8Path) -> Result<()> {
    run_with(conn, db_path, MIGRATIONS)
}

fn run_with(conn: &mut Connection, db_path: &Utf8Path, migrations: &[(i64, &str)]) -> Result<()> {
    let latest = migrations.last().map_or(0, |(v, _)| *v);
    let current: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > latest {
        return Err(DbError::SchemaTooNew {
            found: current,
            supported: latest,
        });
    }
    if current == latest {
        return Ok(());
    }
    if current > 0 {
        let backup = backup_path_for(db_path, latest);
        if backup.exists() {
            std::fs::remove_file(&backup)?;
        }
        conn.execute("VACUUM INTO ?1", [backup.as_str()])?;
        tracing::info!(%backup, from = current, to = latest, "backed up database before migration");
    }
    for (version, sql) in migrations.iter().filter(|(v, _)| *v > current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
        tracing::info!(version, "applied database migration");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT NOT NULL) STRICT;";
    const V2: &str = "ALTER TABLE t ADD COLUMN extra TEXT;";

    #[test]
    fn existing_database_is_backed_up_before_migrating() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("library.db")).unwrap();
        let mut conn = Connection::open(&path).unwrap();
        run_with(&mut conn, &path, &[(1, V1)]).unwrap();
        conn.execute("INSERT INTO t (name) VALUES ('kept')", [])
            .unwrap();
        assert!(!backup_path_for(&path, 1).exists());

        run_with(&mut conn, &path, &[(1, V1), (2, V2)]).unwrap();
        let ver = |c: &Connection| -> i64 {
            c.pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap()
        };
        assert_eq!(ver(&conn), 2);
        let bak = Connection::open(backup_path_for(&path, 2)).unwrap();
        let name: String = bak
            .query_row("SELECT name FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!((name.as_str(), ver(&bak)), ("kept", 1));
    }

    #[test]
    fn newer_schema_is_rejected() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        let err = run_with(&mut conn, Utf8Path::new(":memory:"), &[(1, V1)]).unwrap_err();
        assert!(matches!(
            err,
            DbError::SchemaTooNew {
                found: 99,
                supported: 1
            }
        ));
    }
}
