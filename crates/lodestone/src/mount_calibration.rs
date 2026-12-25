//! `lodestone calibrate-mount`: where the camera sits on the robot, measured by the camera.
//!
//! The robot stands in front of tags at measured places relative to it. The tags' corners,
//! averaged over many frames, give the camera's pose in the robot's coordinates. Using the
//! camera's own picture and calibration also catches a lens or sensor that isn't straight in its
//! housing, which measuring the case can't.
//!
//! What limits it, from tests with drawn pictures of three tags 1.1 to 1.9 m away:
//! - Tags measured 3 mm wrong relative to each other turn the result by about 0.4 degrees. Best
//!   is one flat board, laid out with a steel rule.
//! - How square the robot stands goes straight into the result, and can't be noticed.
//! - Noise in the picture hardly matters after averaging.

use std::collections::BTreeMap;
use std::error::Error;
use std::f64::consts::TAU;
use std::fmt;
use std::time::Duration;

use lodestone_common::config::{Config, STRIP_Y_MAX, TAG_FAMILY};
use lodestone_common::field::{Layout, Tag, WPI_TO_CV};
use lodestone_common::geometry::{
    rigid_inverse, rot_x, rot_y, rot_z, rotation, transform, translation, wrap,
};
use lodestone_common::settings::Settings;
use lodestone_napa::{Camera, Detection, SingleTagSolver};
use nalgebra::{Matrix3, Matrix4, Rotation3, SMatrix, SVector, Vector3};
use serde_json::{Value, json};

use crate::camera::SENSOR_W;
use crate::run::Options;
use crate::strip_camera::StripCamera;
use crate::vision::Vision;

pub const EXAMPLE_RIG: &str = include_str!("../mount_rig_example.json");

/// Frames to let pass after moving the strip.
const SETTLE: usize = 6;
/// A tag seen less often isn't used.
const MIN_FRAMES: usize = 10;
/// A worse fit than this means that something was measured wrong.
const GOOD_FIT_PX: f64 = 0.5;
/// Tries for the error estimate. Slow without optimization, so the tests make do with fewer.
const TRIES: usize = if cfg!(test) { 100 } else { 300 };
/// Typical errors of a lens calibration: focal length as a fraction, and center in pixels.
const FOCAL_ERROR: f64 = 0.003;
const CENTER_ERROR_PX: f64 = 1.5;

const NAMES: [&str; 6] = [
    "forward m",
    "right m",
    "up m",
    "roll deg",
    "pitch deg",
    "yaw deg",
];

type Corners = [[f64; 2]; 4];

/// The tags in front of the robot, in its coordinates: x forward, y left, z up. The origin is on
/// the floor, at the robot's center.
///
/// In the file it can also be below the front left corner of the frame, with
/// `"origin": "front-left"`: that's something a jig can touch.
#[derive(Clone, Debug)]
pub struct Rig {
    tag_size: f64,
    /// How well the tags were measured.
    position_error_m: f64,
    angle_error_deg: f64,
    /// The places are still from the frame's front left corner.
    from_corner: bool,
    tags: BTreeMap<i32, Matrix4<f64>>,
}

impl Rig {
    pub fn parse(rig: &Value) -> Result<Self, String> {
        let number = |v: &Value, key: &str, instead: Option<f64>| match &v[key] {
            Value::Null => instead.ok_or(format!("{key} is missing")),
            v => v.as_f64().ok_or(format!("{key} must be a number")),
        };
        let positive = |key: &str, instead: f64| match number(rig, key, Some(instead))? {
            v if v >= 0.0 => Ok(v),
            _ => Err(format!("{key} can't be negative")),
        };
        let list = rig["tags"].as_array().filter(|t| !t.is_empty());
        let mut tags = BTreeMap::new();
        for t in list.ok_or("the rig must have at least one tag")? {
            let id = t["id"].as_i64().and_then(|id| i32::try_from(id).ok());
            let id = id
                .filter(|id| (0..587).contains(id))
                .ok_or(format!("{} isn't a {TAG_FAMILY} tag ID", t["id"]))?;
            let of_tag = |e: String| format!("tag {id}: {e}");
            let get = |key: &str| number(t, key, None).map_err(of_tag);
            let pitch = number(t, "pitch_deg", Some(0.0)).map_err(of_tag)?;
            // Yaw is where the face points; pitch tilts it upward
            let r = rot_z(get("yaw_deg")?.to_radians()) * rot_y(-pitch.to_radians());
            let place = transform(&r, &Vector3::new(get("x")?, get("y")?, get("z")?));
            if tags.insert(id, place).is_some() {
                return Err(format!("tag {id} is there twice"));
            }
        }
        let from_corner = match rig["origin"].as_str() {
            Some("front-left") => true,
            Some("center") => false,
            None if rig["origin"].is_null() => false,
            _ => return Err("origin must be \"front-left\" or \"center\"".into()),
        };
        let tag_size = positive("tag_size_m", 0.1651)?;
        if tag_size == 0.0 {
            return Err("tag_size_m can't be 0".into());
        }
        Ok(Self {
            tag_size,
            position_error_m: positive("tag_position_error_m", 0.003)?,
            angle_error_deg: positive("tag_angle_error_deg", 0.3)?,
            from_corner,
            tags,
        })
    }

    /// With the origin at the center of a robot of this size.
    fn centered(mut self, s: &Settings) -> Self {
        if std::mem::take(&mut self.from_corner) {
            for place in self.tags.values_mut() {
                place[(0, 3)] += s.robot_length_m / 2.0;
                place[(1, 3)] += s.robot_width_m / 2.0;
            }
        }
        self
    }

    /// The corners of a tag, in the order they are detected in.
    fn corners(&self, id: i32) -> [Vector3<f64>; 4] {
        let (h, place) = (self.tag_size / 2.0, &self.tags[&id]);
        [[h, -h], [-h, -h], [-h, h], [h, h]]
            .map(|[y, z]| rotation(place) * Vector3::new(0.0, y, z) + translation(place))
    }

    /// The rig as it could really be, given how well it was measured.
    fn shaken(&self, random: &mut Random) -> Self {
        let mut rig = self.clone();
        for place in rig.tags.values_mut() {
            let mut turn = || (self.angle_error_deg * random.normal()).to_radians();
            let turned = rotation(place) * rot_z(turn()) * rot_y(turn()) * rot_x(turn());
            let off = Vector3::from_fn(|_, _| self.position_error_m * random.normal());
            *place = transform(&turned, &(translation(place) + off));
        }
        rig
    }
}

/// Normally distributed numbers, the same ones every time.
struct Random(u64);

impl Random {
    /// Above 0, up to 1.
    fn even(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64 + f64::EPSILON / 2.0
    }

    fn normal(&mut self) -> f64 {
        (-2.0 * self.even().ln()).sqrt() * (TAU * self.even()).cos()
    }
}

/// The mount values as the settings have them: forward, right, up, roll, pitch (up), yaw.
fn mount_values(robot_to_camera: &Matrix4<f64>) -> [f64; 6] {
    let (r, t) = (rotation(robot_to_camera), translation(robot_to_camera));
    [
        t.x,
        -t.y,
        t.z,
        r[(2, 1)].atan2(r[(2, 2)]).to_degrees(),
        r[(2, 0)].clamp(-1.0, 1.0).asin().to_degrees(),
        r[(1, 0)].atan2(r[(0, 0)]).to_degrees(),
    ]
}

/// `a - b`, with angles the short way around.
fn difference(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    std::array::from_fn(|i| match a[i] - b[i] {
        d if i < 3 => d,
        d => wrap(d.to_radians()).to_degrees(),
    })
}

struct Problem<'a> {
    rig: &'a Rig,
    seen: &'a BTreeMap<i32, Corners>,
    lens: &'a Camera,
}

#[derive(Clone, Debug)]
struct Fit {
    robot_to_camera: Matrix4<f64>,
    /// Between the corners seen and expected, root mean square.
    error_px: f64,
}

impl Problem<'_> {
    /// Where corners were seen minus where they should be. None if one is behind the camera.
    fn residuals(&self, r: &Matrix3<f64>, t: &Vector3<f64>) -> Option<Vec<f64>> {
        let mut out = Vec::with_capacity(self.seen.len() * 8);
        for (id, seen) in self.seen {
            for (point, seen) in self.rig.corners(*id).iter().zip(seen) {
                let p = r * point + t;
                if p.z < 1e-3 {
                    return None;
                }
                let at = self.lens.project(&p);
                out.extend([at.x - seen[0], at.y - seen[1]]);
            }
        }
        Some(out)
    }

    /// Levenberg-Marquardt from a first guess.
    fn refine(&self, guess: &Matrix4<f64>) -> Option<Fit> {
        let inverse = rigid_inverse(guess);
        let mut r = WPI_TO_CV * rotation(&inverse);
        let mut t = WPI_TO_CV * translation(&inverse);
        let cost = |v: &[f64]| v.iter().map(|v| v * v).sum::<f64>();
        let step = |r: &Matrix3<f64>, t: &Vector3<f64>, d: &SVector<f64, 6>| {
            let turn = Rotation3::new(Vector3::new(d[0], d[1], d[2]));
            (turn.matrix() * r, t + Vector3::new(d[3], d[4], d[5]))
        };
        let mut now = self.residuals(&r, &t)?;
        let mut damping = 1e-3;
        for _ in 0..100 {
            let mut hessian = SMatrix::<f64, 6, 6>::zeros();
            let mut gradient = SVector::<f64, 6>::zeros();
            let mut slopes = Vec::with_capacity(6);
            for i in 0..6 {
                let h = 1e-6;
                let side = |sign: f64| {
                    let (r, t) = step(&r, &t, &(SVector::ith(i, sign * h)));
                    self.residuals(&r, &t)
                };
                let (above, below) = (side(1.0)?, side(-1.0)?);
                let slope = above.iter().zip(&below).map(|(a, b)| (a - b) / (2.0 * h));
                slopes.push(slope.collect::<Vec<_>>());
            }
            let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
            for i in 0..6 {
                gradient[i] = dot(&slopes[i], &now);
                for j in 0..6 {
                    hessian[(i, j)] = dot(&slopes[i], &slopes[j]);
                }
            }
            let better = loop {
                let mut damped = hessian;
                for i in 0..6 {
                    damped[(i, i)] *= 1.0 + damping;
                }
                let Some(solved) = damped.cholesky() else {
                    return None; // the corners don't fix the pose
                };
                let d = -solved.solve(&gradient);
                let (nr, nt) = step(&r, &t, &d);
                match self.residuals(&nr, &nt) {
                    Some(new) if cost(&new) < cost(&now) => {
                        damping = (damping * 0.1).max(1e-12);
                        break Some((nr, nt, new, d.norm()));
                    }
                    _ if damping > 1e9 => break None,
                    _ => damping *= 10.0,
                }
            };
            let Some((nr, nt, new, moved)) = better else {
                break;
            };
            let gained = cost(&now) - cost(&new);
            (r, t, now) = (nr, nt, new);
            if moved < 1e-9 || gained < 1e-12 * cost(&now) {
                break;
            }
        }
        let camera_to_robot = transform(&(WPI_TO_CV.transpose() * r), &(WPI_TO_CV.transpose() * t));
        Some(Fit {
            error_px: (cost(&now) / (now.len() / 2) as f64).sqrt(),
            robot_to_camera: rigid_inverse(&camera_to_robot),
        })
    }

    /// The best fit, starting from the mount in the settings and from what each tag says alone.
    /// Of equally good ones, the closest to the settings. With it, whether another fits as well
    /// but is turned differently.
    fn solve(&self, nominal: &Matrix4<f64>) -> Option<(Fit, bool)> {
        let single = SingleTagSolver::new(self.rig.tag_size, f64::INFINITY);
        let mut guesses = vec![*nominal];
        for (&id, &corners) in self.seen {
            let tag = Detection {
                id,
                corners,
                ..Default::default()
            };
            if let Some(pose) = single.solve(&tag, self.lens) {
                let (first, second) = pose.field_to_camera(&self.rig.tags[&id]);
                guesses.push(first);
                guesses.extend(second);
            }
        }
        let turn = |a: &Matrix4<f64>, b: &Matrix4<f64>| {
            let r = rotation(a).transpose() * rotation(b);
            ((r.trace() - 1.0) / 2.0)
                .clamp(-1.0, 1.0)
                .acos()
                .to_degrees()
        };
        let fits: Vec<Fit> = guesses.iter().filter_map(|g| self.refine(g)).collect();
        let rank = |f: &Fit| {
            let off = turn(&f.robot_to_camera, nominal);
            ((f.error_px * 100.0).round(), off)
        };
        let best = fits
            .iter()
            .min_by(|a, b| {
                let ((ea, ta), (eb, tb)) = (rank(a), rank(b));
                ea.total_cmp(&eb).then(ta.total_cmp(&tb))
            })?
            .clone();
        let rival = fits.iter().any(|f| {
            turn(&f.robot_to_camera, &best.robot_to_camera) > 1.0
                && (f.error_px - best.error_px).abs() < 0.3
        });
        Some((best, rival))
    }

    fn error_of(&self, id: i32, fit: &Fit) -> f64 {
        let seen = self.seen.iter().filter(|(i, _)| **i == id);
        let seen = seen.map(|(i, c)| (*i, *c)).collect();
        let inverse = rigid_inverse(&fit.robot_to_camera);
        let (r, t) = (
            WPI_TO_CV * rotation(&inverse),
            WPI_TO_CV * translation(&inverse),
        );
        let v = Problem {
            seen: &seen,
            ..*self
        }
        .residuals(&r, &t);
        v.map_or(f64::NAN, |v| {
            (v.iter().map(|v| v * v).sum::<f64>() / 4.0).sqrt()
        })
    }
}

/// The result without one of the tags. A tag that was measured wrong drags the result along, so
/// leaving it out changes the most.
#[derive(Debug)]
struct Without {
    tag: i32,
    change: [f64; 6],
    error_px: f64,
}

impl Without {
    fn suspicious(&self) -> bool {
        let [_, _, _, roll, pitch, yaw] = self.change.map(f64::abs);
        pitch > 0.3 || yaw > 0.3 || roll > 0.5
    }
}

#[derive(Debug)]
struct Outcome {
    measured: [f64; 6],
    nominal: [f64; 6],
    /// Standard deviation from errors in the rig and the lens calibration.
    sigma: [f64; 6],
    error_px: f64,
    per_tag: BTreeMap<i32, f64>,
    without: Vec<Without>,
    /// Another pose fits about as well.
    unsure: bool,
}

/// `seen` has each tag's corners in the whole sensor's pixels.
fn calibrate(rig: &Rig, seen: &BTreeMap<i32, Corners>, cfg: &Config) -> Result<Outcome, String> {
    let k = &cfg.camera_matrix;
    let lens = |scale: f64, dx: f64, dy: f64| {
        let focal = [k[(0, 0)] * scale, k[(1, 1)] * scale];
        let center = [k[(0, 2)] + dx, k[(1, 2)] + dy];
        Camera::new(focal, center, &cfg.distortion).map_err(|e| e.to_string())
    };
    let real_lens = lens(1.0, 0.0, 0.0)?;
    let problem = Problem {
        rig,
        seen,
        lens: &real_lens,
    };
    let nominal = &cfg.robot_to_camera;
    let (fit, rival) = problem
        .solve(nominal)
        .ok_or("no camera position fits these tags; check the measurements and IDs")?;
    let measured = mount_values(&fit.robot_to_camera);

    let mut without = Vec::new();
    if seen.len() >= 3 {
        for &tag in seen.keys() {
            let mut rest = seen.clone();
            rest.remove(&tag);
            let rest = Problem {
                seen: &rest,
                ..problem
            };
            if let Some((f, _)) = rest.solve(&fit.robot_to_camera) {
                without.push(Without {
                    tag,
                    change: difference(mount_values(&f.robot_to_camera), measured),
                    error_px: f.error_px,
                });
            }
        }
    }

    let mut random = Random(0);
    let (mut squares, mut tries) = ([0.0; 6], 0.0);
    for _ in 0..TRIES {
        let rig = rig.shaken(&mut random);
        let scale = 1.0 + FOCAL_ERROR * random.normal();
        let [dx, dy] = [(); 2].map(|()| CENTER_ERROR_PX * random.normal());
        let lens = lens(scale, dx, dy)?;
        let try_one = Problem {
            rig: &rig,
            seen,
            lens: &lens,
        };
        if let Some(f) = try_one.refine(&fit.robot_to_camera) {
            let off = difference(mount_values(&f.robot_to_camera), measured);
            squares.iter_mut().zip(off).for_each(|(s, d)| *s += d * d);
            tries += 1.0;
        }
    }
    Ok(Outcome {
        measured,
        nominal: mount_values(nominal),
        sigma: squares.map(|s| (s / f64::max(tries, 1.0)).sqrt()),
        error_px: fit.error_px,
        per_tag: seen
            .keys()
            .map(|&id| (id, problem.error_of(id, &fit)))
            .collect(),
        without,
        unsure: seen.len() == 1 && rival,
    })
}

const UNSURE: &str = "With a single tag, two camera angles fit about equally well. This is the one \
                      closer to the current settings. Add a second tag to be sure.";

impl Outcome {
    fn json(&self) -> Value {
        let without: Vec<_> = self
            .without
            .iter()
            .map(|w| {
                let [_, _, up, roll, pitch, yaw] = w.change;
                json!({"tag": w.tag, "pitch": pitch, "yaw": yaw, "roll": roll,
                       "up_cm": up * 100.0, "reproj": w.error_px, "flagged": w.suspicious()})
            })
            .collect();
        json!({
            "ok": true, "measured": self.measured, "nominal": self.nominal, "sigma": self.sigma,
            "reproj": self.error_px, "per_tag": self.per_tag, "leave_one_out": without,
            "note": if self.unsure { UNSURE } else { "" },
        })
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        writeln!(f, "the tags fit to {:.2} px", self.error_px)?;
        for (id, e) in &self.per_tag {
            writeln!(f, "  tag {id}: {e:.2} px")?;
        }
        if self.error_px > GOOD_FIT_PX {
            writeln!(
                f,
                "That's too much: 0.1 to 0.3 is normal. A tag's position or ID is probably wrong, \
                 or the lens calibration is."
            )?;
        }
        for w in self.without.iter().filter(|w| w.suspicious()) {
            writeln!(
                f,
                "check how tag {} was measured: it changes the result a lot",
                w.tag
            )?;
        }
        if self.unsure {
            writeln!(f, "{UNSURE}")?;
        }
        write!(
            f,
            "\n{:11}{:>10}{:>10}{:>10}",
            "", "measured", "settings", "+-"
        )?;
        for (i, name) in NAMES.iter().enumerate() {
            let (m, n, s) = (self.measured[i], self.nominal[i], self.sigma[i]);
            write!(f, "\n{name:11}{m:10.4}{n:10.4}{s:10.4}")?;
        }
        Ok(())
    }
}

/// Every tag's corners, over the whole sensor: a strip at a time.
fn look(
    camera: &mut StripCamera,
    vision: &mut Vision,
    cfg: &Config,
    frames: usize,
) -> Result<BTreeMap<i32, Vec<Corners>>, Box<dyn Error>> {
    let mut seen = BTreeMap::<i32, Vec<Corners>>::new();
    let mut found = Vec::new();
    let mut positions = cfg.sweep_positions.clone();
    positions.push(STRIP_Y_MAX);
    positions.sort_unstable();
    positions.dedup();
    for y in positions {
        camera.set_strip(y)?;
        for i in 0..frames + SETTLE {
            let frame = camera.next(Duration::from_secs(1))?;
            let frame = frame.ok_or("The camera sent no picture for a second.")?;
            let Some(y) = frame.strip_y.filter(|_| i >= SETTLE) else {
                continue;
            };
            vision.detect(cfg, camera.image(), SENSOR_W as usize, y, &mut found)?;
            for tag in &found {
                seen.entry(tag.id).or_default().push(tag.corners);
            }
        }
    }
    Ok(seen)
}

fn median_corners(seen: &[Corners]) -> Corners {
    std::array::from_fn(|corner| {
        std::array::from_fn(|axis| {
            let mut v: Vec<f64> = seen.iter().map(|c| c[corner][axis]).collect();
            v.sort_unstable_by(f64::total_cmp);
            let n = v.len();
            (v[(n - 1) / 2] + v[n / 2]) / 2.0
        })
    })
}

pub fn run(args: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let mut args: Vec<String> = args.collect();
    let before = args.len();
    args.retain(|a| a != "--json");
    let as_json = args.len() < before;
    let mut frames = 150;
    if let Some(i) = args.iter().position(|a| a == "--frames") {
        let n = args.get(i + 1).and_then(|n| n.parse().ok());
        frames = n
            .filter(|n| (MIN_FRAMES..=5000).contains(n))
            .ok_or(format!("--frames needs a number from {MIN_FRAMES} to 5000"))?;
        args.drain(i..i + 2);
    }
    if args.first().is_none_or(|a| a.starts_with("--")) {
        return Err("say which file describes the tags in front of the robot".into());
    }
    let path = args.remove(0);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    let rig = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
    let rig = Rig::parse(&rig).map_err(|e| format!("{path}: {e}"))?;

    let options = Options::parse(args.into_iter())?;
    let s = &options.settings;
    let rig = rig.centered(s);
    let mut cfg = Config::from_settings(s);
    cfg.disabled_tags.clear(); // those are the field's
    let mut layout = Layout::default();
    for (&id, &field_to_tag) in &rig.tags {
        layout.insert(Tag { id, field_to_tag });
    }
    let mut vision = Vision::new(&cfg, &layout, u32::try_from(s.min_tag_px)?, true)?;
    let mut camera = match &options.replay {
        Some(path) => StripCamera::replay(&cfg, path, s.hold_mode, 0)?,
        None => {
            let offset = Some(s.latch_offset_us * 1e-6).filter(|&o| o != 0.0);
            let (exposure, gain) = (s.exposure_lines, s.analog_gain);
            StripCamera::live(&cfg, exposure, gain, s.hold_mode, offset, 0)?
        }
    };
    let seen = look(&mut camera, &mut vision, &cfg, frames)?;
    drop(camera);

    let missing: Vec<_> = rig
        .tags
        .keys()
        .filter(|id| !seen.contains_key(id))
        .collect();
    for (id, corners) in &seen {
        println!("tag {id}: seen in {} frames", corners.len());
    }
    if !missing.is_empty() {
        println!(
            "never saw tags {missing:?}. Check their IDs, and that they're in view, lit, and not \
             too tall for one strip."
        );
    }
    let enough = seen.iter().filter(|(_, c)| c.len() >= MIN_FRAMES);
    let corners: BTreeMap<_, _> = enough.map(|(&id, c)| (id, median_corners(c))).collect();
    let outcome = if corners.is_empty() {
        Err("The camera didn't see any of the tags.".to_string())
    } else {
        calibrate(&rig, &corners, &cfg)
    };
    if as_json {
        let mut out = match &outcome {
            Ok(o) => o.json(),
            Err(e) => json!({"ok": false, "error": e}),
        };
        let counts: BTreeMap<_, _> = seen.iter().map(|(id, c)| (id, c.len())).collect();
        out["seen"] = json!(counts);
        out["missing"] = json!(missing);
        println!("{out}");
    }
    let outcome = outcome?;
    if !as_json {
        println!("{outcome}");
        let [forward, right, ..] = outcome.measured;
        println!(
            "\nAs the settings have it, for a frame of {} x {} m: {:.4} m behind the front edge, \
             {:.4} m from the left edge",
            s.robot_length_m,
            s.robot_width_m,
            s.robot_length_m / 2.0 - forward,
            s.robot_width_m / 2.0 + right
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lodestone_common::geometry::limelight_mount_to_robot_to_camera;

    fn corners(v: &Value) -> BTreeMap<i32, Corners> {
        let tags = v.as_object().unwrap().iter();
        tags.map(|(id, c)| {
            (
                id.parse().unwrap(),
                serde_json::from_value(c.clone()).unwrap(),
            )
        })
        .collect()
    }

    fn six(v: &Value) -> [f64; 6] {
        serde_json::from_value(v.clone()).unwrap()
    }

    /// `mount.json` is what the Python calibration made of the same corners, with OpenCV: clean
    /// ones, noisy ones, a tag measured wrong, and single tags.
    #[test]
    fn agrees_with_opencv() {
        let text = include_str!("../tests/fixtures/mount.json");
        let cases: Vec<Value> = serde_json::from_str(text).unwrap();
        assert!(cases.len() >= 20);
        for (i, c) in cases.iter().enumerate() {
            let rig = Rig::parse(&c["rig"]).unwrap();
            let seen = corners(&c["corners"]);
            let k: Vec<f64> = serde_json::from_value(c["k"].clone()).unwrap();
            let [f, r, u, roll, pitch, yaw] = six(&c["nominal"]);
            let cfg = Config {
                camera_matrix: Matrix3::new(k[0], 0.0, k[2], 0.0, k[1], k[3], 0.0, 0.0, 1.0),
                distortion: serde_json::from_value(c["distortion"].clone()).unwrap(),
                robot_to_camera: limelight_mount_to_robot_to_camera(f, r, u, roll, pitch, yaw),
                ..Config::default()
            };
            let o = calibrate(&rig, &seen, &cfg).unwrap();
            let name = &c["name"];
            let off = difference(o.measured, six(&c["measured"]));
            for (j, d) in off.iter().enumerate() {
                let limit = if j < 3 { 1e-4 } else { 5e-3 };
                assert!(d.abs() < limit, "{i} {name}: {} is off by {d}", NAMES[j]);
            }
            // OpenCV stops a little early, so ours may be better, but never worse
            let better = c["error_px"].as_f64().unwrap() - o.error_px;
            assert!((-1e-6..1e-3).contains(&better), "{i} {name}: {better}");
            // Its random numbers differ, so only about the same
            for (j, (ours, theirs)) in o.sigma.iter().zip(six(&c["sigma"])).enumerate() {
                let ratio = ours / theirs;
                assert!(
                    (0.75..1.33).contains(&ratio),
                    "{i} {name}: +- of {}: {ratio}",
                    NAMES[j]
                );
            }
            let flagged = o.without.iter().filter(|w| w.suspicious()).count();
            assert_eq!(
                flagged > 0,
                name == "wrong tag",
                "{i} {name}: {:?}",
                o.without
            );
        }
    }

    #[test]
    fn rigs_from_the_corner() {
        let tag = |x: f64, y: f64| json!([{"id": 1, "x": x, "y": y, "z": 0.5, "yaw_deg": 180}]);
        let s = Settings {
            robot_length_m: 0.8,
            robot_width_m: 0.6,
            ..Settings::default()
        };
        let place = |rig: Value| Rig::parse(&rig).unwrap().centered(&s).tags[&1];
        // One meter ahead of the front edge, in line with the middle
        let corner = place(json!({"origin": "front-left", "tags": tag(1.0, -0.3)}));
        let center = place(json!({"tags": tag(1.4, 0.0)}));
        assert!((corner - center).abs().max() < 1e-12, "{corner}{center}");
        assert!(Rig::parse(&json!({"origin": "left", "tags": tag(1.0, 0.0)})).is_err());
    }

    #[test]
    fn reads_rigs() {
        let example = serde_json::from_str(EXAMPLE_RIG).unwrap();
        assert_eq!(Rig::parse(&example).unwrap().tags.len(), 3);
        for (rig, why) in [
            (json!({}), "at least one tag"),
            (json!({"tags": [{"id": 600}]}), "isn't a tag36h11"),
            (
                json!({"tags": [{"id": 1, "x": 0, "y": 0, "z": 0}]}),
                "yaw_deg is missing",
            ),
            (
                json!({"tags": [{"id": 1, "x": "a", "y": 0, "z": 0, "yaw_deg": 0}]}),
                "x must be",
            ),
            (
                json!({"tag_size_m": -1, "tags": [{"id": 1, "x": 0, "y": 0, "z": 0, "yaw_deg": 0}]}),
                "negative",
            ),
        ] {
            let e = Rig::parse(&rig).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
    }

    #[test]
    fn mount_values_come_back() {
        let v = [-0.26, 0.33, 0.245, 0.8, 21.5, -107.0];
        let m = limelight_mount_to_robot_to_camera(v[0], v[1], v[2], v[3], v[4], v[5]);
        assert!(
            difference(mount_values(&m), v)
                .iter()
                .all(|d| d.abs() < 1e-12)
        );
    }
}
