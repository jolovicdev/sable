//! Child output capture: every line goes to the rotating session log file and,
//! rate-limited through a bounded queue, to the daemon.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use camino::{Utf8Path, Utf8PathBuf};
use sable_ipc::shim::ShimToDaemon;
use sable_ipc::{LogLine, LogStream};

use crate::{Outbox, now_ms};

const MAX_LINE_BYTES: usize = 4096;
const ROTATE_BYTES: u64 = 64 * 1024 * 1024;
const FORWARD_QUEUE: usize = 8192;
const FORWARD_LINES_PER_SECOND: u64 = 5000;
const BATCH_LINES: usize = 256;
const BATCH_INTERVAL: Duration = Duration::from_millis(50);

pub struct LogFile {
    path: Utf8PathBuf,
    writer: BufWriter<File>,
    written: u64,
}

impl LogFile {
    pub fn open(path: &Utf8Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = open_append(path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            path: path.to_path_buf(),
            writer: BufWriter::with_capacity(64 * 1024, file),
            written,
        })
    }

    fn write_line(&mut self, text: &str) -> std::io::Result<()> {
        if self.written >= ROTATE_BYTES {
            self.writer.flush()?;
            fs::rename(&self.path, format!("{}.1", self.path))?;
            self.writer = BufWriter::with_capacity(64 * 1024, open_append(&self.path)?);
            self.written = 0;
        }
        self.writer.write_all(text.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.written += text.len() as u64 + 1;
        Ok(())
    }

    pub fn flush(&mut self) {
        let _ = self.writer.flush();
    }
}

fn open_append(path: &Utf8Path) -> std::io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// Reads one line into `buf`, keeping at most `MAX_LINE_BYTES` of it (plus the line
/// ending) and discarding the rest, so output without newlines cannot grow memory.
/// Returns false at the end of input.
fn read_line_capped(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> bool {
    let mut read_any = false;
    loop {
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return read_any,
        };
        if available.is_empty() {
            return read_any;
        }
        read_any = true;
        let (used, done) = match available.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (available.len(), false),
        };
        let keep = used.min((MAX_LINE_BYTES + 2).saturating_sub(buf.len()));
        buf.extend_from_slice(&available[..keep]);
        reader.consume(used);
        if done {
            return true;
        }
    }
}

fn join_until(handle: JoinHandle<()>, deadline: Instant) {
    while !handle.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    if handle.is_finished() {
        let _ = handle.join();
    }
}

pub struct LogPipeline {
    file: Arc<Mutex<LogFile>>,
    seq: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    queue: SyncSender<LogLine>,
    readers: Vec<JoinHandle<()>>,
    forwarder: Option<JoinHandle<()>>,
}

impl LogPipeline {
    pub fn new(file: LogFile, outbox: Arc<Outbox>) -> Self {
        let (queue, rx) = std::sync::mpsc::sync_channel(FORWARD_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let d = dropped.clone();
        let forwarder = std::thread::Builder::new()
            .name("log-forward".into())
            .spawn(move || forward(rx, outbox, d))
            .ok();
        Self {
            file: Arc::new(Mutex::new(file)),
            seq: Arc::new(AtomicU64::new(0)),
            dropped,
            queue,
            readers: Vec::new(),
            forwarder,
        }
    }

    pub fn note(&self, text: &str) {
        let line = format!("[sable] {text}");
        if let Ok(mut file) = self.file.lock() {
            let _ = file.write_line(&line);
            file.flush();
        }
        enqueue(
            &self.queue,
            &self.seq,
            &self.dropped,
            LogStream::Sable,
            line,
        );
    }

    pub fn capture(&mut self, stream: LogStream, source: impl Read + Send + 'static) {
        let (file, seq, dropped, queue) = (
            self.file.clone(),
            self.seq.clone(),
            self.dropped.clone(),
            self.queue.clone(),
        );
        let handle = std::thread::Builder::new()
            .name(format!("log-{stream:?}").to_lowercase())
            .spawn(move || {
                let mut reader = BufReader::with_capacity(64 * 1024, source);
                let mut buf = Vec::with_capacity(512);
                while {
                    buf.clear();
                    read_line_capped(&mut reader, &mut buf)
                } {
                    while matches!(buf.last(), Some(b'\n' | b'\r')) {
                        buf.pop();
                    }
                    buf.truncate(MAX_LINE_BYTES);
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    if let Ok(mut f) = file.lock() {
                        let _ = f.write_line(&text);
                        if reader.buffer().is_empty() {
                            f.flush();
                        }
                    }
                    enqueue(&queue, &seq, &dropped, stream, text);
                }
                if let Ok(mut f) = file.lock() {
                    f.flush();
                }
            });
        if let Ok(handle) = handle {
            self.readers.push(handle);
        }
    }

    pub fn finish(mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        for reader in self.readers.drain(..) {
            join_until(reader, deadline);
        }
        if let Ok(mut f) = self.file.lock() {
            f.flush();
        }
        let forwarder = self.forwarder.take();
        drop(self);
        if let Some(forwarder) = forwarder {
            join_until(forwarder, deadline);
        }
    }
}

fn enqueue(
    queue: &SyncSender<LogLine>,
    seq: &AtomicU64,
    dropped: &AtomicU64,
    stream: LogStream,
    text: String,
) {
    let line = LogLine {
        seq: seq.fetch_add(1, Ordering::Relaxed),
        ts_ms: now_ms(),
        stream,
        text,
    };
    if queue.try_send(line).is_err() {
        dropped.fetch_add(1, Ordering::Relaxed);
    }
}

fn forward(rx: Receiver<LogLine>, outbox: Arc<Outbox>, dropped: Arc<AtomicU64>) {
    let mut batch = Vec::with_capacity(BATCH_LINES);
    let mut window_start = Instant::now();
    let mut window_sent = 0u64;
    let mut reported_dropped = 0u64;
    let mut last_report = Instant::now();
    let mut open = true;
    while open {
        match rx.recv_timeout(BATCH_INTERVAL) {
            Ok(line) => {
                batch.push(line);
                while batch.len() < BATCH_LINES
                    && let Ok(line) = rx.try_recv()
                {
                    batch.push(line);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => open = false,
        }
        if window_start.elapsed() >= Duration::from_secs(1) {
            window_start = Instant::now();
            window_sent = 0;
        }
        let budget = FORWARD_LINES_PER_SECOND.saturating_sub(window_sent) as usize;
        if batch.len() > budget {
            dropped.fetch_add((batch.len() - budget) as u64, Ordering::Relaxed);
            batch.truncate(budget);
        }
        if !batch.is_empty() {
            window_sent += batch.len() as u64;
            let _ = outbox.send(&ShimToDaemon::Logs {
                lines: std::mem::take(&mut batch),
            });
        }
        let total = dropped.load(Ordering::Relaxed);
        if total > reported_dropped
            && (!open || last_report.elapsed() >= BATCH_INTERVAL)
            && outbox.send(&ShimToDaemon::LogsDropped {
                count: total - reported_dropped,
            })
        {
            reported_dropped = total;
            last_report = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_cut_without_buffering_the_rest() {
        let mut input = vec![b'a'; 10 * MAX_LINE_BYTES];
        input.extend_from_slice(b"\r\nnext\nlast");
        let mut reader = BufReader::with_capacity(64, &input[..]);
        let mut buf = Vec::new();
        assert!(read_line_capped(&mut reader, &mut buf));
        assert_eq!(buf.len(), MAX_LINE_BYTES + 2);
        for line in ["next\n", "last"] {
            buf.clear();
            assert!(read_line_capped(&mut reader, &mut buf));
            assert_eq!(buf, line.as_bytes());
        }
        buf.clear();
        assert!(!read_line_capped(&mut reader, &mut buf));
    }
}
