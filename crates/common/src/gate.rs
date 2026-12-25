//! Temporal outlier gate and std-dev model for 400 Hz measurements.
//!
//! At 400 fps consecutive frames are 2.5 ms apart, so the robot moves ~1 cm between
//! them. A pose that jumps away from the recent track is almost certainly a bad solve
//! (wrong single-tag ambiguity pick, degenerate multi-tag geometry). It is held back;
//! if several consecutive frames agree with each other on the new position, the track
//! is reset to it (the robot really is there, e.g. the first frames after
//! re-acquiring).
//!
//! The gate uses only Lodestone's own vision track, never robot odometry, so odometry
//! faults can't make it reject good measurements.

use std::collections::VecDeque;

use crate::config::{Config, MIN_THETA_STD_DEV, MIN_XY_STD_DEV, STD_RATE_SCALE};
use crate::geometry::{Pose2d, wrap};
use crate::pycompat::py_max;

const TRACK_LEN: usize = 8;

/// What the gate did with a pose. The strings are the telemetry codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateDecision {
    /// Agrees with the track: publish.
    Ok,
    /// Enough agreeing frames to start a track: publish.
    NewConfirm,
    /// Enough agreeing frames to move the track: publish.
    Reset,
    /// Waiting for more frames to start a track.
    NewPending,
    /// Disagrees with the track.
    RejPending,
}

impl GateDecision {
    pub fn accepted(self) -> bool {
        matches!(self, Self::Ok | Self::NewConfirm | Self::Reset)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NewConfirm => "new_confirm",
            Self::Reset => "reset",
            Self::NewPending => "new_pending",
            Self::RejPending => "rej_pending",
        }
    }
}

type Entry = (f64, Pose2d);

#[derive(Clone, Debug, Default)]
pub struct TrackGate {
    track: VecDeque<Entry>,
    pending: Vec<Entry>,
    /// Poses held back so far.
    pub rejected: u64,
    /// Times the track jumped to a new position.
    pub resets: u64,
}

impl TrackGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Time and pose of the newest accepted measurement.
    pub fn last_accepted(&self) -> Option<(f64, Pose2d)> {
        self.track.back().copied()
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Decide whether the pose measured at `t` (seconds) should be published.
    pub fn check(&mut self, cfg: &Config, t: f64, pose: Pose2d) -> GateDecision {
        let p = (t, pose);
        let last = match self.track.back() {
            Some(&last) if t - last.0 <= cfg.gate_stale_s => last,
            _ => return self.check_new_track(cfg, p),
        };
        if agrees(cfg, &last, &p) {
            self.extend_track([p]);
            self.pending.clear();
            return GateDecision::Ok;
        }
        // Disagrees with the track: candidate for a new track
        if self.pending.last().is_some_and(|q| !agrees(cfg, q, &p)) {
            self.pending.clear();
        }
        self.pending.push(p);
        if self.pending.len() as i64 >= cfg.gate_confirm {
            self.start_track();
            self.resets += 1;
            return GateDecision::Reset;
        }
        self.rejected += 1;
        GateDecision::RejPending
    }

    /// A new track is published only once several frames agree, so a bad first solve
    /// (common right after re-acquiring) can't start it.
    fn check_new_track(&mut self, cfg: &Config, p: Entry) -> GateDecision {
        self.track.clear();
        let continues = self
            .pending
            .last()
            .is_some_and(|q| p.0 - q.0 <= cfg.gate_stale_s && agrees(cfg, q, &p));
        if !continues {
            self.pending.clear();
        }
        self.pending.push(p);
        if self.pending.len() as i64 >= cfg.gate_new_track_confirm {
            self.start_track();
            return GateDecision::NewConfirm;
        }
        self.rejected += 1;
        GateDecision::NewPending
    }

    fn start_track(&mut self) {
        self.track.clear();
        let pending = std::mem::take(&mut self.pending);
        self.extend_track(pending);
    }

    fn extend_track(&mut self, entries: impl IntoIterator<Item = Entry>) {
        self.track.extend(entries);
        while self.track.len() > TRACK_LEN {
            self.track.pop_front();
        }
    }
}

fn agrees(cfg: &Config, a: &Entry, b: &Entry) -> bool {
    let dt = (b.0 - a.0).abs();
    let (a, b) = (a.1, b.1);
    (b.x - a.x).hypot(b.y - a.y) <= cfg.gate_pos_tol_m + cfg.gate_max_speed * dt
        && wrap(b.theta - a.theta).abs() <= cfg.gate_hdg_tol_rad + cfg.gate_max_omega * dt
}

/// Std devs (x, y, theta) to publish, from the solver's.
///
/// The solver already models field and calibration error (it grows with distance and
/// dominates NAPA's corner-noise-only covariance). This scales for the measurement
/// rate: WPILib's estimator applies a fixed gain per measurement, so 400 Hz
/// measurements must each count for less than 50 Hz ones.
pub fn model_std_devs(std_x: f64, std_y: f64, std_theta: f64) -> [f64; 3] {
    [
        py_max(std_x, MIN_XY_STD_DEV) * STD_RATE_SCALE,
        py_max(std_y, MIN_XY_STD_DEV) * STD_RATE_SCALE,
        py_max(std_theta, MIN_THETA_STD_DEV) * STD_RATE_SCALE,
    ]
}
