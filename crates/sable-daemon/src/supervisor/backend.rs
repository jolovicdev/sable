//! Placement of `sable-shim` processes and cgroup v2 watching.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::{SableError, SessionId};
use tokio::sync::Notify;

use crate::leases::dbus_proxy;

#[derive(Clone, Debug)]
pub struct ShimSpawn {
    pub session_id: SessionId,
    pub shim_bin: Utf8PathBuf,
    pub control: Utf8PathBuf,
    pub log: Utf8PathBuf,
    pub result: Utf8PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnedShim {
    pub pid: i32,
    pub cgroup_unit: Option<String>,
    pub cgroup_dir: Option<Utf8PathBuf>,
}

#[derive(Clone)]
pub enum Backend {
    Subreaper,
    Systemd(zbus::Connection),
}

fn spawn_shim_process(req: &ShimSpawn) -> Result<i32, SableError> {
    let mut child = tokio::process::Command::new(&req.shim_bin)
        .args([
            "--session",
            &req.session_id.to_string(),
            "--control",
            req.control.as_str(),
            "--log",
            req.log.as_str(),
            "--result",
            req.result.as_str(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(false)
        .spawn()
        .map_err(|err| SableError::internal(format!("cannot start {}: {err}", req.shim_bin)))?;
    let pid = child
        .id()
        .and_then(|p| i32::try_from(p).ok())
        .ok_or_else(|| SableError::internal("shim exited immediately"))?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(pid)
}

pub fn process_cgroup_dir(pid: i32) -> Option<Utf8PathBuf> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let rel = text
        .lines()
        .find_map(|l| l.strip_prefix("0::"))
        .filter(|r| !r.contains(".."))?;
    let dir = Utf8Path::new("/sys/fs/cgroup").join(rel.trim_start_matches('/'));
    dir.join("cgroup.procs").is_file().then_some(dir)
}

fn cgroup_populated(dir: &Utf8Path) -> Option<bool> {
    std::fs::read_to_string(dir.join("cgroup.events"))
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("populated "))
        .map(|v| v.trim() == "1")
}

pub fn watch_cgroup_empty(dir: Utf8PathBuf) -> Arc<Notify> {
    let notify = Arc::new(Notify::new());
    let signal = notify.clone();
    let _ = std::thread::Builder::new()
        .name("cgroup-events".into())
        .spawn(move || {
            let Ok(mut inotify) = inotify::Inotify::init() else {
                return;
            };
            let mask = inotify::WatchMask::MODIFY | inotify::WatchMask::DELETE_SELF;
            if inotify
                .watches()
                .add(dir.join("cgroup.events"), mask)
                .is_err()
            {
                return;
            }
            let mut buf = [0u8; 1024];
            while cgroup_populated(&dir) == Some(true)
                && inotify.read_events_blocking(&mut buf).is_ok()
            {}
            signal.notify_one();
        });
    notify
}

async fn systemd_manager(conn: &zbus::Connection) -> zbus::Result<zbus::Proxy<'static>> {
    dbus_proxy(
        conn,
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
    )
    .await
}

impl Backend {
    pub async fn detect_systemd() -> Option<Self> {
        if std::fs::read_to_string("/proc/1/comm").ok()?.trim() != "systemd" {
            return None;
        }
        process_cgroup_dir(i32::try_from(std::process::id()).ok()?)?;
        let conn = zbus::Connection::session().await.ok()?;
        systemd_manager(&conn).await.ok()?;
        Some(Self::Systemd(conn))
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Subreaper => "subreaper",
            Self::Systemd(_) => "systemd-scope",
        }
    }

    pub async fn spawn(&self, req: ShimSpawn) -> Result<SpawnedShim, SableError> {
        let pid = spawn_shim_process(&req)?;
        let Self::Systemd(conn) = self else {
            return Ok(SpawnedShim {
                pid,
                cgroup_unit: None,
                cgroup_dir: None,
            });
        };
        let unit = format!(
            "app-sable-game-{}.scope",
            req.session_id.to_string().to_lowercase()
        );
        let start = async {
            use zbus::zvariant::Value;
            let pid = u32::try_from(pid).map_err(|_| zbus::Error::Failure("invalid pid".into()))?;
            let props = vec![
                ("Description", Value::from("Sable game session")),
                ("PIDs", Value::from(vec![pid])),
                ("Delegate", Value::from(true)),
                ("CollectMode", Value::from("inactive-or-failed")),
            ];
            let aux: Vec<(&str, Vec<(&str, Value<'_>)>)> = Vec::new();
            let _: zbus::zvariant::OwnedObjectPath = systemd_manager(conn)
                .await?
                .call("StartTransientUnit", &(unit.as_str(), "fail", props, aux))
                .await?;
            Ok::<(), zbus::Error>(())
        };
        if let Err(err) = start.await {
            tracing::warn!(%err, "could not create systemd scope, supervising without cgroup");
            return Ok(SpawnedShim {
                pid,
                cgroup_unit: None,
                cgroup_dir: None,
            });
        }
        for _ in 0..40 {
            if let Some(dir) = process_cgroup_dir(pid)
                && dir.as_str().ends_with(&unit)
            {
                return Ok(SpawnedShim {
                    pid,
                    cgroup_unit: Some(unit),
                    cgroup_dir: Some(dir),
                });
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tracing::warn!(%unit, "scope cgroup not visible, supervising without cgroup");
        Ok(SpawnedShim {
            pid,
            cgroup_unit: Some(unit),
            cgroup_dir: None,
        })
    }

    pub async fn kill(&self, shim: &SpawnedShim) {
        let sig = match self {
            Self::Subreaper => libc::SIGTERM,
            Self::Systemd(conn) => {
                if let Some(dir) = &shim.cgroup_dir {
                    let _ = std::fs::write(dir.join("cgroup.kill"), "1");
                }
                if let Some(unit) = &shim.cgroup_unit
                    && let Ok(m) = systemd_manager(conn).await
                {
                    let _: zbus::Result<()> = m
                        .call("KillUnit", &(unit.as_str(), "all", libc::SIGKILL))
                        .await;
                }
                libc::SIGKILL
            }
        };
        // SAFETY: signalling a pid has no memory-safety implications.
        unsafe { libc::kill(shim.pid, sig) };
    }

    pub fn cgroup_dir(&self, unit: &str) -> Option<Utf8PathBuf> {
        let Self::Systemd(_) = self else { return None };
        let mut dir = process_cgroup_dir(i32::try_from(std::process::id()).ok()?)?
            .parent()
            .map(Utf8Path::to_path_buf);
        while let Some(candidate) = dir {
            let path = candidate.join(unit);
            if path.join("cgroup.procs").is_file() {
                return Some(path);
            }
            dir = candidate.parent().map(Utf8Path::to_path_buf);
        }
        None
    }
}
