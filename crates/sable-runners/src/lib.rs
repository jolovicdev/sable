//! Runner adapters, emulator manifests, wrappers and GPU probing.

pub mod doctor;
pub mod gpu;
pub mod launch;
pub mod manifest;
pub mod sandbox;
pub mod wrappers;

pub use launch::{
    KillCommand, PrefixPlan, PreparedLaunch, RunnerContext, plan_prefix, prepare, prepare_tool,
};
