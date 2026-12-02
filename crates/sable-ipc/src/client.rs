//! Async client used by the CLI and the UI.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::SableError;
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::{Mutex, mpsc, oneshot};

use crate::frame::{FrameError, async_io};
use crate::messages::*;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("cannot reach sabled at {path}: {source}")]
    Connect {
        path: Utf8PathBuf,
        source: std::io::Error,
    },
    #[error("could not start sabled: {0}")]
    Spawn(String),
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("{0}")]
    Remote(#[from] SableError),
    #[error("connection to sabled closed")]
    Disconnected,
    #[error("unexpected response from sabled: {0}")]
    Unexpected(String),
}

/// Callers waiting for a reply. `None` once the reader has stopped: nothing will
/// answer a request sent after that, so `call` must fail instead of waiting.
type Pending =
    Arc<std::sync::Mutex<Option<HashMap<u64, oneshot::Sender<Result<Response, SableError>>>>>>;

pub struct Client {
    writer: Mutex<OwnedWriteHalf>,
    pending: Pending,
    next_id: AtomicU64,
    events: Mutex<Option<mpsc::UnboundedReceiver<Event>>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

impl Client {
    pub async fn connect(path: &Utf8Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(path)
            .await
            .map_err(|source| ClientError::Connect {
                path: path.to_path_buf(),
                source,
            })?;
        let (mut reader, writer) = stream.into_split();
        let pending: Pending = Arc::new(std::sync::Mutex::new(Some(HashMap::new())));
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let p = pending.clone();
        tokio::spawn(async move {
            while let Ok(Some(msg)) = async_io::read_message::<ServerMessage, _>(&mut reader).await
            {
                match msg {
                    ServerMessage::Reply { id, result } => {
                        if let Some(w) = p.lock().ok().and_then(|mut m| m.as_mut()?.remove(&id)) {
                            let _ = w.send(result);
                        }
                    }
                    ServerMessage::Event(event) => {
                        let _ = event_tx.send(event);
                    }
                }
            }
            if let Ok(mut m) = p.lock() {
                *m = None;
            }
        });
        Ok(Self {
            writer: Mutex::new(writer),
            pending,
            next_id: AtomicU64::new(1),
            events: Mutex::new(Some(event_rx)),
        })
    }

    pub async fn connect_or_spawn() -> Result<Self, ClientError> {
        Self::connect_or_spawn_with(&crate::paths::socket_path(), &daemon_binary()).await
    }

    async fn connect_or_spawn_with(path: &Utf8Path, bin: &Utf8Path) -> Result<Self, ClientError> {
        match Self::connect(path).await {
            Ok(client) => return Ok(client),
            Err(ClientError::Connect { source, .. })
                if matches!(
                    source.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) => {}
            Err(err) => return Err(err),
        }
        let mut daemon = spawn_daemon(bin)?;
        let mut last = None;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            match Self::connect(path).await {
                Ok(client) => return Ok(client),
                Err(err) => last = Some(err),
            }
            if let Ok(Some(status)) = daemon.try_wait() {
                // It may have deferred to a daemon another client started meanwhile.
                return Self::connect(path).await.map_err(|_| {
                    ClientError::Spawn(format!(
                        "{bin} exited during startup ({status}); run it in a terminal to see why"
                    ))
                });
            }
        }
        Err(last.unwrap_or(ClientError::Disconnected))
    }

    pub async fn call(&self, request: Request) -> Result<Response, ClientError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| ClientError::Disconnected)?
            .as_mut()
            .ok_or(ClientError::Disconnected)?
            .insert(id, tx);
        let send = {
            let mut writer = self.writer.lock().await;
            async_io::write_message(&mut *writer, &ClientMessage { id, request }).await
        };
        if let Err(err) = send {
            if let Ok(mut p) = self.pending.lock()
                && let Some(p) = p.as_mut()
            {
                p.remove(&id);
            }
            return Err(err.into());
        }
        Ok(rx.await.map_err(|_| ClientError::Disconnected)??)
    }

    pub async fn subscribe(
        &self,
        subscription: Subscription,
    ) -> Result<mpsc::UnboundedReceiver<Event>, ClientError> {
        let rx = self
            .events
            .lock()
            .await
            .take()
            .ok_or_else(|| ClientError::Unexpected("already subscribed".into()))?;
        self.call(Request::Subscribe(subscription)).await?;
        Ok(rx)
    }

    pub async fn ack(&self, request: Request) -> Result<(), ClientError> {
        match self.call(request).await? {
            Response::Ack | Response::Pong => Ok(()),
            other => Err(ClientError::Unexpected(format!("{other:?}"))),
        }
    }
}

macro_rules! typed_calls {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty = $req:expr => $variant:ident;)*) => {
        impl Client {
            $(pub async fn $name(&self, $($arg: $ty),*) -> Result<$ret, ClientError> {
                match self.call($req).await? {
                    Response::$variant(value) => Ok(value),
                    other => Err(ClientError::Unexpected(format!("{other:?}"))),
                }
            })*
        }
    };
}

typed_calls! {
    fn status() -> StatusReport = Request::Status => Status;
    fn list_games() -> Vec<GameSummary> = Request::ListGames => Games;
    fn get_game(game: GameRef) -> Box<GameDetail> = Request::GetGame { game } => Game;
    fn add_local_game(spec: AddLocalGame) -> Box<GameDetail> = Request::AddLocalGame(spec) => Game;
    fn launch(game: GameRef, target: Option<String>) -> SessionInfo = Request::Launch { game, target } => Session;
    fn run_wine_tool(game: GameRef, tool: sable_core::WineTool) -> SessionInfo = Request::RunWineTool { game, tool } => Session;
    fn logs(game: GameRef, session: Option<sable_core::SessionId>, tail: u32) -> Vec<LogLine> = Request::Logs { game, session, tail } => Logs;
    fn doctor() -> DoctorReport = Request::Doctor => Doctor;
    fn runtimes() -> Vec<RuntimeSummary> = Request::ListRuntimes => Runtimes;
    fn install_runtime(what: RuntimeInstall) -> String = Request::InstallRuntime(what) => Task;
    fn gpus() -> Vec<GpuSummary> = Request::ListGpus => Gpus;
    fn emulators() -> Vec<EmulatorSummary> = Request::ListEmulators => Emulators;
    fn import(sources: Vec<ImportSource>) -> ImportSummary = Request::Import(sources) => Imported;
    fn install(request: InstallRequest) -> String = Request::Install(request) => Task;
    fn search_artwork(query: String, kind: sable_core::records::MediaKind, steam_appid: Option<String>) -> Vec<ArtworkCandidate> = Request::SearchArtwork { query, kind, steam_appid } => ArtworkCandidates;
    fn list_services() -> Vec<ServiceStatus> = Request::ListServices => Services;
}

impl Client {
    pub async fn set_media(
        &self,
        game: GameRef,
        kind: sable_core::records::MediaKind,
        input: MediaInput,
    ) -> Result<(), ClientError> {
        self.ack(Request::SetMedia { game, kind, input }).await
    }

    pub async fn refresh_metadata(&self, game: Option<GameRef>) -> Result<(), ClientError> {
        self.ack(Request::RefreshMetadata { game }).await
    }

    pub async fn sync_achievements(&self, game: Option<GameRef>) -> Result<(), ClientError> {
        self.ack(Request::SyncAchievements { game }).await
    }

    pub async fn service_logout(&self, service: String) -> Result<(), ClientError> {
        self.ack(Request::ServiceLogout { service }).await
    }
}

fn daemon_binary() -> Utf8PathBuf {
    if let Ok(path) = std::env::var("SABLED_BIN")
        && !path.is_empty()
    {
        return path.into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("sabled")))
        .filter(|p| p.is_file())
        .and_then(|p| Utf8PathBuf::from_path_buf(p).ok())
        .unwrap_or_else(|| Utf8PathBuf::from("sabled"))
}

fn spawn_daemon(bin: &Utf8Path) -> Result<std::process::Child, ClientError> {
    use std::os::unix::process::CommandExt;

    std::process::Command::new(bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|err| ClientError::Spawn(format!("{bin}: {err}")))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixListener;

    use super::*;

    #[tokio::test]
    async fn calls_fail_once_the_reply_stream_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let sock = Utf8PathBuf::from_path_buf(dir.path().join("s.sock")).unwrap();
        let listener = UnixListener::bind(&sock).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            while let Ok(Some(_)) = async_io::read_message::<ClientMessage, _>(&mut stream).await {
                // A msgpack string where a ServerMessage is expected.
                let body = [0xa3, b'n', b'e', b'w'];
                stream.write_all(&4u32.to_be_bytes()).await.unwrap();
                stream.write_all(&body).await.unwrap();
            }
        });
        let client = Client::connect(&sock).await.unwrap();
        for _ in 0..2 {
            let reply = tokio::time::timeout(Duration::from_secs(5), client.call(Request::Ping))
                .await
                .expect("call() hung");
            assert!(matches!(reply, Err(ClientError::Disconnected)), "{reply:?}");
        }
        server.abort();
    }

    #[tokio::test]
    async fn a_daemon_that_exits_at_startup_is_reported_promptly() {
        let dir = tempfile::tempdir().unwrap();
        let sock = Utf8PathBuf::from_path_buf(dir.path().join("s.sock")).unwrap();
        let started = std::time::Instant::now();
        let err = Client::connect_or_spawn_with(&sock, Utf8Path::new("/bin/false"))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, ClientError::Spawn(m) if m.contains("exited during startup")),
            "{err:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
