//! `sabled`: owns the library database and supervises game sessions over a Unix socket.

mod bundle;
mod doctor;
mod importer;
mod inspect;
mod install;
mod leases;
mod library;
mod media;
mod paths;
mod runners;
mod server;
mod snapshots;
mod state;
mod stores;
mod supervisor;
mod uninstall;

use std::os::fd::FromRawFd;
use std::process::ExitCode;

use camino::Utf8PathBuf;
use clap::Parser;
use sable_core::SableError;
use sable_db::Db;
use tokio::net::UnixListener;
use tracing_subscriber::EnvFilter;

use crate::paths::{Paths, env_opt};
use crate::state::{Daemon, conflict, ensure_parent};
use crate::supervisor::backend::Backend;

#[derive(Parser)]
#[command(name = "sabled", version)]
struct Cli {
    /// Socket path (defaults to $XDG_RUNTIME_DIR/sable/sabled.sock).
    #[arg(long)]
    socket: Option<Utf8PathBuf>,
    #[arg(long, hide = true)]
    probe_gpus: bool,
}

fn shim_binary() -> Utf8PathBuf {
    if let Some(path) = env_opt("SABLE_SHIM_BIN") {
        return path.into();
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe
            .parent()
            .and_then(|d| Utf8PathBuf::from_path_buf(d.to_path_buf()).ok())
        && dir.join("sable-shim").is_file()
    {
        return dir.join("sable-shim");
    }
    sable_wine::which("sable-shim").unwrap_or_else(|| "sable-shim".into())
}

async fn select_backend() -> Backend {
    let requested = env_opt("SABLE_SUPERVISOR").unwrap_or_default();
    if requested != "subreaper"
        && let Some(b) = Backend::detect_systemd().await
    {
        return b;
    }
    if requested == "systemd" {
        tracing::warn!("systemd scope supervision unavailable, using subreaper backend");
    }
    Backend::Subreaper
}

fn activated_listener() -> Option<std::os::unix::net::UnixListener> {
    let pid: u32 = env_opt("LISTEN_PID")?.parse().ok()?;
    let fds: u32 = env_opt("LISTEN_FDS")?.parse().ok()?;
    if pid != std::process::id() || fds < 1 {
        return None;
    }
    // SAFETY: systemd transfers ownership of listening socket fd 3.
    let listener = unsafe { std::os::unix::net::UnixListener::from_raw_fd(3) };
    listener.set_nonblocking(true).ok()?;
    Some(listener)
}

async fn bind(paths: &Paths) -> Result<UnixListener, SableError> {
    if let Some(listener) = activated_listener() {
        return UnixListener::from_std(listener).map_err(SableError::io);
    }
    ensure_parent(&paths.socket)?;
    if paths.socket.exists() {
        if tokio::net::UnixStream::connect(&paths.socket).await.is_ok() {
            return Err(conflict(format!(
                "sabled is already running on {}",
                paths.socket
            )));
        }
        std::fs::remove_file(&paths.socket)?;
    }
    UnixListener::bind(&paths.socket).map_err(SableError::io)
}

async fn run(paths: Paths) -> Result<(), SableError> {
    paths.create_all()?;
    let listener = bind(&paths).await?;
    let db = Db::open(paths.data.join("library.db"))?;
    let runners = runners::RunnerHost::new(&paths)?;
    let daemon = Daemon::new(
        db,
        paths.clone(),
        select_backend().await,
        runners,
        shim_binary(),
    );
    runners::spawn_umu_refresh(daemon.clone());
    let warm = daemon.clone();
    tokio::task::spawn_blocking(move || {
        warm.runners.gpus();
    });
    tracing::info!(socket = %paths.socket, backend = daemon.backend.name(), shim = %daemon.shim_bin, "sabled starting");
    supervisor::reconcile(&daemon).await?;
    install::reconcile(&daemon).await?;
    uninstall::reconcile(&daemon);

    let server = tokio::spawn(server::serve(daemon.clone(), listener));
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(SableError::io)?;
    let mut shutdown = daemon.shutdown.subscribe();
    tokio::select! {
        _ = sigterm.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
        _ = shutdown.changed() => {}
    }
    daemon.shutdown.send_replace(true);
    let _ = server.await;
    let _ = std::fs::remove_file(&paths.socket);
    tracing::info!("sabled stopped; running sessions keep going and are re-attached on restart");
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.probe_gpus {
        return runners::print_gpu_probe();
    }
    let filter = EnvFilter::try_from_env("SABLE_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
    let mut paths = Paths::from_env();
    if let Some(socket) = cli.socket {
        paths.socket = socket;
    }
    match run(paths).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!("{err}");
            ExitCode::FAILURE
        }
    }
}
