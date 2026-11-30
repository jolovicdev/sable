//! Transactional installer for Sable.
//!
//! Installers (native `sable.install.toml` or Lutris scripts) compile into an
//! [`plan::InstallerPlan`], which [`exec::execute`] runs in a staging directory
//! and commits atomically.

pub mod cache;
pub mod exec;
pub mod extract;
pub mod lutris;
pub mod native;
pub mod plan;
pub mod setup;
pub mod staging;
pub mod template;
pub mod yaml;

pub use plan::InstallerPlan;
