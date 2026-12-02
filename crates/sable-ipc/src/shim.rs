//! Control protocol between `sabled` and `sable-shim`.

use std::collections::BTreeMap;

use camino::Utf8PathBuf;
use serde::{Deserialize, Serialize};

use crate::messages::LogLine;

pub const INFRASTRUCTURE_PROCESSES: &[&str] = &[
    "wineserver",
    "services.exe",
    "winedevice.exe",
    "plugplay.exe",
    "rpcss.exe",
    "svchost.exe",
    "conhost.exe",
    "explorer.exe",
    "tabtip.exe",
    "mscorsvw.exe",
    "rundll32.exe",
    "pressure-vessel-adverb",
    "pv-bwrap",
    "srt-bwrap",
    "bwrap",
    "sable-shim",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShimCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, Option<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShimLaunch {
    pub command: ShimCommand,
    pub working_dir: Utf8PathBuf,
    pub graceful_drain_ms: u64,
    pub include_process_names: Vec<String>,
    pub exclude_process_names: Vec<String>,
    pub drain_kill: Option<ShimCommand>,
    pub cgroup_dir: Option<Utf8PathBuf>,
    #[serde(default)]
    pub shared_prefix: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShimPhase {
    WaitingForStart,
    Bootstrapping,
    Running,
    Draining,
    Exited,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonToShim {
    Start(Box<ShimLaunch>),
    Stop { grace_ms: u64 },
    AckExit,
    SharedPrefix(bool),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShimExit {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub drain_timed_out: bool,
    pub stopped_by_request: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShimToDaemon {
    Hello {
        session_id: String,
        shim_pid: u32,
        phase: ShimPhase,
        primary_pid: Option<i32>,
        started_at_ms: Option<i64>,
    },
    Spawned {
        primary_pid: i32,
        started_at_ms: i64,
    },
    SpawnFailed {
        message: String,
    },
    Phase {
        phase: ShimPhase,
        at_ms: i64,
    },
    Logs {
        lines: Vec<LogLine>,
    },
    LogsDropped {
        count: u64,
    },
    Exited(ShimExit),
}
