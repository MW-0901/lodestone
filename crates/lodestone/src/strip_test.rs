//! Checks that Lodestone knows which strip position each frame was captured at.
//!
//! The strip moves back and forth between two positions while the camera looks at something
//! still. What each frame shows is compared with what the timing model says about it: first with
//! moves at random moments, to find when a move really takes effect, then with moves made the way
//! the pipeline makes them: some far apart, and some on one frame after another, as in a search.

use std::error::Error;
use std::time::Duration;

use lodestone_common::config::Config;
use serde_json::json;

use crate::camera::{SENSOR_W, STRIP_H};
use crate::run::Options;
use crate::strip_camera::StripCamera;
use crate::system::{mono, spin_until};

/// The two strip positions. They share two thirds of their rows.
const POSITIONS: [i32; 2] = [200, 300];
const MOVES: usize = 150;
/// Frames from one move to the next: long enough for the first to be over.
const FRAMES_PER_MOVE: usize = 12;
/// Searches, and how many moves one after another each has.
const SEARCHES: usize = 60;
const SEARCH_MOVES: usize = 12;
const REFERENCE_FRAMES: usize = 60;
/// A picture is compared as this many averaged blocks in each half of the strip.
const BLOCK: usize = 10;
const COLUMNS: usize = SENSOR_W as usize / BLOCK;
const HALF_ROWS: usize = STRIP_H as usize / BLOCK / 2;
/// How alike a frame and the picture it should match have to be, from -1 to 1, at least.
const MIN_LIKENESS: f32 = 0.6;
/// How much alike the two positions may look.
const MAX_ALIKE: f32 = 0.6;

/// A half strip as the steps in brightness from each block to the one below, with their contrast
/// evened out. Steps, because smooth shading looks much the same after a move; evened out,
/// because lamps flicker.
type Half = Vec<f32>;

fn even_out(mut half: Half) -> Half {
    let mean = half.iter().sum::<f32>() / half.len() as f32;
    half.iter_mut().for_each(|v| *v -= mean);
    let size = half.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
    half.iter_mut().for_each(|v| *v /= size);
    half
}

fn likeness(a: &Half, b: &Half) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn look(image: &[u8]) -> [Half; 2] {
    let mut halves = [(); 2].map(|()| vec![0.0; HALF_ROWS * COLUMNS]);
    for (i, row) in image
        .as_chunks::<{ SENSOR_W as usize }>()
        .0
        .iter()
        .enumerate()
    {
        let block_row = i / BLOCK;
        let half = &mut halves[block_row / HALF_ROWS];
        let out = &mut half[block_row % HALF_ROWS * COLUMNS..][..COLUMNS];
        for (o, pixels) in out.iter_mut().zip(row.as_chunks::<BLOCK>().0) {
            *o += pixels.iter().map(|&p| u32::from(p)).sum::<u32>() as f32;
        }
    }
    halves.map(|h| {
        let below = h[COLUMNS..].iter();
        even_out(below.zip(&h).map(|(b, a)| b - a).collect())
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Seen {
    /// Index into `POSITIONS`.
    At(usize),
    /// The top shows one position and the bottom the other.
    Torn,
    Unclear,
}

/// What the camera sees at each position.
struct References([[Half; 2]; 2]);

impl References {
    /// From several frames at each position. An error if they can't be told apart.
    fn new(frames: &[Vec<[Half; 2]>; 2]) -> Result<Self, String> {
        let average = |frames: &Vec<[Half; 2]>| {
            [0, 1].map(|h| {
                let mut sum = vec![0.0; (HALF_ROWS - 1) * COLUMNS];
                for f in frames {
                    sum.iter_mut().zip(&f[h]).for_each(|(s, v)| *s += v);
                }
                even_out(sum)
            })
        };
        let refs = Self([average(&frames[0]), average(&frames[1])]);
        for h in [0, 1] {
            for (p, frames) in frames.iter().enumerate() {
                let good = |f: &&[Half; 2]| likeness(&f[h], &refs.0[p][h]) >= MIN_LIKENESS;
                if frames.iter().filter(good).count() * 10 < frames.len() * 9 {
                    return Err(
                        "The picture is too dark or too plain, or something in it is \
                                moving. Point the camera at something still with some detail, \
                                in more light."
                            .into(),
                    );
                }
            }
            if likeness(&refs.0[0][h], &refs.0[1][h]) > MAX_ALIKE {
                return Err(
                    "The picture looks the same when the strip moves. Point the camera \
                            at something with more detail, from top to bottom."
                        .into(),
                );
            }
        }
        Ok(refs)
    }

    fn compare(&self, frame: &[Half; 2]) -> Seen {
        let half = |h: usize| {
            let [a, b] = [0, 1].map(|p| likeness(&frame[h], &self.0[p][h]));
            let between = 1.0 - likeness(&self.0[0][h], &self.0[1][h]);
            let clear = a.max(b) >= MIN_LIKENESS && (a - b).abs() > 0.3 * between;
            clear.then_some(usize::from(b > a))
        };
        match (half(0), half(1)) {
            (Some(a), Some(b)) if a == b => Seen::At(a),
            (Some(_), Some(_)) => Seen::Torn,
            _ => Seen::Unclear,
        }
    }
}

/// How the frames of one part compared.
#[derive(Clone, Debug, Default, PartialEq)]
struct Tally {
    moves: usize,
    /// Frames whose strip position Lodestone was sure of.
    checked: usize,
    /// Of those, how many showed the other position.
    wrong: usize,
    torn: usize,
    unclear: usize,
    /// Frames it wasn't sure of, which it drops.
    unsure: usize,
}

impl Tally {
    /// Frames that weren't, or not clearly, at the position Lodestone was sure of.
    fn misplaced(&self) -> usize {
        self.wrong + self.torn + self.unclear
    }

    fn add(&mut self, known: Option<i32>, seen: Seen) {
        let Some(y) = known else {
            self.unsure += 1;
            return;
        };
        self.checked += 1;
        match seen {
            Seen::At(p) => self.wrong += usize::from(POSITIONS[p] != y),
            Seen::Torn => self.torn += 1,
            Seen::Unclear => self.unclear += 1,
        }
    }
}

/// When moves take effect, in seconds from the end of the write to a frame's timestamp.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Switch {
    /// The latest frame that still showed the old position.
    old: f64,
    /// The earliest that showed the new one.
    new: f64,
}

impl Switch {
    const NONE: Self = Self {
        old: f64::NEG_INFINITY,
        new: f64::INFINITY,
    };

    fn add(&mut self, after: f64, seen: Seen, to: usize) {
        match seen {
            Seen::At(p) if p == to => self.new = self.new.min(after),
            Seen::At(_) => self.old = self.old.max(after),
            _ => {}
        }
    }

    fn middle(&self) -> f64 {
        0.5 * (self.old + self.new)
    }
}

struct Bench {
    camera: StripCamera,
    at: usize,
}

impl Bench {
    fn frame(&mut self) -> Result<(f64, Option<i32>), Box<dyn Error>> {
        let f = self.camera.next(Duration::from_secs(1))?;
        let f = f.ok_or("The camera sent no picture for a second.")?;
        Ok((f.ts, f.strip_y))
    }

    fn references(&mut self) -> Result<References, Box<dyn Error>> {
        let mut looks = [Vec::new(), Vec::new()];
        // Twice at each, so that something moving slowly shows up as a difference
        for i in 0..4 {
            self.at = i % 2;
            self.camera.set_strip(POSITIONS[self.at])?;
            for _ in 0..8 {
                self.frame()?;
            }
            for _ in 0..REFERENCE_FRAMES / 2 {
                self.frame()?;
                looks[self.at].push(look(self.camera.image()));
            }
        }
        Ok(References::new(&looks)?)
    }

    /// Moves back and forth. `any_time` moves at random moments, not at safe ones.
    fn moves(
        &mut self,
        refs: &References,
        any_time: bool,
    ) -> Result<(Tally, Switch), Box<dyn Error>> {
        let (mut tally, mut switch) = (Tally::default(), Switch::NONE);
        let mut random = 1u64;
        for _ in 0..MOVES {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let wait = (random >> 33) as f64 / (1u64 << 31) as f64 * self.camera.period();
            spin_until(mono() + wait);
            self.at = 1 - self.at;
            let y = POSITIONS[self.at];
            if any_time {
                self.camera.set_strip_now(y)?;
            } else {
                self.camera.set_strip(y)?;
            }
            let done = self.camera.moved_at();
            tally.moves += 1;
            for _ in 0..FRAMES_PER_MOVE {
                let (ts, known) = self.frame()?;
                let seen = refs.compare(&look(self.camera.image()));
                tally.add(known, seen);
                switch.add(ts - done, seen, self.at);
            }
        }
        Ok((tally, switch))
    }

    /// Moves on every frame for a while, then rests, again and again.
    fn searches(&mut self, refs: &References, tally: &mut Tally) -> Result<(), Box<dyn Error>> {
        let mut random = 7u64;
        for _ in 0..SEARCHES {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let wait = (random >> 33) as f64 / (1u64 << 31) as f64 * self.camera.period();
            spin_until(mono() + wait);
            for i in 0..SEARCH_MOVES + 4 {
                if i < SEARCH_MOVES {
                    self.at = 1 - self.at;
                    self.camera.set_strip(POSITIONS[self.at])?;
                    tally.moves += 1;
                }
                let (_, known) = self.frame()?;
                tally.add(known, refs.compare(&look(self.camera.image())));
            }
        }
        Ok(())
    }
}

pub fn run(args: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let mut args: Vec<String> = args.collect();
    let before = args.len();
    args.retain(|a| a != "--json");
    let as_json = args.len() < before;
    let s = Options::parse(args.into_iter())?.settings;
    let cfg = Config::from_settings(&s);
    let offset = Some(s.latch_offset_us * 1e-6).filter(|&o| o != 0.0);
    let camera = StripCamera::live(
        &cfg,
        s.exposure_lines,
        s.analog_gain,
        s.hold_mode,
        offset,
        POSITIONS[0],
    )?;
    let used = camera.latch_offset();
    let mut bench = Bench { camera, at: 0 };
    let refs = bench.references()?;
    let (any_time, switch) = bench.moves(&refs, true)?;
    let (mut tally, _) = bench.moves(&refs, false)?;
    bench.searches(&refs, &mut tally)?;
    if !(switch.old.is_finite() && switch.new.is_finite()) {
        return Err("The strip never moved, though the camera accepted the moves.".into());
    }
    let us = |s: f64| (s * 1e6).round();
    if as_json {
        let out = json!({
            "moves": tally.moves, "checked": tally.checked, "wrong": tally.wrong,
            "torn": tally.torn, "unclear": tally.unclear, "unsure": tally.unsure,
            // Frames that would be placed wrongly if a move ever landed at a bad moment
            "misplaced_any_time": any_time.misplaced(), "checked_any_time": any_time.checked,
            "old_us": us(switch.old), "new_us": us(switch.new),
            "used_us": us(used), "guard_us": us(cfg.latch_guard_s),
        });
        println!("{out}");
        return Ok(());
    }
    println!(
        "{} moves, {} frames checked: {} at the wrong position, {} torn, {} unclear; {} dropped \
         as unsure",
        tally.moves, tally.checked, tally.wrong, tally.torn, tally.unclear, tally.unsure
    );
    println!(
        "a move takes effect {:.0} us after its write (between {:.0} and {:.0}); using {:.0} \
         +-{:.0}",
        us(switch.middle()),
        us(switch.old),
        us(switch.new),
        us(used),
        us(cfg.latch_guard_s)
    );
    println!(
        "moving at random moments instead of safe ones: {} of {} frames misplaced",
        any_time.misplaced(),
        any_time.checked
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A strip of a made-up scene, with its top row at `y`.
    fn strip(y: i32, noise: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut n = noise;
        for row in y..y + STRIP_H as i32 {
            for x in 0..SENSOR_W as i32 {
                n = n.wrapping_mul(1664525).wrapping_add(1013904223);
                let block = (row / 23 * 7 + x / 41 * 13) % 11;
                out.push((40 + block * 12) as u8 + (n >> 28) as u8);
            }
        }
        out
    }

    fn references() -> References {
        let frames = POSITIONS.map(|y| (0..5).map(|n| look(&strip(y, n))).collect());
        References::new(&frames).unwrap()
    }

    #[test]
    fn tells_positions_and_torn_frames_apart() {
        let refs = references();
        let [a, b] = POSITIONS.map(|y| strip(y, 99));
        assert_eq!(refs.compare(&look(&a)), Seen::At(0));
        assert_eq!(refs.compare(&look(&b)), Seen::At(1));
        // Flicker, and a raised black level
        let dimmer: Vec<u8> = b.iter().map(|&p| p / 2 + 30).collect();
        assert_eq!(refs.compare(&look(&dimmer)), Seen::At(1));
        let half = a.len() / 2;
        let torn = [&a[..half], &b[half..]].concat();
        assert_eq!(refs.compare(&look(&torn)), Seen::Torn);
        assert_eq!(refs.compare(&look(&strip(440, 1))), Seen::Unclear);
    }

    #[test]
    fn refuses_a_scene_it_cannot_use() {
        let frames = |f: &dyn Fn(i32, u32) -> Vec<u8>| {
            let looks = POSITIONS.map(|y| (0..5).map(|n| look(&f(y, n))).collect());
            References::new(&looks).err().unwrap_or_default()
        };
        let dark = |_, seed: u32| {
            let mut n = seed + 1;
            let mut noise = || {
                n = n.wrapping_mul(1664525).wrapping_add(1013904223);
                (n >> 30) as u8
            };
            (0..STRIP_H * SENSOR_W).map(|_| noise()).collect()
        };
        assert!(frames(&dark).contains("too dark"));
        assert!(frames(&|_, n| strip(0, n)).contains("looks the same"));
        assert_eq!(frames(&strip), "");
    }

    #[test]
    fn counts_frames_and_finds_the_switch() {
        let mut t = Tally::default();
        t.add(Some(200), Seen::At(0));
        t.add(Some(200), Seen::At(1));
        t.add(Some(300), Seen::Torn);
        t.add(Some(300), Seen::Unclear);
        t.add(None, Seen::At(1));
        let want = (4, 1, 1, 1, 1);
        assert_eq!((t.checked, t.wrong, t.torn, t.unclear, t.unsure), want);

        let mut s = Switch::NONE;
        for (after, p) in [(-0.002, 0), (-0.0004, 0), (-0.0002, 1), (0.001, 1)] {
            s.add(after, Seen::At(p), 1);
        }
        s.add(-0.0003, Seen::Torn, 1);
        assert_eq!((s.old, s.new), (-0.0004, -0.0002));
        assert!((s.middle() + 0.0003).abs() < 1e-12);
    }
}
