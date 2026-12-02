//! `sabled`: owns the library database and supervises game sessions over a Unix socket.

mod achievements;
mod bundle;
mod doctor;
mod importer;
mod inspect;
mod install;
mod leases;
mod library;
mod media;
mod metadata;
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

/// Takes the listening socket passed by systemd socket activation, if any. Must run
/// before any other thread exists: it removes the activation variables from the
/// environment, which every game would otherwise inherit.
fn take_activated_listener() -> Option<std::os::unix::net::UnixListener> {
    let (pid, fds) = (env_opt("LISTEN_PID"), env_opt("LISTEN_FDS"));
    for var in [
        "LISTEN_PID",
        "LISTEN_FDS",
        "LISTEN_FDNAMES",
        "LISTEN_PIDFDID",
    ] {
        // SAFETY: main calls this before starting the runtime or any other thread.
        unsafe { std::env::remove_var(var) };
    }
    let pid: u32 = pid?.parse().ok()?;
    let fds: u32 = fds?.parse().ok()?;
    if pid != std::process::id() || fds < 1 {
        return None;
    }
    // Passed descriptors are not close-on-exec, so without this every game would
    // hold the daemon's listening socket.
    // SAFETY: fd 3 is the first descriptor systemd passed; fcntl only changes its flags.
    if unsafe { libc::fcntl(3, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return None;
    }
    // SAFETY: systemd transfers ownership of listening socket fd 3.
    let listener = unsafe { std::os::unix::net::UnixListener::from_raw_fd(3) };
    listener.set_nonblocking(true).ok()?;
    Some(listener)
}

/// Returns the listener and whether this process created the socket file (and so
/// removes it on shutdown); an activated socket belongs to systemd.
async fn bind(
    paths: &Paths,
    activated: Option<std::os::unix::net::UnixListener>,
) -> Result<(UnixListener, bool), SableError> {
    if let Some(listener) = activated {
        return Ok((
            UnixListener::from_std(listener).map_err(SableError::io)?,
            false,
        ));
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
    Ok((
        UnixListener::bind(&paths.socket).map_err(SableError::io)?,
        true,
    ))
}

async fn run(
    paths: Paths,
    activated: Option<std::os::unix::net::UnixListener>,
) -> Result<(), SableError> {
    paths.create_all()?;
    let (listener, owns_socket) = bind(&paths, activated).await?;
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
    if owns_socket {
        let _ = std::fs::remove_file(&paths.socket);
    }
    tracing::info!("sabled stopped; running sessions keep going and are re-attached on restart");
    Ok(())
}

fn main() -> ExitCode {
    let activated = take_activated_listener();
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
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(%err, "cannot start the async runtime");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(paths, activated)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!("{err}");
            ExitCode::FAILURE
        }
    }
}
