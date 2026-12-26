//! Types and settings shared by the camera program and Lodestar.
//!
//! Pure logic, no hardware access:
//! - [`settings`]: the settings schema and the settings file
//! - [`config`]: sensor facts and the values the settings turn into
//! - [`config_folder`]: the settings of all cameras, as files in a git repository
//! - [`sync`]: whether a camera has what the repository says
//! - [`field`]: tag layouts and camera projection
//! - [`gate`]: the temporal outlier gate and the published std devs
//! - [`recording`]: the files of a recorded run
//! - [`tracker`]: pose prediction and strip placement
//! - [`strip_timing`]: which strip a frame was captured at

#![forbid(unsafe_code)]

pub mod config;
pub mod config_folder;
pub mod field;
pub mod gate;
pub mod geometry;
mod pycompat;
pub mod recording;
pub mod settings;
pub mod sha1;
pub mod strip_timing;
pub mod sync;
pub mod tracker;

pub use config::Config;
pub use geometry::Pose2d;
pub use settings::Settings;
