//! Host-state leases and desktop D-Bus integrations (idle/suspend inhibition,
//! GameMode registration and power profiles).

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use sable_core::records::{Lease, LeaseKind};
use sable_core::time::unix_now;
use sable_core::{LeaseId, ResolvedConfig, SableError, SessionId};
use sable_db::Db;
use sable_db::repo::leases;
use serde_json::json;
use zbus::zvariant::{OwnedObjectPath, Value};

use crate::state::{Daemon, ensure_parent, lock};

const DESKTOP_CALL_TIMEOUT: Duration = Duration::from_secs(2);
const INHIBIT_SUSPEND_AND_IDLE: u32 = 4 | 8;

enum Inhibitor {
    Portal {
        conn: zbus::Connection,
        handle: OwnedObjectPath,
    },
    ScreenSaver {
        conn: zbus::Connection,
        cookie: u32,
    },
}

#[derive(Default)]
struct Held {
    pending: Option<tokio::task::JoinHandle<()>>,
    inhibitor: Option<Inhibitor>,
    gamemode_pid: Option<i32>,
}

fn held() -> &'static Mutex<HashMap<SessionId, Held>> {
    static MAP: OnceLock<Mutex<HashMap<SessionId, Held>>> = OnceLock::new();
    MAP.get_or_init(Default::default)
}

async fn bounded<T>(fut: impl Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    tokio::time::timeout(DESKTOP_CALL_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| Err(zbus::Error::Failure("no reply from desktop service".into())))
}

pub(crate) async fn dbus_proxy<P>(
    conn: &zbus::Connection,
    dest: &'static str,
    path: P,
    iface: &'static str,
) -> zbus::Result<zbus::Proxy<'static>>
where
    P: TryInto<zbus::zvariant::ObjectPath<'static>>,
    P::Error: Into<zbus::Error>,
{
    zbus::Proxy::new(conn, dest, path, iface).await
}

async fn svc_proxy(
    conn: &zbus::Connection,
    name: &'static str,
) -> zbus::Result<zbus::Proxy<'static>> {
    dbus_proxy(conn, name, format!("/{}", name.replace('.', "/")), name).await
}

async fn power_proxy() -> zbus::Result<zbus::Proxy<'static>> {
    let conn = zbus::Connection::system().await?;
    svc_proxy(&conn, "net.hadess.PowerProfiles").await
}

async fn gamemode_call(method: &str, pid: i32) -> zbus::Result<i32> {
    bounded(async {
        let conn = zbus::Connection::session().await?;
        svc_proxy(&conn, "com.feralinteractive.GameMode")
            .await?
            .call(method, &(pid,))
            .await
    })
    .await
}

pub async fn record(
    db: &Db,
    session: SessionId,
    kind: LeaseKind,
    payload: serde_json::Value,
) -> Result<Lease, SableError> {
    let lease = Lease {
        id: LeaseId::new(),
        session_id: session,
        kind,
        payload,
        created_at: unix_now(),
    };
    let stored = lease.clone();
    db.write(move |tx| leases::insert(tx, &stored)).await?;
    Ok(lease)
}

pub async fn temp_file(
    db: &Db,
    session: SessionId,
    path: &camino::Utf8Path,
    contents: &str,
) -> Result<Lease, SableError> {
    let lease = record(db, session, LeaseKind::TempFile, json!({ "path": path })).await?;
    ensure_parent(path)?;
    std::fs::write(path, contents)?;
    Ok(lease)
}

pub async fn rollback(db: &Db, lease: &Lease) {
    match lease.kind {
        LeaseKind::TempFile => {
            if let Some(path) = lease.payload["path"].as_str()
                && let Err(err) = std::fs::remove_file(path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(%path, %err, "cannot remove session temp file");
            }
        }
        LeaseKind::PowerProfile => {
            if let Some(prev) = lease.payload["previous"].as_str()
                && let Err(err) = bounded(async {
                    power_proxy()
                        .await?
                        .set_property("ActiveProfile", prev)
                        .await
                        .map_err(Into::into)
                })
                .await
            {
                tracing::warn!(%err, "cannot restore power profile");
            }
        }
        LeaseKind::Gamemode | LeaseKind::PortalInhibit | LeaseKind::PrefixLock => {}
    }
    let id = lease.id;
    if let Err(err) = db.write(move |tx| leases::delete(tx, id)).await {
        tracing::warn!(%err, "cannot delete lease row");
    }
}

pub async fn rollback_session(db: &Db, session: SessionId) {
    match db.read(move |c| leases::list_for_session(c, session)).await {
        Ok(rows) => {
            for lease in rows.iter().rev() {
                rollback(db, lease).await;
            }
        }
        Err(err) => tracing::warn!(%err, "cannot list leases"),
    }
}

async fn inhibit(title: &str) -> zbus::Result<Inhibitor> {
    let conn = bounded(zbus::Connection::session()).await?;
    let reason = format!("Playing {title}");
    let portal = bounded(async {
        let p = dbus_proxy(
            &conn,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Inhibit",
        )
        .await?;
        let opts = HashMap::from([("reason", Value::from(reason.as_str()))]);
        p.call::<_, _, OwnedObjectPath>("Inhibit", &("", INHIBIT_SUSPEND_AND_IDLE, opts))
            .await
    })
    .await;
    match portal {
        Ok(handle) => Ok(Inhibitor::Portal { conn, handle }),
        Err(err) => {
            tracing::debug!(%err, "inhibit portal unavailable, using org.freedesktop.ScreenSaver");
            let cookie = bounded(async {
                svc_proxy(&conn, "org.freedesktop.ScreenSaver")
                    .await?
                    .call::<_, _, u32>("Inhibit", &("Sable", reason))
                    .await
            })
            .await?;
            Ok(Inhibitor::ScreenSaver { conn, cookie })
        }
    }
}

async fn acquire_desktop(daemon: Arc<Daemon>, session: SessionId, config: ResolvedConfig) {
    let mut inhibitor = None;
    if config.inhibit_sleep.value == Some(true) {
        let title = daemon
            .live_session(session)
            .map(|s| s.game.title.clone())
            .unwrap_or_default();
        match inhibit(&title).await {
            Ok(found) => {
                let payload = match &found {
                    Inhibitor::Portal { handle, .. } => json!({ "portal_handle": handle.as_str() }),
                    Inhibitor::ScreenSaver { cookie, .. } => json!({ "cookie": cookie }),
                };
                if let Err(err) =
                    record(&daemon.db, session, LeaseKind::PortalInhibit, payload).await
                {
                    tracing::warn!(%err, "cannot record inhibit lease");
                }
                inhibitor = Some(found);
            }
            Err(err) => tracing::debug!(%err, "idle inhibition unavailable"),
        }
    }
    if let Some(profile) = config.power_profile.value {
        let prev = bounded(async {
            power_proxy()
                .await?
                .get_property::<String>("ActiveProfile")
                .await
        })
        .await;
        match prev {
            Ok(previous) if previous != profile.as_str() => {
                let payload = json!({ "previous": previous, "requested": profile.as_str() });
                if record(&daemon.db, session, LeaseKind::PowerProfile, payload)
                    .await
                    .is_ok()
                    && let Err(err) = bounded(async {
                        power_proxy()
                            .await?
                            .set_property("ActiveProfile", profile.as_str())
                            .await
                            .map_err(Into::into)
                    })
                    .await
                {
                    tracing::warn!(%err, "cannot change power profile");
                }
            }
            Ok(_) => {}
            Err(err) => tracing::debug!(%err, "power profiles unavailable"),
        }
    }
    lock(held()).entry(session).or_default().inhibitor = inhibitor;
}

pub fn acquire(daemon: &Arc<Daemon>, session: SessionId, config: &ResolvedConfig) {
    let task = tokio::spawn(acquire_desktop(Arc::clone(daemon), session, config.clone()));
    lock(held()).entry(session).or_default().pending = Some(task);
}

pub async fn register_gamemode(
    daemon: &Daemon,
    session: SessionId,
    config: &ResolvedConfig,
    pid: i32,
) {
    if config.gamemode.value != Some(true) || daemon.runners.tools.gamemoderun.is_some() {
        return;
    }
    match gamemode_call("RegisterGame", pid).await {
        Ok(0) => {
            let _ = record(
                &daemon.db,
                session,
                LeaseKind::Gamemode,
                json!({ "pid": pid }),
            )
            .await;
            lock(held()).entry(session).or_default().gamemode_pid = Some(pid);
        }
        Ok(code) => tracing::debug!(code, "GameMode refused registration"),
        Err(err) => tracing::debug!(%err, "GameMode unavailable"),
    }
}

pub async fn release(session: SessionId) {
    let task = lock(held())
        .get_mut(&session)
        .and_then(|h| h.pending.take());
    if let Some(task) = task {
        task.abort();
        let _ = task.await;
    }
    let Some(entry) = lock(held()).remove(&session) else {
        return;
    };
    if let Some(inhibitor) = entry.inhibitor {
        let res: zbus::Result<()> = match inhibitor {
            Inhibitor::Portal { conn, handle } => {
                bounded(async {
                    dbus_proxy(
                        &conn,
                        "org.freedesktop.portal.Desktop",
                        handle,
                        "org.freedesktop.portal.Request",
                    )
                    .await?
                    .call("Close", &())
                    .await
                })
                .await
            }
            Inhibitor::ScreenSaver { conn, cookie } => {
                bounded(async {
                    svc_proxy(&conn, "org.freedesktop.ScreenSaver")
                        .await?
                        .call("UnInhibit", &(cookie,))
                        .await
                })
                .await
            }
        };
        if let Err(err) = res {
            tracing::debug!(%err, "cannot release idle inhibition");
        }
    }
    if let Some(pid) = entry.gamemode_pid {
        let _ = gamemode_call("UnregisterGame", pid).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unanswered_desktop_call_fails_after_the_bound() {
        let start = std::time::Instant::now();
        let result: zbus::Result<()> = bounded(std::future::pending()).await;
        assert!(result.is_err());
        let waited = start.elapsed();
        assert!(waited >= DESKTOP_CALL_TIMEOUT && waited < DESKTOP_CALL_TIMEOUT * 2);
    }
}
