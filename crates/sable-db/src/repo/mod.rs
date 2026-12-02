//! Typed repositories. Every function takes a borrowed connection so it can run
//! inside a [`crate::Db::write`] transaction or a [`crate::Db::read`] closure.

pub mod achievements;
pub mod categories;
pub mod config_layers;
pub mod games;
pub mod install_tx;
pub mod leases;
pub mod media;
pub mod metadata;
pub mod sessions;
pub mod snapshots;
pub mod sources;
pub mod targets;
