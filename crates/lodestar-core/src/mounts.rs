//! Where to put a robot's cameras: the mounts that see enough tags wherever autonomous starts, and
//! then as many as possible over the rest of the field.
//!
//! It knows the field, but of the robot only the areas where cameras can't go. So a camera never looks
//! across the rest of the robot, and an area hides what's behind it. Other robots and loose game
//! pieces aren't there either. How exact poses are is an estimate that no robot has confirmed yet.
use crate::Result;
use crate::field_model::Field;
use crate::parallel::parallel;
use crate::sight::{Sight, Tags};
use lodestone_common::Pose2d;
use lodestone_common::config::STRIP_H;
use lodestone_common::field::{DEFAULT_MAX_VIEW_ANGLE_DEG, Layout};
use lodestone_common::geometry::{limelight_mount_to_robot_to_camera, rotation, translation};
use nalgebra::{Matrix3, RowVector3, Vector2, Vector3};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Across the black square of an FRC tag.
const TAG_SIZE_M: f64 = 0.1651;
/// The pictures of every camera here.
const PICTURE: [f64; 2] = [1280.0, 800.0];
/// Lodestone's usual limits: a smaller tag isn't looked for, and a farther one gives no pose.
const MIN_TAG_PX: f64 = 24.0;
const MAX_DISTANCE_M: f64 = 6.0;
/// The rows that tags can be in at the same time: those of a strip, without its edges.
const STRIP_ROWS: f64 = STRIP_H as f64 - 2.0 * 24.0;
/// How far off a corner may be found.
const CORNER_NOISE_PX: f64 = 1.0;
/// How far off a tag may be on the field. Nobody knows, and the best mounts depend on it, so they
/// have to be good for all of these.
const TAG_PLACEMENT_M: [f64; 3] = [0.005, 0.01, 0.015];
/// A pose this uncertain is worth half as much as an exact one, or a third if both are.
const HALF_POSITION_M: f64 = 0.05;
const HALF_HEADING_DEG: f64 = 1.5;
/// Of a pose from one tag, which can be mirrored, next to one from two.
const ONE_TAG: f64 = 0.25;
/// Nothing smaller can be told from the rounding of what blocks the view.
const DEPENDABLE: f64 = 0.99;
pub const MAX_CAMERAS: usize = 6;
/// How much a set of mounts may miss of the best score. All of the field is worth 1.
const CLOSE_ENOUGH: f64 = 0.002;

/// Seen from above. The robot's center is the middle of it.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "shape", rename_all = "lowercase")]
pub enum Chassis {
    /// Without bumpers, in m: front to back, and side to side.
    Rectangle {
        length: f64,
        width: f64,
    },
    Circle {
        radius: f64,
    },
}

impl Chassis {
    /// Front to back and side to side. A circle's are those of the square around it.
    fn size(&self) -> [f64; 2] {
        match *self {
            Self::Rectangle { length, width } => [length, width],
            Self::Circle { radius } => [2.0 * radius; 2],
        }
    }

    /// Whether a point is at least `room` inside the edge.
    fn contains(&self, p: Vector2<f64>, room: f64) -> bool {
        match *self {
            Self::Rectangle { length, width } => {
                p.x.abs() <= length / 2.0 - room && p.y.abs() <= width / 2.0 - room
            }
            Self::Circle { radius } => p.norm() <= radius - room,
        }
    }

    /// Points all around, `room` inside the edge.
    fn ring(&self, room: f64, step: f64) -> Vec<Vector2<f64>> {
        match *self {
            Self::Rectangle { length, width } => {
                outline([length / 2.0 - room, width / 2.0 - room], step)
            }
            Self::Circle { radius } => {
                let r = radius - room;
                let n = (std::f64::consts::TAU * r / step).ceil().max(8.0) as usize;
                let at = |i| {
                    let (s, c) = (std::f64::consts::TAU * i as f64 / n as f64).sin_cos();
                    Vector2::new(r * c, r * s)
                };
                (0..n).map(at).collect()
            }
        }
    }
}

/// The corners of a rectangle around 0, 0, and points between them.
fn outline([x, y]: [f64; 2], step: f64) -> Vec<Vector2<f64>> {
    let corners = [(x, y), (x, -y), (-x, -y), (-x, y)].map(|(x, y)| Vector2::new(x, y));
    let mut all = Vec::new();
    for (i, a) in corners.iter().enumerate() {
        let b = corners[(i + 1) % 4];
        let n = ((b - a).norm() / step).ceil().max(1.0) as usize;
        all.extend((0..n).map(|k| a + (b - a) * (k as f64 / n as f64)));
    }
    all
}

/// Where no camera may go, such as an intake. In m from the frame's front left corner, like a
/// camera's mount. It can stick out of the frame.
#[derive(Clone, Debug, Deserialize)]
pub struct Area {
    pub from_front: f64,
    pub from_left: f64,
    pub length: f64,
    pub width: f64,
    /// Where it starts and ends, from the floor. Without a top, it goes as high as the robot.
    pub bottom: f64,
    pub top: Option<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Lens {
    /// Degrees that the whole picture covers.
    pub horizontal: f64,
    pub vertical: f64,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Start {
    pub x: f64,
    pub y: f64,
    pub theta: f64,
}

/// How far off things may be while a start still has to be good.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Margin {
    /// Of the robot, in m and degrees.
    pub position: f64,
    pub heading: f64,
    /// Of how far up a camera points, in degrees.
    pub pitch: f64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Request {
    pub chassis: Chassis,
    pub areas: Vec<Area>,
    pub starts: Vec<Start>,
    pub margin: Margin,
    pub lens: Lens,
    pub cameras: usize,
    /// Those of the cameras that stay where they are.
    #[serde(default)]
    pub fixed: Vec<Mount>,
    /// Of all of the robot when it drives, in m from the floor.
    pub height: f64,
    /// How high the lenses can go, in m from the floor.
    pub lowest: f64,
    pub highest: f64,
    /// How far a lens stays from the frame's edge and from every area, in m.
    pub room: f64,
}

impl Request {
    fn top(&self, a: &Area) -> f64 {
        a.top.unwrap_or(self.height)
    }
}

/// A camera's place, as in Lodestone's settings: meters and degrees.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mount {
    pub from_front: f64,
    pub from_left: f64,
    pub up: f64,
    pub roll: f64,
    pub pitch: f64,
    pub yaw: f64,
}

#[derive(Debug, Serialize)]
pub struct StartResult {
    /// In nearly every case within the margin, some camera sees two tags in one strip. That leaves
    /// no doubt about which way the robot faces.
    pub dependable: bool,
    /// The share of those cases where one does.
    pub share: f64,
    /// The tags that each camera sees.
    pub tags: Vec<Vec<i32>>,
    /// Two standard deviations in all but the worst 5% of those cases, in m and degrees: if the
    /// field's tags are where they should be, and if they aren't. None if no camera ever sees two.
    pub position: Option<[f64; 2]>,
    pub heading: Option<[f64; 2]>,
}

/// Over places all over the field where the robot fits, all headings, and with the cameras tilted
/// by the margin.
#[derive(Debug, Serialize)]
pub struct Coverage {
    /// The share of them with at least one tag in view, and at least two.
    pub one: f64,
    pub two: f64,
    /// Different tags in view, on average.
    pub mean: f64,
    /// Places, each with the share of its headings that have a tag in view.
    pub map: Vec<[f64; 3]>,
}

/// What a set of mounts does.
#[derive(Debug, Serialize)]
pub struct Plan {
    pub mounts: Vec<Mount>,
    pub starts: Vec<StartResult>,
    pub coverage: Coverage,
}

/// What matters more to an option.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Favors {
    Starts,
    Both,
    Field,
}

#[derive(Debug, Serialize)]
pub struct Found {
    pub favors: Favors,
    #[serde(flatten)]
    pub plan: Plan,
    /// How much better the score of another set of the rough mounts that were tried could be, at
    /// most: 0.01 is 1%. 0 if this is the best one.
    pub gap: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Camera {
    /// From the robot's center: forward, left, up.
    at: Vector3<f64>,
    /// Degrees.
    roll: f64,
    pitch: f64,
    yaw: f64,
}

/// A tag as the robot at some place sees it, from its center.
struct Seen {
    index: usize,
    middle: Vector3<f64>,
    normal: Vector3<f64>,
    corners: [Vector3<f64>; 4],
}

/// A pose that a camera gets from one picture.
#[derive(Clone, Copy, Debug, Default)]
struct Pose {
    /// From two tags or more.
    sure: bool,
    /// Standard deviations of the position and heading, in m and degrees, for each of
    /// `TAG_PLACEMENT_M`.
    spread: [(f64, f64); 3],
    /// From 0 to 1. Without steps, so that a small change of what's assumed can't change much.
    worth: f64,
}

impl Pose {
    fn new(sure: bool, information: &[Matrix3<f64>; 3]) -> Option<Self> {
        let mut spread = [(0.0, 0.0); 3];
        let mut worth = 0.0;
        for (spread, information) in spread.iter_mut().zip(information) {
            let c = information.try_inverse()?;
            let position = c[(0, 0)].max(c[(1, 1)]).sqrt();
            let heading = c[(2, 2)].sqrt().to_degrees();
            *spread = (position, heading);
            let (p, h) = (position / HALF_POSITION_M, heading / HALF_HEADING_DEG);
            worth += 1.0 / (1.0 + p * p + h * h) / 3.0;
        }
        let worth = if sure { worth } else { worth * ONE_TAG };
        worth.is_finite().then_some(Self {
            sure,
            spread,
            worth,
        })
    }
}

/// The robot somewhere, and the tags near it.
struct Place {
    robot: Pose2d,
    tags: Vec<Seen>,
    /// How far the cameras are tilted up from where they should be, in degrees.
    tilt: f64,
}

/// How finely the search looks at the field.
#[derive(Clone, Copy)]
struct Grid {
    step: f64,
    headings: usize,
    /// Where the first one is, in steps.
    from: f64,
}

struct Solver<'a> {
    grid: Grid,
    request: &'a Request,
    field: &'a Field,
    sight: Arc<Sight>,
    /// Each exactly there, and then off by the margin in every direction.
    starts: Vec<Vec<Place>>,
    /// Of half the picture, at 1 m.
    reach: [f64; 2],
    focal: [f64; 2],
}

/// The best cameras for one request: one set each for what can matter more. Searches for up to `time`
/// for each, and then takes the best so far.
pub fn solve(field: &Field, request: &Request, time: Duration) -> Result<Vec<Found>> {
    check(&field.layout, request)?;
    let solver = Solver::new(field, request);
    let tried = solver.look_around()?;
    let options = if request.starts.is_empty() {
        &[(Favors::Field, 0.0)][..]
    } else {
        &[
            (Favors::Starts, 10.0),
            (Favors::Both, 1.0),
            (Favors::Field, 0.1),
        ]
    };
    let mut all: Vec<Found> = Vec::new();
    for &(favors, starts) in options {
        let (cameras, gap) = solver.choose(&tried, starts, time)?;
        let plan = solver.plan(&solver.refine(cameras, starts));
        if all.iter().all(|a| a.plan.mounts != plan.mounts) {
            all.push(Found { favors, plan, gap });
        }
    }
    Ok(all)
}

/// What these mounts do, wherever they came from.
pub fn score(field: &Field, request: &Request) -> Result<Plan> {
    check(&field.layout, request)?;
    let solver = Solver::new(field, request);
    let cameras: Vec<_> = request.fixed.iter().map(|m| solver.camera(m)).collect();
    Ok(solver.plan(&cameras))
}

fn check(layout: &Layout, r: &Request) -> Result<()> {
    let ok = |v: f64, low: f64, high: f64| v.is_finite() && (low..=high).contains(&v);
    let size = r.chassis.size();
    if layout.is_empty() {
        return Err("This field layout has no tags.".into());
    }
    if layout.len() > Tags::BITS as usize {
        return Err(format!("A field can have up to {} tags.", Tags::BITS));
    }
    if !size.iter().all(|&s| ok(s, 0.2, 2.0)) {
        return Err("The chassis has to be between 20 cm and 2 m across.".into());
    }
    if !ok(r.room, 0.0, size[0].min(size[1]) / 2.0 - 0.02) {
        return Err("There's no space left on the robot with that much room around a lens.".into());
    }
    if !(ok(r.lowest, 0.0, 2.0) && ok(r.highest, 0.0, 2.0) && r.lowest <= r.highest) {
        return Err(
            "The lenses' heights have to be between 0 and 2 m, with the lowest first.".into(),
        );
    }
    if !ok(r.height, r.highest, 2.0) {
        return Err(
            "The robot has to be at least as tall as its highest lens, and up to 2 m.".into(),
        );
    }
    if !(ok(r.lens.horizontal, 20.0, 150.0) && ok(r.lens.vertical, 15.0, 150.0)) {
        return Err(
            "The field of view has to be 20° to 150° across, and 15° to 150° up and down.".into(),
        );
    }
    if layout.tags().iter().any(|t| t.position().z > 5.0) {
        return Err("A tag of this field is too high.".into());
    }
    let m = &r.margin;
    if !(ok(m.position, 0.0, 0.5) && ok(m.heading, 0.0, 30.0) && ok(m.pitch, 0.0, 15.0)) {
        return Err("The margin can be up to 50 cm, 30° of heading and 15° of pitch.".into());
    }
    if !(1..=MAX_CAMERAS).contains(&r.cameras) {
        return Err(format!("Choose 1 to {MAX_CAMERAS} cameras."));
    }
    if r.fixed.len() > r.cameras {
        return Err("More cameras are in place than there are.".into());
    }
    let near = |m: &Mount| {
        ok(m.from_front, -1.0, 3.0)
            && ok(m.from_left, -1.0, 3.0)
            && ok(m.up, 0.0, 2.0)
            && ok(m.pitch, -90.0, 90.0)
            && [m.roll, m.yaw].iter().all(|&a| ok(a, -360.0, 360.0))
    };
    if !r.fixed.iter().all(near) {
        return Err("A camera isn't on the robot, or its angles can't be right.".into());
    }
    let numbers = |a: &Area| {
        let all = [a.from_front, a.from_left, a.length, a.width];
        all.iter().all(|&v| ok(v, -5.0, 5.0)) && a.length > 0.0 && a.width > 0.0
    };
    if !r.areas.iter().all(numbers) {
        return Err("Every area needs a length and a width.".into());
    }
    if !(r.areas.iter()).all(|a| ok(a.bottom, 0.0, 2.0) && ok(r.top(a), a.bottom + 0.001, 2.0)) {
        return Err("The top of every area has to be above its bottom.".into());
    }
    if !r
        .starts
        .iter()
        .all(|s| [s.x, s.y, s.theta].iter().all(|&v| ok(v, -100.0, 100.0)))
    {
        return Err("A starting place isn't on the field.".into());
    }
    Ok(())
}

fn degrees_apart(a: f64, b: f64) -> f64 {
    (a - b + 180.0).rem_euclid(360.0) - 180.0
}

impl<'a> Solver<'a> {
    fn new(field: &'a Field, request: &'a Request) -> Self {
        let half = [request.lens.horizontal, request.lens.vertical]
            .map(|degrees| (degrees.to_radians() / 2.0).tan());
        let [length, width] = request.chassis.size();
        // Also where cameras are already
        let ups = request.fixed.iter().map(|m| m.up);
        let heights = [
            ups.clone().fold(request.lowest, f64::min),
            ups.fold(request.highest, f64::max),
        ];
        let sight = field.sight(
            heights,
            request.height,
            MAX_DISTANCE_M,
            DEFAULT_MAX_VIEW_ANGLE_DEG.to_radians().cos(),
            TAG_SIZE_M,
            length.min(width) / 2.0,
        );
        let mut solver = Self {
            grid: Grid {
                step: 0.6,
                headings: 16,
                from: 0.5,
            },
            request,
            field,
            sight,
            starts: vec![],
            reach: half,
            focal: [PICTURE[0] / 2.0 / half[0], PICTURE[1] / 2.0 / half[1]],
        };
        solver.starts = request.starts.iter().map(|s| solver.around(s)).collect();
        solver
    }

    fn camera(&self, m: &Mount) -> Camera {
        let [length, width] = self.request.chassis.size();
        Camera {
            at: Vector3::new(length / 2.0 - m.from_front, width / 2.0 - m.from_left, m.up),
            roll: m.roll,
            pitch: m.pitch,
            yaw: m.yaw,
        }
    }

    fn mount(&self, c: &Camera) -> Mount {
        let [length, width] = self.request.chassis.size();
        Mount {
            from_front: length / 2.0 - c.at.x,
            from_left: width / 2.0 - c.at.y,
            up: c.at.z,
            roll: c.roll,
            pitch: c.pitch,
            yaw: degrees_apart(c.yaw, 0.0),
        }
    }

    /// Every case of a start: exactly like that, and with the robot and the cameras off.
    fn around(&self, s: &Start) -> Vec<Place> {
        let Margin {
            position,
            heading,
            pitch,
        } = self.request.margin;
        let mut all = Vec::with_capacity(CASES);
        for tilt in [0.0, -pitch, pitch] {
            for turn in [0.0, -heading, heading] {
                let theta = s.theta + turn.to_radians();
                all.push(self.place(Pose2d::new(s.x, s.y, theta), tilt));
                for way in 0..8 {
                    let (y, x) = (f64::from(way) * std::f64::consts::FRAC_PI_4).sin_cos();
                    let at = Pose2d::new(s.x + position * x, s.y + position * y, theta);
                    all.push(self.place(at, tilt));
                }
            }
        }
        all
    }

    /// How a start turns out in many other cases within the margin.
    fn try_start(&self, cameras: &[Camera], s: &Start) -> StartResult {
        const MANY: u32 = 4000;
        let m = self.request.margin;
        let cases: Vec<u32> = (0..MANY).collect();
        let poses = parallel(&cases, |&i| {
            // Evenly spread in every direction at once
            let part = |k: f64| (f64::from(i) * k + 0.5).fract();
            let (y, x) = (part(0.856_674_883_854_502_9) * std::f64::consts::TAU).sin_cos();
            let off = m.position * part(0.733_891_856_627_126).sqrt();
            let both = |k: f64| 2.0 * part(k) - 1.0;
            let turn = m.heading * both(0.628_706_721_037_808_9);
            let tilt = m.pitch * both(0.538_597_253_572_227_9);
            let at = Pose2d::new(s.x + off * x, s.y + off * y, s.theta + turn.to_radians());
            let place = self.place(at, tilt);
            let all = cameras.iter().filter_map(|c| self.pose(c, &place));
            let sure = all.filter(|p| p.sure);
            sure.max_by(|a, b| a.worth.total_cmp(&b.worth))
        });
        let sure: Vec<Pose> = poses.into_iter().flatten().collect();
        let most = |of: fn(&(f64, f64)) -> f64, error: usize| {
            let mut all: Vec<f64> = sure.iter().map(|p| 2.0 * of(&p.spread[error])).collect();
            all.sort_by(f64::total_cmp);
            all[(all.len() * 95 / 100).min(all.len() - 1)]
        };
        let both = |of| (!sure.is_empty()).then(|| [most(of, 0), most(of, 2)]);
        let share = sure.len() as f64 / f64::from(MANY);
        let exactly = self.place(Pose2d::new(s.x, s.y, s.theta), 0.0);
        let tags = cameras.iter().map(|c| self.tags_seen(c, &exactly));
        StartResult {
            dependable: share >= DEPENDABLE,
            share,
            tags: tags.map(|t| self.ids(t)).collect(),
            position: both(|s| s.0),
            heading: both(|s| s.1),
        }
    }

    fn ids(&self, tags: Tags) -> Vec<i32> {
        let all = self.field.layout.tags().iter().enumerate();
        let seen = all.filter(|(i, _)| tags >> i & 1 == 1);
        seen.map(|(_, t)| t.id).collect()
    }

    fn worth(&self, camera: &Camera, place: &Place) -> f64 {
        self.pose(camera, place).map_or(0.0, |p| p.worth)
    }

    /// The tags that a robot could see from there, if it had eyes everywhere.
    fn place(&self, robot: Pose2d, tilt: f64) -> Place {
        let to_field = robot.to_matrix();
        let (turn, at) = (rotation(&to_field).transpose(), translation(&to_field));
        let near = MAX_DISTANCE_M + 1.5; // a camera can be ahead of the robot's center
        let tags = self.field.layout.tags().iter().enumerate();
        let tags = tags.filter_map(|(index, tag)| {
            let middle = turn * (tag.position() - at);
            let normal = turn * tag.normal();
            // From behind, not even a lens at the robot's edge sees it
            if middle.norm() > near || normal.dot(&middle) > 1.5 {
                return None;
            }
            Some(Seen {
                index,
                middle,
                normal,
                corners: tag.corners_field(TAG_SIZE_M).map(|c| turn * (c - at)),
            })
        });
        Place {
            robot,
            tags: tags.collect(),
            tilt,
        }
    }

    /// An area's two opposite corners from the robot's center, with some more around it.
    fn bounds(&self, a: &Area, more: f64) -> [Vector2<f64>; 2] {
        let [length, width] = self.request.chassis.size();
        let front = length / 2.0 - a.from_front;
        let left = width / 2.0 - a.from_left;
        [
            Vector2::new(front - a.length - more, left - a.width - more),
            Vector2::new(front + more, left + more),
        ]
    }

    fn in_area(&self, a: &Area, p: Vector2<f64>, more: f64) -> bool {
        let [low, high] = self.bounds(a, more);
        p.x > low.x && p.x < high.x && p.y > low.y && p.y < high.y
    }

    /// Whether a lens fits there.
    fn fits(&self, at: Vector3<f64>) -> bool {
        const ROUNDING: f64 = 1e-9;
        let r = self.request;
        let room = r.room - ROUNDING;
        let hits = |a: &Area| {
            let beside = at.z <= a.bottom - room || at.z >= r.top(a) + room;
            !beside && self.in_area(a, at.xy(), room)
        };
        r.chassis.contains(at.xy(), room) && !r.areas.iter().any(hits)
    }

    /// Whether nothing of the robot can be in the picture, except the areas, whose heights say
    /// what they hide.
    fn looks_out(&self, p: Vector2<f64>, yaw: f64) -> bool {
        const STEP: f64 = 0.02;
        let r = self.request;
        let half = r.lens.horizontal / 2.0;
        // At the very edge of what's allowed, looking along it is fine
        let inside = |q| r.chassis.contains(q, r.room + 0.002);
        [-1.0, -0.5, 0.0, 0.5, 1.0].iter().all(|side| {
            let (s, c) = (yaw + side * half).to_radians().sin_cos();
            let ray = Vector2::new(c, s);
            (1..)
                .map(|i| p + ray * (f64::from(i) * STEP))
                .take_while(|q| r.chassis.contains(*q, 0.0))
                .all(|q| !inside(q) || r.areas.iter().any(|a| self.in_area(a, q, r.room + 0.002)))
        })
    }

    /// Whether an area is between them.
    fn is_hidden(&self, from: Vector3<f64>, to: Vector3<f64>) -> bool {
        let way = to - from;
        self.request.areas.iter().any(|a| {
            let [low, high] = self.bounds(a, 0.0);
            let low = low.push(a.bottom);
            let high = high.push(self.request.top(a));
            let (mut enter, mut leave) = (0.0f64, 1.0f64);
            for i in 0..3 {
                if way[i].abs() < 1e-12 {
                    if from[i] < low[i] || from[i] > high[i] {
                        return false;
                    }
                    continue;
                }
                let (a, b) = ((low[i] - from[i]) / way[i], (high[i] - from[i]) / way[i]);
                enter = enter.max(a.min(b));
                leave = leave.min(a.max(b));
            }
            enter < leave
        })
    }

    /// Calls `found` with each tag that the camera sees, and its corners from the camera.
    fn look(
        &self,
        camera: &Camera,
        place: &Place,
        mut found: impl FnMut(&Seen, &[Vector3<f64>; 4], &Matrix3<f64>),
    ) {
        let (s, c) = place.robot.theta.sin_cos();
        let lens = Vector3::new(
            place.robot.x + c * camera.at.x - s * camera.at.y,
            place.robot.y + s * camera.at.x + c * camera.at.y,
            camera.at.z,
        );
        let in_sight = self.sight.from(lens);
        if in_sight == 0 {
            return;
        }
        let slant = DEFAULT_MAX_VIEW_ANGLE_DEG.to_radians().cos();
        let mount = limelight_mount_to_robot_to_camera(
            camera.at.x,
            -camera.at.y,
            camera.at.z,
            camera.roll,
            camera.pitch + place.tilt,
            camera.yaw,
        );
        let back = rotation(&mount).transpose();
        for tag in &place.tags {
            if in_sight >> tag.index & 1 == 0 {
                continue;
            }
            let to_camera = camera.at - tag.middle;
            let distance = to_camera.norm();
            if !(0.15..=MAX_DISTANCE_M).contains(&distance)
                || tag.normal.dot(&to_camera) < slant * distance
            {
                continue;
            }
            // The white border has to be in the picture too
            let middle = back * (tag.middle - camera.at);
            let corners = tag.corners.map(|c| back * (c - camera.at));
            let in_picture = corners.iter().all(|c| {
                let c = middle + (c - middle) * 1.25;
                c.x > 0.1 && c.y.abs() <= self.reach[0] * c.x && c.z.abs() <= self.reach[1] * c.x
            });
            if !in_picture {
                continue;
            }
            let pixel = |c: &Vector3<f64>| {
                Vector2::new(self.focal[0] * c.y / c.x, self.focal[1] * c.z / c.x)
            };
            let sides = (0..4).map(|i| (pixel(&corners[i]) - pixel(&corners[(i + 1) % 4])).norm());
            if sides.sum::<f64>() / 4.0 >= MIN_TAG_PX
                && !tag.corners.iter().any(|c| self.is_hidden(camera.at, *c))
            {
                found(tag, &corners, &back);
            }
        }
    }

    fn tags_seen(&self, camera: &Camera, place: &Place) -> Tags {
        let mut all = 0;
        self.look(camera, place, |tag, _, _| all |= 1 << tag.index);
        all
    }

    /// What a tag says about the robot's x, y and heading, as Fisher information, if it's `off`.
    fn learn(
        &self,
        tag: &Seen,
        corners: &[Vector3<f64>; 4],
        back: &Matrix3<f64>,
        off: f64,
    ) -> Matrix3<f64> {
        let mut information = Matrix3::zeros();
        for (c, from_robot) in corners.iter().zip(&tag.corners) {
            let shift = self.focal[0] * off / c.x;
            // A tag that's off moves all 4 of its corners the same way
            let noise = CORNER_NOISE_PX.powi(2) + 4.0 * shift * shift;
            // How the corner moves, seen from the robot, when the robot does
            let along = Vector3::new(-1.0, 0.0, 0.0);
            let across = Vector3::new(0.0, -1.0, 0.0);
            let turning = Vector3::new(from_robot.y, -from_robot.x, 0.0);
            let moves = back * Matrix3::from_columns(&[along, across, turning]);
            for (f, across, axis) in [(self.focal[0], c.y, 1), (self.focal[1], c.z, 2)] {
                let mut pixel = RowVector3::new(-across / (c.x * c.x), 0.0, 0.0);
                pixel[axis] = 1.0 / c.x;
                let j = pixel * moves * f;
                information += j.transpose() * j / noise;
            }
        }
        information
    }

    /// The best pose that a camera gets there from one picture. Lodestone only reads a strip of it,
    /// so that has to have all of the tags that a pose is from.
    fn pose(&self, camera: &Camera, place: &Place) -> Option<Pose> {
        let mut tags = Vec::new();
        self.look(camera, place, |tag, corners, back| {
            let rows = corners.map(|c| self.focal[1] * c.z / c.x);
            let low = rows.iter().copied().fold(f64::INFINITY, f64::min);
            let high = rows.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let says = TAG_PLACEMENT_M.map(|off| self.learn(tag, corners, back, off));
            tags.push((low, high, says));
        });
        let from = |&(start, _, _): &(f64, f64, _)| {
            let mut n = 0;
            let mut all = [Matrix3::zeros(); 3];
            for (low, high, says) in &tags {
                if *low >= start && *high <= start + STRIP_ROWS {
                    n += 1;
                    all.iter_mut().zip(says).for_each(|(a, s)| *a += s);
                }
            }
            (n > 0).then(|| Pose::new(n > 1, &all)).flatten()
        };
        let all = tags.iter().filter_map(from);
        all.max_by(|a, b| a.worth.total_cmp(&b.worth))
    }

    /// Places all over the field where the robot fits, and headings all around.
    fn places(&self, grid: Grid) -> Vec<Place> {
        let Grid {
            step,
            headings,
            from,
        } = grid;
        let along = |size: f64| {
            let n = (size / step).round().max(1.0) as usize;
            (0..n).map(move |i| (i as f64 + from) * size / n as f64 - size / 2.0)
        };
        let [length, width] = self.field.size;
        let spots = along(length).flat_map(|x| along(width).map(move |y| Vector2::new(x, y)));
        let spots: Vec<_> = spots.filter(|p| self.sight.fits(*p)).collect();
        let spots: Vec<_> = spots.into_iter().enumerate().collect();
        let turns = |(i, p): &(usize, Vector2<f64>)| -> Vec<Place> {
            let angle = |h| std::f64::consts::TAU * (h as f64 + from - 0.5) / headings as f64;
            // Every third with the cameras too low, and too high
            let tilt = |h: usize| ((i + h) % 3) as f64 - 1.0;
            let at = |h| {
                let robot = Pose2d::new(p.x, p.y, angle(h));
                self.place(robot, tilt(h) * self.request.margin.pitch)
            };
            (0..headings).map(at).collect()
        };
        parallel(&spots, turns).into_iter().flatten().collect()
    }

    /// Every camera worth a try, roughly.
    fn candidates(&self) -> Vec<Camera> {
        let r = self.request;
        let mut spots = r.chassis.ring(r.room, 0.15);
        // Next to an area is a place to look past it from
        for a in &r.areas {
            let [low, high] = self.bounds(a, r.room);
            let middle = (low + high) / 2.0;
            let half = (high - low) / 2.0;
            spots.extend(outline([half.x, half.y], 0.15).iter().map(|p| p + middle));
        }
        let heights = ((r.highest - r.lowest) / 0.2).ceil().min(4.0) as usize;
        let even = (0..=heights)
            .map(|h| r.lowest + (r.highest - r.lowest) * h as f64 / heights.max(1) as f64);
        // Just above and below each area too
        let near = (r.areas.iter()).flat_map(|a| [r.top(a) + r.room, a.bottom - r.room]);
        let near = near.filter(|h| (r.lowest..=r.highest).contains(h));
        let mut heights: Vec<f64> = even.chain(near).collect();
        heights.sort_by(f64::total_cmp);
        heights.dedup_by(|a, b| (*a - *b).abs() < 0.01);
        let mut all = Vec::new();
        for spot in spots {
            for yaw in (0..36).map(|i| f64::from(i) * 10.0) {
                if !self.looks_out(spot, yaw) {
                    continue;
                }
                for up in &heights {
                    let at = Vector3::new(spot.x, spot.y, *up);
                    if !self.fits(at) {
                        continue;
                    }
                    for pitch in [-10.0, 0.0, 10.0, 20.0, 30.0, 40.0, 50.0] {
                        all.push(Camera {
                            at,
                            roll: 0.0,
                            pitch,
                            yaw,
                        });
                    }
                }
            }
        }
        all
    }

    /// Two cameras can't be in the same spot.
    fn collide(&self, a: &Camera, b: &Camera) -> bool {
        (a.at - b.at).norm() < 2.0 * self.request.room.max(0.02) - 1e-9
    }

    /// What the rough candidates see. The first ones are those that are already in place.
    fn look_around(&self) -> Result<Tried> {
        let places = self.places(self.grid);
        if places.is_empty() {
            return Err("This robot doesn't fit anywhere on the field.".into());
        }
        let fixed = self.request.fixed.iter().map(|m| self.camera(m));
        let mut cameras: Vec<Camera> = fixed.collect();
        if cameras.len() < self.request.cameras {
            let rough = self.candidates();
            if rough.is_empty() {
                return Err("There's no spot for a camera. The areas and the room around the lens leave none on this robot that doesn't look across it.".into());
            }
            cameras.extend(rough);
        }
        let views = parallel(&cameras, |c| View {
            tags: places.iter().map(|p| self.tags_seen(c, p)).collect(),
            starts: (self.starts.iter().flatten())
                .map(|p| self.worth(c, p))
                .collect(),
        });
        Ok(Tried { cameras, views })
    }

    /// The best set out of the rough candidates, and how much better one could be at most. Each
    /// start counts `starts` times as much as the rest of the field.
    fn choose(&self, tried: &Tried, starts: f64, time: Duration) -> Result<(Vec<Camera>, f64)> {
        let Tried { cameras, views } = tried;
        let collide = |a: usize, b: usize| self.collide(&cameras[a], &cameras[b]);
        let search = Search::new(views, &collide, starts / CASES as f64, time);
        let (set, score, gap) = search.run(self.request.fixed.len(), self.request.cameras);
        if set.len() < self.request.cameras {
            return Err("That many cameras don't fit on this robot.".into());
        }
        let set = set.into_iter().map(|i| cameras[i]).collect();
        Ok((set, gap / score.max(1e-9)))
    }

    fn score(&self, cameras: &[Camera], places: &[Place], starts: f64) -> f64 {
        let each = places.iter();
        let seen = each.map(|p| cameras.iter().fold(0, |t, c| t | self.tags_seen(c, p)));
        let sum: f64 = seen.map(value).sum();
        let best = |p: &Place| {
            let worth = cameras.iter().map(|c| self.worth(c, p));
            worth.fold(0.0, f64::max)
        };
        let good: f64 = self.starts.iter().flatten().map(best).sum();
        starts / CASES as f64 * good + sum / places.len() as f64
    }

    /// Smaller and smaller changes to each camera that isn't in place yet, while they help.
    fn refine(&self, mut cameras: Vec<Camera>, starts: f64) -> Vec<Camera> {
        let places = self.places(Grid {
            step: 0.45,
            headings: 20,
            from: 0.5,
        });
        let mut best = self.score(&cameras, &places, starts);
        for (distance, angle) in [(0.08, 5.0), (0.04, 2.0), (0.02, 1.0)] {
            for _ in 0..6 {
                let before = best;
                for i in self.request.fixed.len()..cameras.len() {
                    let old = cameras[i];
                    let change = |x: f64, y: f64, z: f64, pitch: f64, yaw: f64| {
                        let mut c = old;
                        c.at += Vector3::new(x, y, z) * distance;
                        c.at.z = c.at.z.clamp(self.request.lowest, self.request.highest);
                        c.pitch = (c.pitch + pitch * angle).clamp(-45.0, 75.0);
                        c.yaw = degrees_apart(c.yaw + yaw * angle, 0.0);
                        c
                    };
                    let mut tries = Vec::new();
                    for side in [-1.0, 1.0] {
                        tries.extend([
                            change(side, 0.0, 0.0, 0.0, 0.0),
                            change(0.0, side, 0.0, 0.0, 0.0),
                            change(0.0, 0.0, side, 0.0, 0.0),
                            change(0.0, 0.0, 0.0, side, 0.0),
                            change(0.0, 0.0, 0.0, 0.0, side),
                            change(0.0, 0.0, 0.0, side, 1.0),
                            change(0.0, 0.0, 0.0, side, -1.0),
                        ]);
                    }
                    tries.retain(|c| {
                        let others = cameras.iter().enumerate().filter(|(j, _)| *j != i);
                        self.fits(c.at)
                            && self.looks_out(c.at.xy(), c.yaw)
                            && !others.into_iter().any(|(_, o)| self.collide(c, o))
                    });
                    let scores = parallel(&tries, |c| {
                        let mut set = cameras.clone();
                        set[i] = *c;
                        self.score(&set, &places, starts)
                    });
                    for (c, s) in tries.iter().zip(scores) {
                        if s > best + 1e-9 {
                            best = s;
                            cameras[i] = *c;
                        }
                    }
                }
                if best <= before {
                    break;
                }
            }
        }
        cameras
    }

    fn plan(&self, cameras: &[Camera]) -> Plan {
        const HEADINGS: usize = 36;
        let places = self.places(Grid {
            step: 0.25,
            headings: HEADINGS,
            from: 0.5,
        });
        let counts = parallel(&places, |p| {
            let all = cameras.iter().fold(0, |t, c| t | self.tags_seen(c, p));
            all.count_ones()
        });
        let spots = places.chunks(HEADINGS).zip(counts.chunks(HEADINGS));
        let map = spots.map(|(p, n)| {
            let some = n.iter().filter(|&&n| n > 0).count();
            [p[0].robot.x, p[0].robot.y, some as f64 / HEADINGS as f64]
        });
        let share = |least: u32| {
            counts.iter().filter(|&&n| n >= least).count() as f64 / counts.len() as f64
        };
        let starts = self.request.starts.iter();
        Plan {
            mounts: cameras.iter().map(|c| self.mount(c)).collect(),
            starts: starts.map(|s| self.try_start(cameras, s)).collect(),
            coverage: Coverage {
                one: share(1),
                two: share(2),
                mean: counts.iter().sum::<u32>() as f64 / counts.len() as f64,
                map: map.collect(),
            },
        }
    }
}

/// Each start as it's drawn, and then with the robot and the cameras off.
const CASES: usize = 9 * 3 * 3;

/// Each further tag in view counts for less, so that it's better to see some everywhere than many
/// in one place.
fn value(tags: Tags) -> f64 {
    const VALUES: [f64; 9] = [
        0.0, 0.6, 0.84, 0.936, 0.9744, 0.98976, 0.995904, 0.9983616, 0.99934464,
    ];
    VALUES[(tags.count_ones() as usize).min(8)]
}

struct Tried {
    cameras: Vec<Camera>,
    views: Vec<View>,
}

/// What a camera sees everywhere, and how much it's worth in each case of each start.
struct View {
    tags: Vec<Tags>,
    starts: Vec<f64>,
}

/// What some cameras see together.
#[derive(Clone)]
struct Together {
    set: Vec<usize>,
    score: f64,
    tags: Vec<Tags>,
    starts: Vec<f64>,
    /// What each case of a start counts, next to the whole field.
    start: f64,
}

impl Together {
    fn nothing(like: &View, start: f64) -> Self {
        Self {
            set: vec![],
            score: 0.0,
            tags: vec![0; like.tags.len()],
            starts: vec![0.0; like.starts.len()],
            start,
        }
    }

    /// How much another camera adds. It's never more after others joined, because it can only
    /// see what they don't.
    fn gain(&self, v: &View) -> f64 {
        let places = self.tags.iter().zip(&v.tags);
        let more: f64 = places.map(|(t, v)| value(t | v) - value(*t)).sum();
        let starts = self.starts.iter().zip(&v.starts);
        let better: f64 = starts.map(|(s, v)| (v - s).max(0.0)).sum();
        self.start * better + more / self.tags.len() as f64
    }

    fn with(&self, i: usize, gain: f64, v: &View) -> Self {
        let mut set = self.set.clone();
        set.push(i);
        let starts = self.starts.iter().zip(&v.starts);
        Self {
            set,
            score: self.score + gain,
            tags: self.tags.iter().zip(&v.tags).map(|(t, v)| t | v).collect(),
            starts: starts.map(|(s, v)| s.max(*v)).collect(),
            start: self.start,
        }
    }

    fn plus(&self, i: usize, v: &View) -> Self {
        self.with(i, self.gain(v), v)
    }
}

/// Finds the best set of a few views, and skips the sets that can't be it: the best that a set can
/// get to is what it has, and what the best of the rest would add to it by themselves.
struct Search<'a, C> {
    views: &'a [View],
    collide: &'a C,
    start: f64,
    /// The views that can join those that are in every set.
    free: Vec<usize>,
    until: Instant,
    best: Mutex<(f64, Vec<usize>)>,
    /// The score in `best`, to look at without waiting.
    best_bits: AtomicU64,
    late: AtomicBool,
    /// What each view costs, the highest of these, and what's worth something at no price.
    prices: Vec<f64>,
    dearest: f64,
    rest: f64,
}

impl<'a, C: Fn(usize, usize) -> bool + Sync> Search<'a, C> {
    fn new(views: &'a [View], collide: &'a C, start: f64, time: Duration) -> Self {
        Self {
            views,
            collide,
            start,
            free: vec![],
            until: Instant::now() + time,
            best: Mutex::new((0.0, vec![])),
            best_bits: AtomicU64::new(0),
            late: AtomicBool::new(false),
            prices: vec![],
            dearest: 0.0,
            rest: 0.0,
        }
    }

    /// The best set of `cameras` views with the first `fixed` in it, its score, and how much higher
    /// one could be at most.
    fn run(mut self, fixed: usize, cameras: usize) -> (Vec<usize>, f64, f64) {
        let nothing = Together::nothing(&self.views[0], self.start);
        let base = (0..fixed).fold(nothing, |t, i| t.plus(i, &self.views[i]));
        let more = cameras - fixed;
        if more == 0 {
            return (base.set, base.score, 0.0);
        }
        let apart = |i: &usize| !(0..fixed).any(|f| (self.collide)(f, *i));
        self.free = (fixed..self.views.len()).filter(apart).collect();
        let gains = parallel(&self.free, |&i| base.gain(&self.views[i]));
        let mut first: Vec<_> = gains.into_iter().zip(self.free.iter().copied()).collect();
        first.sort_by(|a, b| b.0.total_cmp(&a.0));
        self.quickly(&base, more, &first);
        self.price(&base.set, more);
        let limit = self.priced(&base.set, more, self.dearest);
        let priced = |i: usize| {
            self.priced(&base.set, more - 1, self.dearest) + self.prices.get(i).unwrap_or(&0.0)
        };
        first.retain(|&(_, i)| !self.hopeless(priced(i)));
        let numbers: Vec<usize> = (0..first.len()).collect();
        // What's left when time runs out
        let most = parallel(&numbers, |&n| {
            let (gain, i) = first[n];
            let bound = (base.score + bound(&first[n..], more)).min(priced(i));
            if self.hopeless(bound) {
                return 0.0;
            }
            let one = base.with(i, gain, &self.views[i]);
            self.deeper(&one, more - 1, &first[n + 1..], bound)
        });
        let best = self.best.into_inner().expect("no panic");
        let most = most.into_iter().fold(0.0, f64::max).min(limit);
        (best.1, best.0, (most - best.0).max(0.0))
    }

    /// Finds a price for every place and start, so that the prices of what cameras see limit what
    /// a set of them can be worth. At a price from 0 to 1, a place is never worth more than its
    /// price times what each camera gets from it alone, plus the rest of what's possible there.
    fn price(&mut self, fixed: &[usize], more: usize) {
        let (places, starts) = (self.views[0].tags.len(), self.views[0].starts.len());
        let all: Vec<usize> = (0..self.views.len()).collect();
        let share = 1.0 / places as f64;
        let most: Vec<f64> = (0..places + starts)
            .map(|p| match p.checked_sub(places) {
                None => share * value(self.views.iter().fold(0, |t, v| t | v.tags[p])),
                Some(s) => self.start * self.views.iter().map(|v| v.starts[s]).fold(0.0, f64::max),
            })
            .collect();
        let worth = |i: usize, p: usize| match p.checked_sub(places) {
            None => share * value(self.views[i].tags[p]),
            Some(s) => self.start * self.views[i].starts[s],
        };
        let best = f64::from_bits(self.best_bits.load(Ordering::Relaxed));
        let mut price = vec![0.5; places + starts];
        let mut lowest = f64::INFINITY;
        let mut found = (0.0, vec![]);
        let (mut step, mut tries) = (1.0, 0);
        for _ in 0..400 {
            if step < 0.01 || Instant::now() > self.until {
                break;
            }
            let of = parallel(&all, |&i| {
                price
                    .iter()
                    .enumerate()
                    .map(|(p, c)| c * worth(i, p))
                    .sum::<f64>()
            });
            let mut order = self.free.clone();
            let n = more.min(order.len());
            if n < order.len() {
                order.select_nth_unstable_by(n, |&a, &b| of[b].total_cmp(&of[a]));
            }
            let set = [fixed, &order[..n]].concat();
            let rest: f64 = price.iter().zip(&most).map(|(c, m)| (1.0 - c) * m).sum();
            let limit = rest + set.iter().map(|&i| of[i]).sum::<f64>();
            if limit < lowest - 1e-9 {
                lowest = limit;
                found = (rest, of);
                tries = 0;
            } else {
                tries += 1;
                if tries == 8 {
                    (step, tries) = (step / 2.0, 0);
                }
            }
            // Cheaper where they see more than there is, and dearer where they see less
            let over: Vec<f64> = (0..price.len())
                .map(|p| set.iter().map(|&i| worth(i, p)).sum::<f64>() - most[p])
                .collect();
            // A start is worth far more than one place, so each moves by its own measure
            let ease = |p: usize| 1.0 / most[p].max(1e-12);
            let size: f64 = (0..over.len()).map(|p| over[p] * over[p] * ease(p)).sum();
            if size < 1e-18 || limit <= best {
                break;
            }
            let by = step * (limit - best) / size;
            for (p, c) in price.iter_mut().enumerate() {
                *c = (*c - by * over[p] * ease(p)).clamp(0.0, 1.0);
            }
        }
        if lowest.is_finite() {
            self.dearest = self.free.iter().map(|&i| found.1[i]).fold(0.0, f64::max);
            (self.rest, self.prices) = found;
        }
    }

    /// The most that a set can be worth with `more` cameras added, going by the prices.
    fn priced(&self, set: &[usize], more: usize, dearest: f64) -> f64 {
        if self.prices.is_empty() {
            return f64::INFINITY;
        }
        self.rest + set.iter().map(|&i| self.prices[i]).sum::<f64>() + more as f64 * dearest
    }

    fn hopeless(&self, bound: f64) -> bool {
        bound <= f64::from_bits(self.best_bits.load(Ordering::Relaxed)) + CLOSE_ENOUGH
    }

    fn found(&self, score: f64, set: &[usize]) {
        let mut best = self.best.lock().expect("no panic");
        if score > best.0 || best.1.is_empty() {
            *best = (score, set.to_vec());
            self.best_bits.store(score.to_bits(), Ordering::Relaxed);
        }
    }

    /// A good set to compare with: from a few beginnings, each camera in turn gets the best place
    /// next to the others, until none moves.
    fn quickly(&self, base: &Together, cameras: usize, first: &[(f64, usize)]) {
        let step = (first.len() / 40).max(1);
        for (_, begin) in first.iter().step_by(step).take(12) {
            let mut set = vec![*begin];
            let mut before = f64::NEG_INFINITY;
            loop {
                let mut score = 0.0;
                for slot in 0..cameras {
                    if set.len() == cameras {
                        set.remove(0);
                    } else if slot + 1 == cameras {
                        break;
                    }
                    let others = set
                        .iter()
                        .fold(base.clone(), |t, &i| t.plus(i, &self.views[i]));
                    let all: Vec<usize> = (self.free.iter().copied())
                        .filter(|&i| !set.iter().any(|&o| (self.collide)(i, o)))
                        .collect();
                    let gains = parallel(&all, |&i| others.gain(&self.views[i]));
                    let best = gains.iter().zip(all).max_by(|a, b| a.0.total_cmp(b.0));
                    let Some((gain, i)) = best else {
                        return;
                    };
                    set.push(i);
                    score = others.score + gain;
                }
                if set.len() == cameras && score > 0.0 {
                    self.found(score, &[base.set.as_slice(), &set].concat());
                }
                if score <= before + 1e-12 || Instant::now() > self.until {
                    break;
                }
                before = score;
            }
        }
    }

    /// Tries every set with `more` more cameras out of `rest`, which has what each could add at
    /// most, the best first. Returns how good a set that it didn't get to could be.
    fn deeper(&self, now: &Together, more: usize, rest: &[(f64, usize)], bound_here: f64) -> f64 {
        if more == 0 {
            self.found(now.score, &now.set);
            return 0.0;
        }
        if self.late.load(Ordering::Relaxed) || Instant::now() > self.until {
            self.late.store(true, Ordering::Relaxed);
            return bound_here;
        }
        let fits = |i: usize| !now.set.iter().any(|&o| (self.collide)(i, o));
        if more == 1 {
            let mut best = (0.0, None);
            for &(most, i) in rest {
                if most <= best.0 || self.hopeless(now.score + most) {
                    break;
                }
                let priced = self.priced(&now.set, 0, 0.0) + self.prices.get(i).unwrap_or(&0.0);
                if fits(i) && !self.hopeless(priced) {
                    let gain = now.gain(&self.views[i]);
                    if gain > best.0 {
                        best = (gain, Some(i));
                    }
                }
            }
            if let (gain, Some(i)) = best {
                self.found(now.score + gain, &[now.set.as_slice(), &[i]].concat());
            }
            return 0.0;
        }
        let mut next: Vec<(f64, usize)> = (rest.iter())
            .filter(|r| fits(r.1))
            .map(|&(_, i)| (now.gain(&self.views[i]), i))
            .collect();
        next.sort_by(|a, b| b.0.total_cmp(&a.0));
        let dearest = next.iter().filter_map(|n| self.prices.get(n.1));
        let dearest = dearest.copied().fold(0.0, f64::max);
        let here = self.priced(&now.set, more - 1, dearest);
        let mut left: f64 = 0.0;
        for (n, &(gain, i)) in next.iter().enumerate() {
            let bound = now.score + bound(&next[n..], more);
            if self.hopeless(bound) {
                break;
            }
            let bound = bound.min(here + self.prices.get(i).unwrap_or(&0.0));
            if self.hopeless(bound) {
                continue;
            }
            let with = now.with(i, gain, &self.views[i]);
            left = left.max(self.deeper(&with, more - 1, &next[n + 1..], bound));
        }
        left
    }
}

/// The most that the first `n` of them add, which are the best ones.
fn bound(sorted: &[(f64, usize)], n: usize) -> f64 {
    sorted.iter().take(n).map(|g| g.0).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lodestone_common::field::{DEFAULT_LAYOUT, resolve_layout, visible_tags};
    use lodestone_common::{Settings, config::Config};

    const TIME: Duration = Duration::from_secs(2);

    fn field() -> Field {
        let source = resolve_layout(DEFAULT_LAYOUT, &[]).unwrap();
        Field::empty(source.load().unwrap().0)
    }

    fn request(cameras: usize) -> Request {
        Request {
            chassis: Chassis::Rectangle {
                length: 0.7,
                width: 0.6,
            },
            areas: vec![],
            starts: vec![
                Start {
                    x: 4.5,
                    y: 2.0,
                    theta: 0.0,
                },
                Start {
                    x: 4.7,
                    y: -1.5,
                    theta: 3.0,
                },
            ],
            margin: Margin {
                position: 0.05,
                heading: 3.0,
                pitch: 2.0,
            },
            lens: Lens {
                horizontal: 80.0,
                vertical: 56.0,
            },
            cameras,
            fixed: vec![],
            height: 0.5,
            lowest: 0.2,
            highest: 0.5,
            room: 0.05,
        }
    }

    #[test]
    fn sees_what_lodestone_would() {
        let (field, r) = (field(), request(1));
        let s = Solver::new(&field, &r);
        let mut total = 0;
        for i in 0..400 {
            let f = f64::from(i);
            let robot = Pose2d::new((f * 0.37) % 14.0 - 7.0, (f * 0.23) % 7.0 - 3.5, f);
            let camera = Camera {
                at: Vector3::new(0.25, -0.1, 0.4),
                roll: 0.0,
                pitch: (f * 7.0) % 40.0,
                yaw: (f * 31.0) % 360.0,
            };
            // With the settings a camera there would have
            let cfg = Config::from_settings(&Settings {
                fx: s.focal[0],
                fy: s.focal[1],
                cx: 640.0,
                cy: 400.0,
                robot_length_m: 0.7,
                robot_width_m: 0.6,
                mount_from_front: 0.1,
                mount_from_left: 0.4,
                mount_up: 0.4,
                mount_pitch: camera.pitch,
                mount_yaw: camera.yaw,
                ..Default::default()
            });
            let eye = robot.to_matrix() * cfg.robot_to_camera;
            let mut seen = Vec::new();
            s.look(&camera, &s.place(robot, 0.0), |t, _, _| {
                seen.push(field.layout.tags()[t.index].id);
            });
            for t in visible_tags(&cfg, &field.layout, &eye, 6.0, 75.0) {
                // The two draw the white border a little differently
                let out = |c: f64, size: f64| (c - size / 2.0).abs() - size / 2.0;
                let past = t.corners.iter();
                let past = past.map(|c| out(c.x, 1280.0).max(out(c.y, 800.0)));
                let past = past.fold(f64::NEG_INFINITY, f64::max);
                let border = t.side_px / 8.0;
                if past > -2.0 * border - 3.0 && past < 0.0 {
                    continue;
                }
                let expected = t.side_px >= 24.0 && past < 0.0;
                assert_eq!(seen.contains(&t.tag_id), expected, "{i}: {t:?}");
                total += usize::from(expected);
            }
        }
        assert!(total > 100, "{total}");
    }

    /// The information against what happens when the robot really moves a little.
    #[test]
    fn knows_how_corners_move() {
        let (field, r) = (field(), request(1));
        let s = Solver::new(&field, &r);
        let robot = Pose2d::new(5.5, 0.4, 3.0);
        let camera = Camera {
            at: Vector3::new(0.3, 0.1, 0.4),
            roll: 0.0,
            pitch: 15.0,
            yaw: 20.0,
        };
        // What a corner is off by doesn't change while the robot moves
        let distances = {
            let mut all = Vec::new();
            s.look(&camera, &s.place(robot, 0.0), |_, corners, _| {
                all.extend(corners.map(|c| c.x));
            });
            all
        };
        let pixels = |robot: Pose2d| {
            let mut all = Vec::new();
            let mut far = distances.iter();
            s.look(&camera, &s.place(robot, 0.0), |_, corners, _| {
                for c in corners {
                    let shift = s.focal[0] * TAG_PLACEMENT_M[1] / far.next().unwrap();
                    let noise = (1.0 + 4.0 * shift * shift).sqrt();
                    all.push(s.focal[0] * c.y / c.x / noise);
                    all.push(s.focal[1] * c.z / c.x / noise);
                }
            });
            all
        };
        let d = 1e-5;
        let moved = [(d, 0.0, 0.0), (0.0, d, 0.0), (0.0, 0.0, d)]
            .map(|(x, y, t)| pixels(robot.compose(Pose2d::new(x, y, t))));
        let still = pixels(robot);
        assert!(!still.is_empty());
        let mut known = Matrix3::zeros();
        s.look(&camera, &s.place(robot, 0.0), |tag, corners, back| {
            known += s.learn(tag, corners, back, TAG_PLACEMENT_M[1]);
        });
        for i in 0..3 {
            for j in 0..3 {
                let sum: f64 = (0..still.len())
                    .map(|k| (moved[i][k] - still[k]) * (moved[j][k] - still[k]) / (d * d))
                    .sum();
                let size = (known[(i, i)] * known[(j, j)]).sqrt();
                assert!((sum - known[(i, j)]).abs() < 1e-3 * size, "{i} {j}");
            }
        }
    }

    #[test]
    fn cameras_stay_out_of_areas_and_look_away_from_the_robot() {
        let field = field();
        let mut r = request(2);
        // An intake across the front, that cameras can see over
        r.areas = vec![Area {
            from_front: -0.2,
            from_left: 0.0,
            length: 0.4,
            width: 0.6,
            bottom: 0.0,
            top: Some(0.25),
        }];
        let s = Solver::new(&field, &r);
        let forward = |x: f64| s.looks_out(Vector2::new(x, 0.0), 0.0);
        assert!(!forward(-0.3), "across the robot");
        assert!(forward(0.1), "over the intake");
        let fits = |s: &Solver, x, up| s.fits(Vector3::new(x, 0.0, up));
        assert!(!fits(&s, 0.2, 0.2) && !fits(&s, 0.2, 0.29) && fits(&s, 0.2, 0.31));
        assert!(fits(&s, 0.1, 0.2));
        let hidden = |s: &Solver, x, up, tag: f64| {
            s.is_hidden(Vector3::new(0.1, 0.0, up), Vector3::new(x, 0.0, tag))
        };
        assert!(hidden(&s, 3.0, 0.2, 0.2) && !hidden(&s, 3.0, 0.3, 1.1));
        assert!(!hidden(&s, -3.0, 0.2, 0.2), "it's in front");
        for m in solve(&field, &r, TIME)
            .unwrap()
            .iter()
            .flat_map(|f| &f.plan.mounts)
        {
            assert!(m.from_front >= 0.25 - 1e-6 || m.up >= 0.3 - 1e-6, "{m:?}");
            assert!((0.05 - 1e-6..=0.55 + 1e-6).contains(&m.from_left), "{m:?}");
            assert!((0.2..=0.5).contains(&m.up), "{m:?}");
        }
        // Up in the air, with space for a camera below
        (r.areas[0].bottom, r.areas[0].top) = (0.4, None);
        let s = Solver::new(&field, &r);
        assert!(fits(&s, 0.2, 0.3) && !fits(&s, 0.2, 0.4) && !fits(&s, 0.2, 0.5));
        assert!(hidden(&s, 3.0, 0.45, 0.45) && !hidden(&s, 3.0, 0.3, 0.3));
        // It covers everything
        r.areas[0].bottom = 0.0;
        r.areas[0].length = 1.0;
        let none = solve(&field, &r, TIME).unwrap_err();
        assert!(none.contains("no spot"), "{none}");
        r.areas.clear();
        r.height = 0.4;
        assert!(solve(&field, &r, TIME).unwrap_err().contains("tall"));
    }

    #[test]
    fn more_cameras_see_more() {
        let field = field();
        let mut before = 0.0;
        for n in 1..=3 {
            let time = std::time::Instant::now();
            let all = solve(&field, &request(n), TIME).unwrap();
            println!("{n}: {:.1?}", time.elapsed());
            let a = &all.last().unwrap().plan;
            assert!(a.coverage.one > before, "{}", a.coverage.one);
            before = a.coverage.one;
            assert_eq!((a.starts.len(), a.mounts.len()), (2, n));
        }
    }

    #[test]
    fn round_robots() {
        let field = field();
        let mut r = request(1);
        r.chassis = Chassis::Circle { radius: 0.35 };
        let m = solve(&field, &r, TIME).unwrap()[0].plan.mounts[0];
        // From the corner of the square around it
        let from_center = (m.from_front - 0.35).hypot(m.from_left - 0.35);
        assert!(from_center <= 0.3 + 1e-6, "{m:?}");
        r.chassis = Chassis::Circle { radius: 0.05 };
        assert!(solve(&field, &r, TIME).is_err());
    }

    /// Against every set there is.
    #[test]
    fn finds_the_best_set() {
        let mut random = 1u64;
        let mut next = || {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random
        };
        for cameras in 1..=3 {
            let views: Vec<View> = (0..24)
                .map(|_| View {
                    tags: (0..40).map(|_| next() & next() & next() & 0xff).collect(),
                    starts: (0..2).map(|_| (next() % 10) as f64 / 10.0).collect(),
                })
                .collect();
            let collide = |a: usize, b: usize| a / 2 == b / 2;
            // Also with one that's in every set
            for fixed in 0..=1usize {
                let mut best = 0.0f64;
                let nothing = Together::nothing(&views[0], 0.7);
                let all = |set: &[usize]| {
                    let each = set.iter();
                    each.fold(nothing.clone(), |t, &i| t.plus(i, &views[i]))
                        .score
                };
                for code in 0..24usize.pow(cameras) {
                    let set: Vec<_> = (0..cameras).map(|k| code / 24usize.pow(k) % 24).collect();
                    let ok = |k: usize| !set[..k].iter().any(|&o| collide(o, set[k]));
                    if (0..set.len()).all(ok) && (fixed == 0 || set.contains(&0)) {
                        best = best.max(all(&set));
                    }
                }
                let search = Search::new(&views, &collide, 0.7, Duration::from_secs(60));
                let (set, score, gap) = search.run(fixed, cameras as usize);
                assert_eq!((gap, set.len()), (0.0, cameras as usize));
                assert!(fixed == 0 || set[0] == 0);
                assert!((all(&set) - score).abs() < 1e-9);
                assert!(
                    score >= best - CLOSE_ENOUGH - 1e-9,
                    "{cameras}: {score} {best}"
                );
            }
        }
    }

    /// `LODESTAR_FIELD` is a downloaded Field3d_2026FRCFieldV2.zip.
    #[test]
    #[ignore = "needs AdvantageScope's 2026 field"]
    fn solves_the_2026_field() {
        let path = std::env::var_os("LODESTAR_FIELD").expect("LODESTAR_FIELD");
        let real = Field::open(path.as_ref()).unwrap();
        let r = request(1);
        let time = Instant::now();
        let s = Solver::new(&real, &r);
        println!(
            "sight lines: {:.1?}, {} candidates, {} places",
            time.elapsed(),
            s.candidates().len(),
            s.places(s.grid).len()
        );
        for tag in real.layout.tags() {
            // From 1 to 4 m ahead, up to about 27° to the sides
            let bit = (real.layout.tags().iter())
                .position(|t| t.id == tag.id)
                .unwrap();
            let mut seen = 0;
            for i in 0..100 {
                let far = 1.0 + f64::from(i / 10) * 0.3;
                let side = (f64::from(i % 10) - 4.5) / 9.0 * far;
                let n = tag.normal();
                let at = tag.position() + n * far + Vector3::new(-n.y, n.x, 0.0) * side;
                seen += s.sight.from(at) >> bit & 1;
            }
            print!("{}:{seen}% ", tag.id);
        }
        println!();
        for j in (0..32).rev() {
            let y = (f64::from(j) + 0.5) * 0.252 - 4.03;
            let row = (0..65).map(|i| {
                s.sight
                    .fits(Vector2::new((f64::from(i) + 0.5) * 0.254 - 8.27, y))
            });
            println!(
                "{}",
                row.map(|f| if f { '.' } else { '#' }).collect::<String>()
            );
        }
        for (name, field) in [("real", real)] {
            for n in 3..=4 {
                let time = Instant::now();
                let all = solve(&field, &request(n), Duration::from_secs(4)).unwrap();
                println!("{name} {n}: {:.1?}", time.elapsed());
                for f in &all {
                    let c = &f.plan.coverage;
                    println!(
                        "{:?}: gap {:.3}, one {:.3} two {:.3} mean {:.2}",
                        f.favors, f.gap, c.one, c.two, c.mean
                    );
                    for m in &f.plan.mounts {
                        println!(
                            "   front {:.2} left {:.2} up {:.2} pitch {:.0} yaw {:.0}",
                            m.from_front, m.from_left, m.up, m.pitch, m.yaw
                        );
                    }
                    for s in &f.plan.starts {
                        println!(
                            "   {:.3} {:?} {:.3?} {:.2?}",
                            s.share, s.tags, s.position, s.heading
                        );
                    }
                }
            }
        }
    }

    /// Whether the answer depends on which places the search looks at.
    #[test]
    #[ignore = "needs AdvantageScope's 2026 field"]
    fn does_not_depend_on_the_grid() {
        let path = std::env::var_os("LODESTAR_FIELD").expect("LODESTAR_FIELD");
        let real = Field::open(path.as_ref()).unwrap();
        let r = request(2);
        let mut s = Solver::new(&real, &r);
        let judge = Grid {
            step: 0.3,
            headings: 32,
            from: 0.3,
        };
        let judge = s.places(judge);
        let mut all = vec![];
        for (step, headings, from) in [
            (0.6, 16, 0.5),
            (0.6, 16, 0.0),
            (0.6, 16, 0.25),
            (0.3, 32, 0.5),
        ] {
            s.grid = Grid {
                step,
                headings,
                from,
            };
            let time = Instant::now();
            let (rough, gap) = s
                .look_around()
                .and_then(|t| s.choose(&t, 1.0, Duration::from_secs(4)))
                .unwrap();
            let fine = s.refine(rough.clone(), 1.0);
            let score = s.score(&fine, &judge, 1.0);
            println!(
                "{step} {headings} {from}: gap {gap:.3} rough {:.4} fine {score:.4} {:.1?}",
                s.score(&rough, &judge, 1.0),
                time.elapsed()
            );
            for c in &fine {
                println!(
                    "   {:.2} {:.2} {:.2} pitch {} yaw {}",
                    c.at.x, c.at.y, c.at.z, c.pitch, c.yaw
                );
            }
            all.push((score, fine));
        }
        for change in [-10.0, -6.0, -3.0, -1.0, 0.0, 1.0, 3.0, 6.0, 10.0] {
            let mut c = all[0].1.clone();
            c.iter_mut().for_each(|c| c.pitch += change);
            println!("pitch {change:+}: {:.4}", s.score(&c, &judge, 1.0));
        }
        let scores = all.iter().map(|a| a.0);
        let (low, high) = (
            scores.clone().fold(f64::INFINITY, f64::min),
            scores.fold(0.0, f64::max),
        );
        assert!(high - low < 0.01, "{low} {high}");
    }

    /// The share against other cases, and a camera that stays where it is.
    #[test]
    fn starts_and_cameras_in_place() {
        let field = field();
        let mut r = request(2);
        let mine = Mount {
            from_front: 0.6,
            from_left: 0.1,
            up: 0.35,
            roll: 2.0,
            pitch: 18.0,
            yaw: 150.0,
        };
        r.fixed = vec![mine];
        let found = solve(&field, &r, TIME).unwrap();
        for f in &found {
            assert!((f.plan.mounts[0].yaw - 150.0).abs() < 1e-9);
            assert!((f.plan.mounts[0].from_left - 0.1).abs() < 1e-9);
            assert_eq!(f.plan.mounts.len(), 2);
        }
        r.fixed = found[0].plan.mounts.clone();
        let plan = score(&field, &r).unwrap();
        assert_eq!(plan.coverage.one, found[0].plan.coverage.one);
        let s = Solver::new(&field, &r);
        let cameras: Vec<_> = r.fixed.iter().map(|m| s.camera(m)).collect();
        for (start, result) in r.starts.iter().zip(&plan.starts) {
            let sure = (0..500).filter(|i| {
                let part = |k: f64| (f64::from(*i) * k).fract() * 2.0 - 1.0;
                let robot = Pose2d::new(
                    start.x + 0.035 * part(0.618),
                    start.y + 0.035 * part(0.414),
                    start.theta + (3.0 * part(0.732)).to_radians(),
                );
                let place = s.place(robot, 2.0 * part(0.236));
                (cameras.iter()).any(|c| s.pose(c, &place).is_some_and(|p| p.sure))
            });
            let share = sure.count() as f64 / 500.0;
            assert!((share - result.share).abs() < 0.05, "{share} {result:?}");
        }
        r.fixed[0].up = 9.0;
        assert!(score(&field, &r).is_err());
    }

    #[test]
    fn two_tags_have_to_fit_in_a_strip() {
        let field = field();
        let r = request(1);
        let s = Solver::new(&field, &r);
        let (mut both, mut apart) = (0, 0);
        for i in 0..3000 {
            let f = f64::from(i);
            let robot = Pose2d::new((f * 0.37) % 14.0 - 7.0, (f * 0.23) % 7.0 - 3.5, f);
            let camera = Camera {
                at: Vector3::new(0.25, -0.1, 0.4),
                roll: 0.0,
                pitch: 25.0,
                yaw: (f * 31.0) % 360.0,
            };
            let place = s.place(robot, 0.0);
            let mut rows = vec![];
            s.look(&camera, &place, |_, corners, _| {
                let all = corners.map(|c| s.focal[1] * c.z / c.x);
                rows.push(
                    all.iter()
                        .fold((f64::MAX, f64::MIN), |(a, b), r| (a.min(*r), b.max(*r))),
                );
            });
            let fits = |a: &(f64, f64), b: &(f64, f64)| a.1.max(b.1) - a.0.min(b.0) <= STRIP_ROWS;
            let pair = (0..rows.len()).any(|i| rows[..i].iter().any(|o| fits(o, &rows[i])));
            let sure = s.pose(&camera, &place).is_some_and(|p| p.sure);
            assert!(!sure || pair, "{rows:?}");
            both += usize::from(sure);
            apart += usize::from(rows.len() > 1 && !pair);
        }
        assert!(both > 100 && apart > 0, "{both} {apart}");
    }
}
