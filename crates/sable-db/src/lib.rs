//! SQLite persistence for `sabled` (one dedicated writer thread + pooled WAL readers).

mod migrate;
pub mod repo;
mod sql;

use std::sync::{Arc, Mutex};

use camino::{Utf8Path, Utf8PathBuf};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use sable_core::SableError;
use tokio::sync::{Semaphore, mpsc, oneshot};

pub use migrate::backup_path_for;

const READER_POOL_SIZE: usize = 4;
const WRITE_QUEUE_DEPTH: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("invalid JSON in database: {0}")]
    Json(#[from] serde_json::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database schema version {found} is newer than this build supports ({supported})")]
    SchemaTooNew { found: i64, supported: i64 },
    #[error("database writer has shut down")]
    Closed,
    #[error("{0}")]
    Domain(#[from] SableError),
}

impl From<DbError> for SableError {
    fn from(err: DbError) -> Self {
        match err {
            DbError::Domain(inner) => inner,
            DbError::Io(io) => SableError::io(io),
            other => SableError::Database {
                message: other.to_string(),
            },
        }
    }
}

pub type Result<T, E = DbError> = std::result::Result<T, E>;
type WriteJob = Box<dyn FnOnce(&mut Connection) + Send>;

/// Handle to the library database. Cheap to clone.
#[derive(Clone)]
pub struct Db {
    inner: Arc<Inner>,
}

struct Inner {
    path: Utf8PathBuf,
    writer: mpsc::Sender<WriteJob>,
    readers: Mutex<Vec<Connection>>,
    read_permits: Semaphore,
}

fn set_pragmas(conn: &Connection, extras: &[(&str, &str)]) -> Result<()> {
    // First, so that switching the journal mode waits for other connections too.
    conn.pragma_update(None, "busy_timeout", 5000)?;
    for &(k, v) in extras
        .iter()
        .chain(&[("foreign_keys", "ON"), ("temp_store", "MEMORY")])
    {
        conn.pragma_update(None, k, v)?;
    }
    Ok(())
}

/// Applies the per-connection settings every Sable connection uses.
pub fn configure_connection(conn: &Connection) -> Result<()> {
    set_pragmas(conn, &[("journal_mode", "WAL"), ("synchronous", "NORMAL")])
}

fn open_reader(path: &Utf8Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    set_pragmas(&conn, &[])?;
    Ok(conn)
}

impl Db {
    /// Opens (creating if needed) the database at `path` and applies pending migrations.
    pub fn open(path: impl AsRef<Utf8Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent().filter(|p| !p.as_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(&path)?;
        {
            // Handles opening a fresh or outdated database would otherwise race to
            // apply the same migrations; they take turns and later ones find it current.
            let _turn = migrate::exclusive(&path)?;
            configure_connection(&conn)?;
            migrate::run(&mut conn, &path)?;
        }

        let (writer, mut rx) = mpsc::channel::<WriteJob>(WRITE_QUEUE_DEPTH);
        std::thread::Builder::new()
            .name("sable-db-writer".into())
            .spawn(move || {
                while let Some(job) = rx.blocking_recv() {
                    job(&mut conn);
                }
            })?;

        Ok(Self {
            inner: Arc::new(Inner {
                path,
                writer,
                readers: Mutex::new(Vec::new()),
                read_permits: Semaphore::new(READER_POOL_SIZE),
            }),
        })
    }

    /// Runs `f` inside an immediate transaction on the writer thread and commits on success.
    pub async fn write<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Transaction<'_>) -> Result<R> + Send + 'static,
        R: Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        let job: WriteJob = Box::new(move |conn| {
            let res = (|| {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let val = f(&tx)?;
                tx.commit()?;
                Ok(val)
            })();
            let _ = reply_tx.send(res);
        });
        self.inner
            .writer
            .send(job)
            .await
            .map_err(|_| DbError::Closed)?;
        reply_rx.await.map_err(|_| DbError::Closed)?
    }

    /// Runs `f` on a pooled read-only connection.
    pub async fn read<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R> + Send + 'static,
        R: Send + 'static,
    {
        let _permit = self
            .inner
            .read_permits
            .acquire()
            .await
            .map_err(|_| DbError::Closed)?;
        let pooled = self
            .inner
            .readers
            .lock()
            .map_err(|_| DbError::Closed)?
            .pop();
        let path = self.inner.path.clone();
        // Opening a connection does file I/O, so it happens off the async threads too.
        let (conn, result) = tokio::task::spawn_blocking(move || {
            match pooled.map_or_else(|| open_reader(&path), Ok) {
                Ok(conn) => {
                    let res = f(&conn);
                    (Some(conn), res)
                }
                Err(err) => (None, Err(err)),
            }
        })
        .await
        .map_err(|_| DbError::Closed)?;
        if let Some(conn) = conn
            && let Ok(mut readers) = self.inner.readers.lock()
        {
            readers.push(conn);
        }
        result
    }
}
