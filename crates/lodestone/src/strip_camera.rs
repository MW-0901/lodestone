//! Where strips come from: the camera, or a recording played back at the camera's speed.
use crate::camera::{self, CID_EXPOSURE, CID_GAIN, CID_HOLD, Capture, SENSOR_W, STRIP_H};
use crate::system::{mono, spin_until};
use lodestone_common::config::Config;
use lodestone_common::strip_timing::StripTiming;
use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

const STRIP_BYTES: usize = (SENSOR_W * STRIP_H) as usize;

/// A frame's metadata; its pixels are in [`StripCamera::image`].
#[derive(Clone, Copy, Debug)]
pub struct StripFrame {
    /// CLOCK_MONOTONIC seconds.
    pub ts: f64,
    /// Frames missed since the previous one.
    pub skipped: u32,
    /// Image row of the strip's top. None if the strip may have been moving, or the frame is
    /// damaged.
    pub strip_y: Option<i32>,
    pub seq: u64,
}

enum Source {
    Live(Capture),
    Replay(Replay),
}

/// Strips recorded with their positions: "LDRP", a u32 count, then for each an i32 position and
/// 1280 x 300 gray pixels. Little-endian.
struct Replay {
    strips: Vec<(i32, Vec<u8>)>,
    start: f64,
    next: u64,
}

pub struct StripCamera {
    source: Source,
    image: Vec<u8>,
    timing: StripTiming,
    requested_y: i32,
    moved_at: f64,
    last_ts: Option<f64>,
    /// The real frame period, learned from the timestamps.
    period: f64,
    nominal_period: f64,
    seq: u64,
}

impl StripCamera {
    pub fn live(
        cfg: &Config,
        exposure: i64,
        gain: i64,
        hold_mode: i64,
        latch_offset_s: Option<f64>,
        initial_y: i32,
    ) -> io::Result<Self> {
        let timing = timing(cfg, hold_mode, latch_offset_s, initial_y)?;
        let nodes = camera::setup(STRIP_H, cfg.vblank_rows as i32, exposure as i32)?;
        // Before streaming, so that no frame is from an earlier run's strip position
        let sensor = camera::sys::open(&nodes.subdev, false)?;
        camera::set_control(&sensor, CID_HOLD, hold_mode as i32)?;
        camera::set_control(&sensor, CID_GAIN, gain as i32)?;
        camera::write_strip(&sensor, initial_y)?;
        let capture = Capture::start(&nodes, STRIP_H)?;
        Ok(Self::new(cfg, Source::Live(capture), timing, initial_y))
    }

    pub fn replay(cfg: &Config, path: &Path, hold_mode: i64, initial_y: i32) -> io::Result<Self> {
        let timing = timing(cfg, hold_mode, None, initial_y)?;
        let replay = Replay {
            strips: read_strips(path)?,
            start: mono() + 0.05,
            next: 0,
        };
        Ok(Self::new(cfg, Source::Replay(replay), timing, initial_y))
    }

    fn new(cfg: &Config, source: Source, timing: StripTiming, initial_y: i32) -> Self {
        Self {
            source,
            image: vec![0; STRIP_BYTES],
            timing,
            requested_y: initial_y,
            moved_at: 0.0,
            last_ts: None,
            period: cfg.frame_period_s,
            nominal_period: cfg.frame_period_s,
            seq: 0,
        }
    }

    /// The last frame's pixels.
    pub fn image(&self) -> &[u8] {
        &self.image
    }

    pub fn requested_y(&self) -> i32 {
        self.requested_y
    }

    /// When the last move's write was done.
    pub fn moved_at(&self) -> f64 {
        self.moved_at
    }

    pub fn period(&self) -> f64 {
        self.period
    }

    pub fn latch_offset(&self) -> f64 {
        self.timing.offset()
    }

    /// The newest frame, waiting for one if needed. None on timeout.
    pub fn next(&mut self, timeout: Duration) -> io::Result<Option<StripFrame>> {
        let (ts, skipped, known_y) = match &mut self.source {
            Source::Live(capture) => {
                let Some(f) = capture.next_frame(&mut self.image, timeout)? else {
                    return Ok(None);
                };
                (f.ts, f.skipped, f.error.then_some(None))
            }
            Source::Replay(r) => {
                let period = self.nominal_period;
                let due = ((mono() - r.start) / period).max(0.0) as u64;
                let k = r.next.max(due);
                let ts = r.start + k as f64 * period;
                spin_until(ts);
                let skipped = (k - r.next) as u32;
                r.next = k + 1;
                let (y, strip) = &r.strips[(k % r.strips.len() as u64) as usize];
                self.image.copy_from_slice(strip);
                (ts, skipped, Some(Some(*y)))
            }
        };
        if let Some(last) = self.last_ts {
            let p = (ts - last) / f64::from(skipped + 1);
            if p > 0.5 * self.nominal_period && p < 2.0 * self.nominal_period {
                self.period += 0.02 * (p - self.period);
            }
        }
        self.last_ts = Some(ts);
        self.seq += 1 + u64::from(skipped);
        Ok(Some(StripFrame {
            ts,
            skipped,
            strip_y: known_y.unwrap_or_else(|| self.timing.strip_for(ts)),
            seq: self.seq,
        }))
    }

    /// Move the strip. Blocks for the I2C write, and first until it can't land in the
    /// middle of a frame's latch.
    pub fn set_strip(&mut self, y: i32) -> io::Result<()> {
        let now = mono();
        spin_until(now + self.timing.write_delay(now, self.last_ts, self.period));
        self.set_strip_now(y)
    }

    /// Like `set_strip`, but without waiting for a safe moment.
    pub fn set_strip_now(&mut self, y: i32) -> io::Result<()> {
        match &self.source {
            Source::Live(capture) => capture.set_strip(y)?,
            Source::Replay(_) => spin_until(mono() + self.timing.write_s()),
        }
        self.moved_at = mono();
        self.timing.record_move(self.moved_at, y);
        self.requested_y = y;
        Ok(())
    }

    /// Timestamp of the first frame that a move now would apply to.
    pub fn next_applicable_ts(&self) -> f64 {
        self.timing
            .next_applicable_ts(mono(), self.last_ts, self.period)
    }

    pub fn set_exposure(&self, lines: i64) -> io::Result<()> {
        self.control(CID_EXPOSURE, lines)
    }

    pub fn set_gain(&self, gain: i64) -> io::Result<()> {
        self.control(CID_GAIN, gain)
    }

    fn control(&self, id: u32, value: i64) -> io::Result<()> {
        match &self.source {
            Source::Live(capture) => camera::set_control(&capture.sensor, id, value as i32),
            Source::Replay(_) => Ok(()),
        }
    }
}

fn timing(cfg: &Config, mode: i64, offset: Option<f64>, y: i32) -> io::Result<StripTiming> {
    StripTiming::for_hold_mode(cfg, mode, offset, y)
        .ok_or_else(|| io::Error::other(format!("hold mode must be 0, 1 or 2, not {mode}")))
}

/// Read a recording (see [`Replay`]).
pub fn read_strips(path: &Path) -> io::Result<Vec<(i32, Vec<u8>)>> {
    let bad = |why: &str| {
        let text = format!("{}: {why}", path.display());
        io::Error::new(io::ErrorKind::InvalidData, text)
    };
    let mut file = io::BufReader::new(std::fs::File::open(path)?);
    let mut word = [0; 4];
    file.read_exact(&mut word)?;
    if &word != b"LDRP" {
        return Err(bad("not a strip recording"));
    }
    file.read_exact(&mut word)?;
    let mut strips = Vec::new();
    for _ in 0..u32::from_le_bytes(word) {
        file.read_exact(&mut word)?;
        let mut strip = vec![0; STRIP_BYTES];
        file.read_exact(&mut strip)?;
        strips.push((i32::from_le_bytes(word), strip));
    }
    if strips.is_empty() {
        return Err(bad("no strips"));
    }
    Ok(strips)
}
