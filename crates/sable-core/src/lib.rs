//! Domain model shared by the Sable daemon, UI and CLI.
//!
//! This crate performs no I/O. Everything here is plain data plus pure
//! functions so it can be used from any process boundary.

pub mod config;
pub mod diagnostics;
pub mod error;
pub mod game;
pub mod ids;
pub mod launch;
pub mod records;
pub mod text;
pub mod time;

pub use config::{
    ConfigPatch, ConfigSource, DllOverrideMode, EnvOp, ResolvedConfig, ResolvedEnv, SandboxSpec,
    Sourced, resolve_config,
};
pub use error::{ErrorCode, SableError};
pub use game::{Game, InstallState, LaunchTarget, RunnerKind, SessionState};
pub use ids::{CategoryId, GameId, LeaseId, SessionId, SnapshotId, SourceId, TargetId, TxId};
pub use launch::{ResolvedLaunchSpec, WineTool};
