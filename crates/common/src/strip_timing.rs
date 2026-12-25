//! Which strip position a frame was captured at.
//!
//! Neither the sensor nor V4L2 says so. It is inferred from when each move's I2C
//! write completed and the frame's timestamp; frames too close to a switch are
//! ambiguous (dropped).

use std::collections::VecDeque;

use crate::config::{Config, HOLD_TIMING, LATCH_MARGIN_S};

const MAX_MOVES: usize = 64;
/// Extra wait so a delayed write lands clearly outside the guard band.
const DELAY_MARGIN_S: f64 = 2e-5;
/// The hold mode where the sensor keeps a move aside until the next frame.
const GROUP_LAUNCH: i64 = 2;

/// A move whose write completed at `w` applies to frames with ts >= w + offset.
/// Frames with ts within +-guard of that boundary are ambiguous.
#[derive(Clone, Debug)]
pub struct StripTiming {
    offset: f64,
    guard: f64,
    pre_guard: f64,
    write_s: f64,
    /// A write that starts before the last move took effect cancels that move.
    one_pending: bool,
    moves: VecDeque<(f64, i32)>, // (write completed at, strip top row)
}

impl StripTiming {
    /// Writes must not complete in (boundary - `pre_guard_s`, boundary + `guard_s`).
    pub fn new(
        initial_y: i32,
        offset_s: f64,
        guard_s: f64,
        pre_guard_s: f64,
        write_s: f64,
    ) -> Self {
        Self {
            offset: offset_s,
            guard: guard_s,
            pre_guard: guard_s.max(pre_guard_s),
            write_s,
            one_pending: false,
            moves: VecDeque::from([(-1e18, initial_y)]),
        }
    }

    /// The real sensor with driver hold mode 0..=2 (None for any other mode).
    /// `latch_offset_s` replaces the measured offset.
    pub fn for_hold_mode(
        cfg: &Config,
        hold_mode: i64,
        latch_offset_s: Option<f64>,
        initial_y: i32,
    ) -> Option<Self> {
        let h = HOLD_TIMING.get(usize::try_from(hold_mode).ok()?)?;
        let mut timing = Self::new(
            initial_y,
            latch_offset_s.unwrap_or(h.latch_offset_s),
            cfg.latch_guard_s,
            h.latch_pre_guard_s,
            h.i2c_write_s,
        );
        timing.one_pending = hold_mode == GROUP_LAUNCH;
        Some(timing)
    }

    /// The simulated camera: latches at exposure start + margin, after an I2C write
    /// of 0.25 ms, with no black-level glitch.
    pub fn for_sim(cfg: &Config, initial_y: i32) -> Self {
        Self::new(
            initial_y,
            cfg.exposure_s + LATCH_MARGIN_S,
            cfg.latch_guard_s,
            0.0,
            0.00025,
        )
    }

    pub fn offset(&self) -> f64 {
        self.offset
    }

    /// Expected duration of a strip write.
    pub fn write_s(&self) -> f64 {
        self.write_s
    }

    pub fn record_move(&mut self, completed_at: f64, y: i32) {
        if self.moves.len() == MAX_MOVES {
            self.moves.pop_front();
        }
        self.moves.push_back((completed_at, y));
    }

    /// Strip top row of the frame with timestamp `ts`; None if ambiguous.
    pub fn strip_for(&self, ts: f64) -> Option<i32> {
        let mut y = self.moves.front()?.1;
        for &(w, move_y) in &self.moves {
            let boundary = w + self.offset;
            if (ts - boundary).abs() < self.guard {
                return None;
            }
            if ts >= boundary {
                y = move_y;
            }
        }
        Some(y)
    }

    /// Seconds to wait before writing, so that the write doesn't complete in
    /// (boundary - pre_guard, boundary + guard) of a frame's latch boundary: just
    /// before it the first new frame can get a black-level glitch (real OV9281, hold
    /// 0/1), and within +-guard the frame is ambiguous. The move then lands one frame
    /// later, cleanly. With `one_pending`, it also waits for the last move to take effect.
    pub fn write_delay(&self, now: f64, last_ts: Option<f64>, period: f64) -> f64 {
        let Some(last_ts) = last_ts.filter(|_| period > 0.0) else {
            return 0.0;
        };
        let wait = if self.one_pending {
            self.pending_until(last_ts, period, now) - now
        } else {
            0.0
        };
        let done = now + wait + self.write_s;
        let n = ((done + self.offset - last_ts) / period).floor();
        for k in [n, n + 1.0, n + 2.0] {
            let boundary = last_ts + k * period - self.offset;
            if boundary - self.pre_guard < done && done < boundary + self.guard {
                return wait + boundary + self.guard + DELAY_MARGIN_S - done;
            }
        }
        wait
    }

    /// When the last move has surely taken effect; `now` if it already has.
    fn pending_until(&self, last_ts: f64, period: f64, now: f64) -> f64 {
        let written = self.moves.back().map_or(f64::NEG_INFINITY, |m| m.0);
        let frames = ((written + self.offset - last_ts) / period).ceil();
        (last_ts + frames * period - self.offset + self.guard).max(now)
    }

    /// Timestamp of the first frame that a move written now would apply to.
    pub fn next_applicable_ts(&self, now: f64, last_ts: Option<f64>, period: f64) -> f64 {
        let Some(last) = last_ts else {
            return now + self.offset + period;
        };
        let done = now + self.write_delay(now, last_ts, period) + self.write_s;
        let n = ((done + self.offset + self.guard - last) / period)
            .ceil()
            .max(1.0);
        last + n * period
    }
}
