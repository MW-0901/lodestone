//! CLOCK_MONOTONIC to ntcore's clocks. ntcore's local clock (us) has its own zero, so the
//! offset is measured; server time = local time + ntcore's server time offset.

use crate::ffi;

/// How often the offset is measured again (s).
const REFRESH_S: f64 = 5.0;

pub struct Clock {
    /// ntcore local time minus CLOCK_MONOTONIC (us).
    offset_us: f64,
    measured_at: f64,
}

impl Clock {
    pub fn new() -> Self {
        Self {
            offset_us: measure(50, ffi::mono, ffi::now),
            measured_at: ffi::mono(),
        }
    }

    pub fn refresh(&mut self) {
        if ffi::mono() - self.measured_at > REFRESH_S {
            *self = Self::new();
        }
    }

    pub fn local_us(&self, t_mono: f64) -> f64 {
        t_mono * 1e6 + self.offset_us
    }
}

/// Reads one clock between two reads of the other, and keeps the tightest of `tries`: a
/// preempted try would put the preemption into every capture time.
fn measure(tries: usize, mono: impl Fn() -> f64, now: impl Fn() -> i64) -> f64 {
    let (mut best, mut offset) = (f64::INFINITY, 0.0);
    for _ in 0..tries {
        let a = mono();
        let n = now();
        let b = mono();
        if b - a < best {
            best = b - a;
            offset = n as f64 - (a + b) * 0.5e6;
        }
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn measure_keeps_the_tightest_try() {
        // Local time is mono + 1000 s. Each read takes 1 us, except in slow tries, where the
        // caller loses the CPU for 3 ms after reading `now`.
        let t = Cell::new(50.0f64);
        let reads = Cell::new(0);
        let mono = || {
            reads.set(reads.get() + 1);
            if reads.get() % 2 == 0 && reads.get() != 14 {
                t.set(t.get() + 3e-3);
            }
            t.set(t.get() + 1e-6);
            t.get()
        };
        let now = || {
            t.set(t.get() + 1e-6);
            (t.get() * 1e6).round() as i64 + 1_000_000_000
        };
        let off = measure(50, mono, now);
        assert!((off - 1e9).abs() < 2.0, "{off}");
    }

    #[test]
    fn conversion() {
        let c = Clock {
            offset_us: -250.0,
            measured_at: 0.0,
        };
        assert_eq!(c.local_us(2.0), 1_999_750.0);
    }

    #[test]
    fn real_clocks_agree() {
        let c = Clock::new();
        let err = c.local_us(ffi::mono()) - ffi::now() as f64;
        assert!(err.abs() < 5000.0, "{err}");
    }
}
