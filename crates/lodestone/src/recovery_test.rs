//! Times how long a lost tag takes to be found again.
//!
//! The camera is blinded by its shortest exposure for a moment, as if something had covered the
//! tag, so the strip loses it and starts searching. Then the exposure comes back, and the clock
//! runs until the next pose.

use std::error::Error;
use std::time::Duration;

use lodestone_common::config::Config;
use lodestone_common::field::Layout;
use serde_json::json;

use crate::camera::SENSOR_W;
use crate::pipeline::{FrameTimes, Pipeline};
use crate::run::Options;
use crate::strip_camera::StripCamera;
use crate::system::mono;

const BLINKS: usize = 40;
/// Long enough to give up on the tag and search the whole sensor several times.
const BLIND_S: f64 = 0.12;
/// Blind for up to this much longer, so that the search is somewhere else every time.
const BLIND_EXTRA_S: f64 = 0.03;
/// Counts as not found after this long.
const GIVE_UP_S: f64 = 1.0;
/// When a tag is found, the strip is already on its way to the next search position. It takes
/// about three frames to come back.
const RETURN_FRAMES: usize = 6;
/// Frames after that, before the next blink. The tag should be in all of them.
const STEADY_FRAMES: usize = 30;
const SHORTEST_EXPOSURE: i64 = 1;

struct Bench {
    camera: StripCamera,
    pipeline: Pipeline,
}

impl Bench {
    /// One frame, as the pipeline would handle it. Whether it gave a pose.
    fn step(&mut self) -> Result<bool, Box<dyn Error>> {
        let frame = self.camera.next(Duration::from_secs(1))?;
        let frame = frame.ok_or("The camera sent no picture for a second.")?;
        let mut posed = false;
        if let Some(y) = frame.strip_y {
            let times = FrameTimes {
                ts: frame.ts,
                capture: frame.ts,
                capture_server: frame.ts,
            };
            let image = self.camera.image();
            let found = self.pipeline.solve(image, SENSOR_W as usize, y, times)?;
            self.pipeline.finish(y, times, found.as_ref());
            posed = found.is_some();
        }
        let t = self.camera.next_applicable_ts();
        let (y, _) = self.pipeline.next_strip(t, t);
        if y != self.camera.requested_y() {
            self.camera.set_strip(y)?;
        }
        Ok(posed)
    }

    /// Poses among the next `n` frames.
    fn poses(&mut self, n: usize) -> Result<usize, Box<dyn Error>> {
        let mut poses = 0;
        for _ in 0..n {
            poses += usize::from(self.step()?);
        }
        Ok(poses)
    }

    /// Blinds the camera for `blind_s`. Then the time until the next pose, if there is one.
    fn blink(&mut self, exposure: i64, blind_s: f64) -> Result<Option<f64>, Box<dyn Error>> {
        self.camera.set_exposure(SHORTEST_EXPOSURE)?;
        let until = mono() + blind_s;
        let mut last = false;
        while mono() < until {
            last = self.step()?;
        }
        let back = mono();
        self.camera.set_exposure(exposure)?;
        if last {
            return Err(
                "It's too bright to hide the tag from the camera. Try in less light.".into(),
            );
        }
        while mono() - back < GIVE_UP_S {
            if self.step()? {
                return Ok(Some(mono() - back));
            }
        }
        Ok(None)
    }
}

pub fn run(args: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let mut args: Vec<String> = args.collect();
    let before = args.len();
    args.retain(|a| a != "--json");
    let as_json = args.len() < before;
    let s = Options::parse(args.into_iter())?.settings;
    let cfg = Config::from_settings(&s);
    let pipeline = Pipeline::new(cfg, &Layout::default(), s.min_tag_px, true)?;
    let offset = Some(s.latch_offset_us * 1e-6).filter(|&o| o != 0.0);
    let camera = StripCamera::live(
        &pipeline.cfg,
        s.exposure_lines,
        s.analog_gain,
        s.hold_mode,
        offset,
        pipeline.tracker.y,
    )?;
    let mut bench = Bench { camera, pipeline };
    bench.poses(100)?; // finds the tag first
    if bench.poses(200)? < 190 {
        return Err(
            "There's no tag in clear view. Put one in front of the camera, in enough \
                    light, and keep it still."
                .into(),
        );
    }

    let (mut found, mut dropped) = (Vec::new(), 0);
    let mut random = 1u64;
    for _ in 0..BLINKS {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        let extra = (random >> 33) as f64 / (1u64 << 31) as f64 * BLIND_EXTRA_S;
        if let Some(t) = bench.blink(s.exposure_lines, BLIND_S + extra)? {
            found.push((t * 1e4).round() / 10.0);
            bench.poses(RETURN_FRAMES)?;
            dropped += STEADY_FRAMES - bench.poses(STEADY_FRAMES)?;
        }
    }
    if as_json {
        println!(
            "{}",
            json!({"blinks": BLINKS, "found_ms": found, "dropped": dropped})
        );
        return Ok(());
    }
    found.sort_unstable_by(f64::total_cmp);
    println!(
        "lost the tag {BLINKS} times, found it again {}",
        found.len()
    );
    if let (Some(typical), Some(slowest)) = (found.get(found.len() / 2), found.last()) {
        println!("time to the next pose: typical {typical:.1} ms, slowest {slowest:.1} ms");
    }
    println!("frames without a pose after that: {dropped}");
    Ok(())
}
