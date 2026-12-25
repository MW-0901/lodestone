//! AprilTag detection with the NAPA C core, and the tag pose solvers Lodestone uses.
//!
//! NAPA is Copyright (c) 2026 Zachary Wilson, GPL-3.0-only. The solvers are ports of NAPA's
//! Python and of the OpenCV routines it calls, checked against both. `licenses/` holds the
//! notices, which [`NOTICES`] embeds for programs to show.
//!
//! Poses map points `x` to `r * x + t`. Names say which frames: `field_to_camera` is the
//! camera's pose in the field. Camera frames follow OpenCV (+X right, +Y down, +Z forward) or
//! WPILib (+X forward, +Y left, +Z up), as each item says.

#![deny(unsafe_code)]
// `!(a >= b)` also refuses NaN, which `a < b` would let through.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

mod camera;
mod covariance;
mod detector;
#[allow(unsafe_code)]
mod ffi;
mod geometry;
mod ippe;
mod multi;
mod single;
mod sqpnp;

pub use camera::{Camera, CameraError};
pub use covariance::{Pose2dWithCovariance, PoseWithCovariance};
pub use detector::{Detection, Detector, DetectorOptions, Error, GrayImage};
pub use geometry::{Pose, TagLayout, invert_transform};
pub use multi::{CameraPose, MultiTagSolver};
pub use single::{SingleTagPose, SingleTagSolver};

/// The copyright notices that must accompany a program built with this crate, besides the
/// GPL-3.0 text itself.
pub const NOTICES: &str = concat!(
    include_str!("../licenses/napa/NOTICE"),
    "\n",
    include_str!("../licenses/napa/THIRD_PARTY_NOTICES"),
    "\n",
    include_str!("../licenses/opencv/CALIB"),
    "\n",
    include_str!("../licenses/opencv/IPPE"),
    "\n",
    include_str!("../licenses/opencv/SQPNP"),
    "\nOpenCV itself is licensed under the Apache License 2.0:\n\n",
    include_str!("../licenses/opencv/LICENSE"),
);
