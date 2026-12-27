//! What Lodestar does to devices, without any user interface.
//!
//! Errors are sentences meant to be shown to the person using the app.
#![deny(unsafe_code)]
pub mod bench;
pub mod config;
pub mod control;
pub mod device;
pub mod discover;
pub mod field_model;
pub mod flash;
pub mod mounts;
mod parallel;
pub mod playback;
pub mod repo;
pub mod saved;
mod sight;
pub mod ssh;
pub mod store;
pub mod update;

pub type Result<T> = std::result::Result<T, String>;
