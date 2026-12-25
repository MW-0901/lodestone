//! The parts of the Lodestone camera program.
/// Lodestone's license, and those of everything built into it. tools/licenses/update.sh writes it.
pub const LICENSES: &str = include_str!("../licenses.txt");

pub mod camera;
pub mod charuco;
pub mod doctor;
pub mod fov_test;
pub mod lens_calibration;
pub mod mount_calibration;
pub mod pipeline;
pub mod record;
pub mod recovery_test;
pub mod run;
pub mod serve;
pub mod strip_camera;
pub mod strip_test;
pub mod system;
pub mod vision;
pub mod web_link;
