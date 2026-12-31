//! Sensor facts, and the values the rest of the code runs on.
//!
//! Constants are properties of the hardware or fixed design choices. Everything a
//! user can change is in [`Config`], which is built from [`Settings`].

use std::collections::BTreeSet;

use nalgebra::{Matrix3, Matrix4};

use crate::geometry::{limelight_mount_to_robot_to_camera, rigid_inverse};
use crate::settings::Settings;

// ---- Sensor (OV9281) ----
pub const SENSOR_W: i32 = 1280;
pub const SENSOR_H: i32 = 800;
/// Measured on the OV9281 2026-11-10 (8-bit; the driver's 7.65 us is 4% short).
pub const ROW_TIME_S: f64 = 7.991e-6;

// ---- Strip ----
pub const STRIP_H: i32 = 300;
pub const STRIP_Y_MAX: i32 = SENSOR_H - STRIP_H;
/// Readout time of one strip, ~2.4 ms.
pub const READOUT_S: f64 = STRIP_H as f64 * ROW_TIME_S;
/// The simulated camera latches a strip move at exposure start + this margin.
pub const LATCH_MARGIN_S: f64 = 0.0001;

/// When strip moves take effect, for one of the driver's hold modes.
///
/// A move takes effect on the first frame whose V4L2 timestamp is at least the latch
/// offset after the strip ioctl returns. Real OV9281, measured 2026-11-10 with
/// random-phase runs (vblank 54, 353 fps). The offset does not depend on exposure
/// (-383/-373/-363 us at 100/250/300 lines). The boundary is known to +-8..25 us.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoldTiming {
    pub latch_offset_s: f64,
    /// Strip ioctl time (I2C at ~100 kHz).
    pub i2c_write_s: f64,
    /// With hold 0/1 the window changes mid-frame. If the write completes less than
    /// ~400 us before the latch boundary (0-350 us seen), the first frame at the new
    /// position gets a black-level glitch (black or washed out; the position is right).
    /// 0 of ~500 moves completing earlier were affected. Hold 2 (group launch) never
    /// glitched.
    pub latch_pre_guard_s: f64,
}

/// Indexed by hold mode. Measured on one OV9281 (2026-11-10). A second one (2026-12-24)
/// gave about -20, -424 and +102 us, so only hold 2 can be trusted without the strip
/// timing test.
pub const HOLD_TIMING: [HoldTiming; 3] = [
    HoldTiming {
        latch_offset_s: -373e-6,
        i2c_write_s: 0.86e-3,
        latch_pre_guard_s: 450e-6,
    },
    HoldTiming {
        latch_offset_s: -783e-6,
        i2c_write_s: 1.66e-3,
        latch_pre_guard_s: 450e-6,
    },
    HoldTiming {
        latch_offset_s: 111e-6,
        i2c_write_s: 2.06e-3,
        latch_pre_guard_s: 0.0,
    },
];

// ---- Field ----
pub const TAG_FAMILY: &str = "tag36h11";
pub const FIELD_LENGTH_M: f64 = 16.541;
pub const FIELD_WIDTH_M: f64 = 8.069;

// ---- Tracker ----
/// Recenter once tags have used this much of their room to an edge.
pub const RECENTER_FRACTION: f64 = 0.5;

// ---- Output ----
/// Applied to NAPA's covariance (independent 1 px corner noise).
pub const STD_DEV_INFLATION: f64 = 1.0;
pub const MIN_XY_STD_DEV: f64 = 0.01;
pub const MIN_THETA_STD_DEV: f64 = 0.005;
/// Rate compensation is done on the robot (the client's std-dev scale).
pub const STD_RATE_SCALE: f64 = 1.0;

/// The settings in the units and shapes the code uses.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    // Fixed while running: from_settings() only
    /// Changes while running only through [`Config::set_exposure_lines`].
    pub exposure_s: f64,
    pub vblank_rows: i64,
    pub frame_period_s: f64,
    /// Frames this close to the latch boundary are ambiguous and dropped.
    pub latch_guard_s: f64,
    pub camera_matrix: Matrix3<f64>,
    /// k1, k2, p1, p2, k3
    pub distortion: [f64; 5],
    pub robot_to_camera: Matrix4<f64>,
    pub camera_to_robot: Matrix4<f64>,
    pub camera_height_m: f64,
    pub tag_size_m: f64,

    // Live: apply_live() updates these
    pub track_margin_px: i64,
    pub move_hysteresis_px: i64,
    pub strip_centering: bool,
    pub alternate_strips: bool,
    pub coast_frames: i64,
    pub reacquire_wait_frames: i64,
    pub target_tolerance_px: i64,
    pub max_reacquire_distance_m: f64,
    pub sweep_positions: Vec<i32>,
    pub max_single_tag_distance_m: f64,
    pub max_multi_only_distance_m: f64,
    pub max_solve_std_xy_m: f64,
    pub known_heading: KnownHeading,
    pub std_floor_xy_m: f64,
    pub std_per_m_single: f64,
    pub std_single_tag_per_m2: f64,
    pub std_per_m_multi: f64,
    pub std_floor_theta_rad: f64,
    pub gate_stale_s: f64,
    pub gate_pos_tol_m: f64,
    pub gate_hdg_tol_rad: f64,
    pub gate_max_speed: f64,
    pub gate_max_omega: f64,
    pub gate_confirm: i64,
    pub gate_new_track_confirm: i64,
    pub disabled_tags: BTreeSet<i32>,
}

/// What to do with the position that one tag gives when the robot's heading is taken as known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnownHeading {
    Off,
    /// Only save it in recordings.
    Record,
    /// Send it where it's better than what the tag says alone.
    Use,
}

impl KnownHeading {
    fn from_setting(s: &str) -> Self {
        match s {
            "use" => Self::Use,
            "off" => Self::Off,
            _ => Self::Record,
        }
    }
}

impl Config {
    pub fn from_settings(s: &Settings) -> Self {
        let robot_to_camera = limelight_mount_to_robot_to_camera(
            s.camera_forward(),
            s.camera_right(),
            s.mount_up,
            s.mount_roll,
            s.mount_pitch,
            s.mount_yaw,
        );
        Self {
            exposure_s: exposure_s(s.exposure_lines),
            vblank_rows: s.vblank_rows,
            frame_period_s: (i64::from(STRIP_H) + s.vblank_rows) as f64 * ROW_TIME_S,
            latch_guard_s: s.latch_guard_us * 1e-6,
            camera_matrix: Matrix3::new(s.fx, 0.0, s.cx, 0.0, s.fy, s.cy, 0.0, 0.0, 1.0),
            distortion: [s.dist_k1, s.dist_k2, s.dist_p1, s.dist_p2, s.dist_k3],
            robot_to_camera,
            camera_to_robot: rigid_inverse(&robot_to_camera),
            camera_height_m: robot_to_camera[(2, 3)],
            tag_size_m: s.tag_size_m,

            track_margin_px: s.track_margin_px,
            move_hysteresis_px: s.move_hysteresis_px,
            strip_centering: s.strip_centering,
            alternate_strips: s.alternate_strips,
            coast_frames: s.coast_frames,
            reacquire_wait_frames: s.reacquire_wait_frames,
            target_tolerance_px: s.target_tolerance_px,
            max_reacquire_distance_m: s.max_reacquire_distance_m,
            sweep_positions: ids(&s.sweep_positions).collect(),
            max_single_tag_distance_m: s.max_single_tag_distance_m,
            max_multi_only_distance_m: s.max_multi_only_distance_m,
            max_solve_std_xy_m: s.max_solve_std_xy_m,
            known_heading: KnownHeading::from_setting(&s.known_heading),
            std_floor_xy_m: s.std_floor_xy_m,
            std_per_m_single: s.std_per_m_single,
            std_single_tag_per_m2: s.std_single_tag_per_m2,
            std_per_m_multi: s.std_per_m_multi,
            std_floor_theta_rad: s.std_floor_theta_rad,
            gate_stale_s: s.gate_stale_ms * 1e-3,
            gate_pos_tol_m: s.gate_pos_tol_m,
            gate_hdg_tol_rad: s.gate_hdg_tol_deg.to_radians(),
            gate_max_speed: s.gate_max_speed,
            gate_max_omega: s.gate_max_omega_dps.to_radians(),
            gate_confirm: s.gate_confirm,
            gate_new_track_confirm: s.gate_new_track_confirm,
            disabled_tags: ids(&s.disabled_tags).collect(),
        }
    }

    /// Take over only the settings that may change while running. The exposure is
    /// live too, but the sensor must be told: see [`Config::set_exposure_lines`].
    pub fn apply_live(&mut self, s: &Settings) {
        *self = Self {
            exposure_s: self.exposure_s,
            vblank_rows: self.vblank_rows,
            frame_period_s: self.frame_period_s,
            latch_guard_s: self.latch_guard_s,
            camera_matrix: self.camera_matrix,
            distortion: self.distortion,
            robot_to_camera: self.robot_to_camera,
            camera_to_robot: self.camera_to_robot,
            camera_height_m: self.camera_height_m,
            tag_size_m: self.tag_size_m,
            ..Self::from_settings(s)
        };
    }

    /// Call when the sensor's exposure has been changed while running.
    pub fn set_exposure_lines(&mut self, lines: i64) {
        self.exposure_s = exposure_s(lines);
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::from_settings(&Settings::default())
    }
}

fn exposure_s(lines: i64) -> f64 {
    lines as f64 * 7.991 * 1e-6 // ROW_TIME_S in us, rounded as the Python does
}

fn ids(v: &[i64]) -> impl Iterator<Item = i32> + '_ {
    v.iter().filter_map(|&x| i32::try_from(x).ok())
}
