//! Strip placement: where the 300-row window should be on the next frame.
//!
//! See [`TrackerState`] for the states. The strip follows measured tag rows (shifted
//! by their image-space row velocity) plus tags that the pose predicts nearby, and
//! falls back to aiming at predicted tags, then to sweeping the sensor. If tags don't all
//! fit in one strip it can alternate between two: see [`Config::alternate_strips`].

use std::collections::VecDeque;

use nalgebra::{Matrix4, Vector3};

use crate::config::{Config, RECENTER_FRACTION, SENSOR_H, SENSOR_W, STRIP_H, STRIP_Y_MAX};
use crate::field::{CornerBounds, Layout, project};
use crate::geometry::{Pose2d, rigid_inverse, translation, wrap};
use crate::pycompat;

/// The discriminants are the state codes in telemetry and NetworkTables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackerState {
    #[default]
    Idle = 0,
    /// Tags seen in the last frame.
    Tracking = 1,
    /// Tags lost for at most `coast_frames` frames; hold or predict.
    Coasting = 2,
    /// A pose (own recent fix carried forward by robot motion, or the robot's fused
    /// pose) predicts where tags are; aim there.
    Reacquire = 3,
    /// Nothing to go on, or the targeted strip found nothing: cycle the strip over the
    /// whole sensor, one position per frame, interleaving a targeted position when the
    /// pose predicts tags.
    Sweep = 4,
}

impl TrackerState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Tracking => "tracking",
            Self::Coasting => "coasting",
            Self::Reacquire => "reacquire",
            Self::Sweep => "sweep",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoseSource {
    Own,
    Robot,
}

impl PoseSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Robot => "robot",
        }
    }
}

/// Best guess of the robot pose at a (server) time.
///
/// Own vision fix (if recent) carried forward by the robot's reported motion since
/// then; otherwise the robot's fused pose, extrapolated. Robot poses can be wrong in
/// absolute terms (odometry faults) but their short-term deltas are good, except across
/// the fault itself.
#[derive(Clone, Debug, Default)]
pub struct PosePredictor {
    robot: VecDeque<(f64, Pose2d)>, // server seconds, increasing
    own: Option<(f64, Pose2d)>,
}

impl PosePredictor {
    pub const OWN_MAX_AGE_S: f64 = 0.35;
    pub const ROBOT_MAX_AGE_S: f64 = 0.25;
    const ROBOT_HISTORY: usize = 200;
    /// Extrapolate using the velocity over about this long.
    const VELOCITY_WINDOW_S: f64 = 0.04;

    pub fn new() -> Self {
        Self::default()
    }

    /// Poses that aren't newer than the last one are ignored.
    pub fn add_robot_pose(&mut self, t: f64, pose: Pose2d) {
        if self.robot.back().is_some_and(|last| t <= last.0) {
            return;
        }
        if self.robot.len() == Self::ROBOT_HISTORY {
            self.robot.pop_front();
        }
        self.robot.push_back((t, pose));
    }

    /// The robot's newest pose and its time.
    pub fn last_robot_pose(&self) -> Option<(f64, Pose2d)> {
        self.robot.back().copied()
    }

    /// The heading the robot itself reported for a time, not one carried on from Lodestone's poses.
    pub fn robot_heading(&self, t: f64) -> Option<f64> {
        let first = self.robot.front()?;
        self.robot_at(t).filter(|_| t >= first.0).map(|p| p.theta)
    }

    pub fn set_own(&mut self, t: f64, pose: Pose2d) {
        self.own = Some((t, pose));
    }

    fn robot_at(&self, t: f64) -> Option<Pose2d> {
        let r = &self.robot;
        let (first, last) = (r.front()?, r.back()?);
        if t >= last.0 {
            if t - last.0 > Self::ROBOT_MAX_AGE_S {
                return None;
            }
            let from = r
                .iter()
                .rev()
                .find(|p| last.0 - p.0 >= Self::VELOCITY_WINDOW_S);
            let from = from.unwrap_or(first);
            let dt = last.0 - from.0;
            if dt <= 0.0 {
                return Some(last.1);
            }
            return Some(along(from.1, last.1, last.1, (t - last.0) / dt));
        }
        if t <= first.0 {
            return Some(first.1);
        }
        let after = r.partition_point(|p| p.0 <= t);
        let (a, b) = (r[after - 1], r[after]);
        Some(along(a.1, b.1, a.1, (t - a.0) / (b.0 - a.0)))
    }

    pub fn predict(&self, t: f64) -> Option<(Pose2d, PoseSource)> {
        if let Some((own_t, own)) = self.own.filter(|own| t - own.0 <= Self::OWN_MAX_AGE_S) {
            let pose = match (self.robot_at(own_t), self.robot_at(t)) {
                (Some(then), Some(now)) => own.compose(then.relative_to(now)),
                _ => own,
            };
            return Some((pose, PoseSource::Own));
        }
        self.robot_at(t).map(|p| (p, PoseSource::Robot))
    }

    pub fn heading(&self, t: f64) -> Option<f64> {
        self.predict(t).map(|(p, _)| p.theta)
    }
}

/// `start` moved by `k` times the motion from `a` to `b`.
fn along(a: Pose2d, b: Pose2d, start: Pose2d, k: f64) -> Pose2d {
    Pose2d {
        x: start.x + (b.x - a.x) * k,
        y: start.y + (b.y - a.y) * k,
        theta: wrap(start.theta + wrap(b.theta - a.theta) * k),
    }
}

/// A detected tag's rows (full-sensor, including the quiet zone) and side length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TagRows {
    pub tag_id: i32,
    pub top: f64,
    pub bottom: f64,
    pub side_px: f64,
}

#[derive(Clone, Copy, Debug)]
struct Seen {
    tag: TagRows,
    t: f64,
    rows_per_s: f64,
}

#[derive(Clone, Copy, Debug)]
struct Span {
    tag_id: i32,
    top: f64,
    bottom: f64,
    side: f64,
    measured: bool,
}

impl Span {
    fn center(&self) -> f64 {
        0.5 * (self.top + self.bottom)
    }
}

/// Alternate only for a tag that looks at least this big next to the biggest one in the main
/// strip: a farther one adds too little to the pose for half of the frames.
const ALTERNATE_MIN_SIZE: f64 = 0.5;
/// After the other strip gave nothing (a robot is in the way, say), leave it alone this long.
const ALTERNATE_RETRY_S: f64 = 0.5;

/// The strip to look at in turn with the main one, and the tags it is for.
struct OtherStrip {
    y: i32,
    tags: Vec<i32>,
}

struct TagGeometry {
    id: i32,
    position: Vector3<f64>,
    normal: Vector3<f64>,
    corners: [Vector3<f64>; 4],
}

pub struct StripTracker {
    /// Strip top row requested last. Set it when something else moves the strip.
    pub y: i32,
    /// Set it when the pipeline is a frame behind the camera. Moving takes most of a frame's
    /// time, so while moving every frame it would stay behind, and every pose would be late.
    /// Alternating then skips a turn.
    pub behind: bool,
    state: TrackerState,
    min_tag_px: f64,
    tags: Vec<TagGeometry>, // by ID
    /// Frames since one was useful; None before the first.
    frames_without: Option<i64>,
    /// Frames processed at a re-acquire target.
    targeted_frames: i64,
    target_y: Option<i32>,
    sweep_i: usize,
    sweep_count: u64,
    other: Option<OtherStrip>,
    /// While the strip is at `other`: the main strip, to go back to.
    main_y: Option<i32>,
    /// While alternating: frames in a row that gave nothing, at the main strip and at `other`.
    misses: [i64; 2],
    /// No alternating before this time.
    other_from: f64,
    last: Vec<Seen>, // in order of first sight, which the Python's sums depend on
}

impl StripTracker {
    pub fn new(cfg: &Config, layout: &Layout, min_tag_px: i64) -> Self {
        let mut tags: Vec<TagGeometry> = layout
            .tags()
            .iter()
            .map(|t| TagGeometry {
                id: t.id,
                position: t.position(),
                normal: t.normal(),
                corners: t.corners_field(cfg.tag_size_m),
            })
            .collect();
        tags.sort_by_key(|t| t.id);
        Self {
            y: STRIP_Y_MAX / 2,
            behind: false,
            state: TrackerState::Idle,
            min_tag_px: min_tag_px as f64,
            tags,
            frames_without: None,
            targeted_frames: 0,
            target_y: None,
            sweep_i: 0,
            sweep_count: 0,
            other: None,
            main_y: None,
            misses: [0; 2],
            other_from: f64::NEG_INFINITY,
            last: Vec::new(),
        }
    }

    pub fn state(&self) -> TrackerState {
        self.state
    }

    /// Take in a processed frame.
    ///
    /// `t`: capture time (any monotonic clock shared with `next_strip`). `useful`:
    /// whether this frame produced a pose. Tags that are detected but too far for a pose
    /// keep their spans for placement, but don't count as found: otherwise the strip can
    /// lock onto distant tags while a usable one is elsewhere on the sensor.
    pub fn on_frame(&mut self, cfg: &Config, t: f64, strip_y: i32, tags: &[TagRows], useful: bool) {
        for tag in tags {
            let center = 0.5 * (tag.top + tag.bottom);
            let previous = self.last.iter_mut().find(|s| s.tag.tag_id == tag.tag_id);
            let Some(seen) = previous else {
                self.last.push(Seen {
                    tag: *tag,
                    t,
                    rows_per_s: 0.0,
                });
                continue;
            };
            let dt = t - seen.t;
            let rows_per_s = if dt > 0.0 && dt < 0.05 {
                let now = (center - 0.5 * (seen.tag.top + seen.tag.bottom)) / dt;
                0.5 * seen.rows_per_s + 0.5 * now
            } else {
                0.0
            };
            *seen = Seen {
                tag: *tag,
                t,
                rows_per_s,
            };
        }
        let in_frame = |s: &Seen| tags.iter().any(|d| d.tag_id == s.tag.tag_id);
        self.last.retain(|s| in_frame(s) || t - s.t <= 0.03);
        if useful {
            self.frames_without = Some(0);
            self.state = TrackerState::Tracking;
            self.targeted_frames = 0;
            self.sweep_count = 0;
        } else if !self.is_other(strip_y) {
            // At the other strip, nothing says that the main one's tags are lost
            self.frames_without = self.frames_without.map(|n| n + 1);
            let at_target = |y: i32| i64::from((strip_y - y).abs()) <= cfg.target_tolerance_px;
            if self.target_y.is_some_and(at_target) {
                self.targeted_frames += 1;
            }
        }
    }

    /// Whether a frame was for the other strip. Both move, so it's the one that is nearer.
    fn is_other(&self, strip_y: i32) -> bool {
        let main = self.main_y.unwrap_or(self.y);
        self.other
            .as_ref()
            .is_some_and(|o| (strip_y - o.y).abs() < (strip_y - main).abs())
    }

    /// Call after `on_frame`, with whether the frame's pose was good enough to send. If one of
    /// the two strips isn't worth it, stays at the better one for a while.
    pub fn check_other(
        &mut self,
        cfg: &Config,
        t: f64,
        strip_y: i32,
        tags: &[TagRows],
        good: bool,
    ) {
        let at_other = self.is_other(strip_y);
        let Some(other) = &self.other else {
            self.misses = [0; 2];
            return;
        };
        let found = !at_other || tags.iter().any(|d| other.tags.contains(&d.tag_id));
        let misses = &mut self.misses[usize::from(at_other)];
        if good && found {
            *misses = 0;
            return;
        }
        *misses += 1;
        if *misses < cfg.reacquire_wait_frames {
            return;
        }
        if !at_other {
            if self.misses[1] > 0 {
                return; // neither works: `on_frame` decides when the tags are lost
            }
            self.y = other.y;
            self.main_y = None;
        }
        self.other = None;
        self.misses = [0; 2];
        self.other_from = t + ALTERNATE_RETRY_S;
    }

    /// Strip top row to request, for the frame captured at `t_target`.
    pub fn next_strip(&mut self, cfg: &Config, t_target: f64, pose: Option<Pose2d>) -> i32 {
        let was_at_other = self.main_y.is_some();
        let last_y = self.y;
        let current = self.main_y.take().unwrap_or(self.y);
        let followed = matches!(self.state, TrackerState::Tracking | TrackerState::Coasting);
        let follow = self
            .frames_without
            .is_some_and(|n| n == 0 || (followed && n <= cfg.coast_frames));
        if follow {
            if self.frames_without != Some(0) {
                self.state = TrackerState::Coasting;
            }
            let spans = self.spans(cfg, t_target, pose);
            self.y = match self.best_y(cfg, &spans, current) {
                Some(y)
                    if i64::from((y - current).abs()) >= cfg.move_hysteresis_px
                        || edge_risk(cfg, &spans, current) =>
                {
                    y
                }
                _ => current,
            };
            // Without a pose (always so in bench mode) nothing says which tags are worth it
            let alternate = cfg.alternate_strips && pose.is_some() && t_target >= self.other_from;
            self.other = alternate
                .then(|| self.other_strip(cfg, &spans, self.y))
                .flatten();
            if let Some(other) = &self.other
                && was_at_other == self.behind
            {
                self.main_y = Some(self.y);
                self.y = if self.behind { last_y } else { other.y };
            }
            return self.y;
        }
        self.other = None;

        // Lost. Targeted re-acquire if a pose predicts tags and we haven't already spent
        // the targeted budget without success.
        let target = pose.and_then(|_| {
            let spans = self.spans(cfg, t_target, pose);
            self.best_y(cfg, &spans, current)
        });
        if let Some(target) = target
            && self.targeted_frames < cfg.reacquire_wait_frames
        {
            self.state = TrackerState::Reacquire;
            self.target_y = Some(target);
            self.y = target;
            return self.y;
        }

        // Sweep, interleaving the targeted position every other cycle
        self.state = TrackerState::Sweep;
        let n = cfg.sweep_positions.len().max(1);
        self.sweep_i %= n; // the list can get shorter while sweeping
        match target {
            Some(target) if self.sweep_i == 0 && self.sweep_count % 2 == 1 => {
                self.target_y = Some(target);
                self.targeted_frames = 0;
                self.y = target;
            }
            _ => {
                self.y = cfg
                    .sweep_positions
                    .get(self.sweep_i)
                    .copied()
                    .unwrap_or(current)
            }
        }
        self.sweep_i = (self.sweep_i + 1) % n;
        if self.sweep_i == 0 {
            self.sweep_count += 1;
        }
        self.y
    }

    // ---- spans ----

    /// Row spans of the tags that the pose says are fully on the sensor.
    fn predicted_spans(&self, cfg: &Config, pose: Pose2d) -> Vec<Span> {
        let field_to_cam: Matrix4<f64> = pose.to_matrix() * cfg.robot_to_camera;
        let cam = translation(&field_to_cam);
        let cam_to_field = rigid_inverse(&field_to_cam);
        let predict = |tag: &TagGeometry| {
            let d = cam - tag.position;
            let dist = d.norm();
            let in_view = dist < cfg.max_reacquire_distance_m
                && dist > 0.15
                && tag.normal.dot(&d) > 0.26 * dist;
            if !in_view {
                return None;
            }
            let projected = tag
                .corners
                .map(|p| project(&p, &cam_to_field, &cfg.camera_matrix));
            let b = CornerBounds::of(&projected.map(|(uv, _)| uv));
            let q = b.quiet_zone;
            let (top, bottom) = (b.top - q, b.bottom + q);
            let usable = projected.iter().all(|(_, z)| *z >= 0.1)
                && b.left - q >= 0.0
                && b.right + q < f64::from(SENSOR_W)
                && top >= 0.0
                && bottom < f64::from(SENSOR_H)
                && b.side >= self.min_tag_px * 0.8;
            usable.then_some(Span {
                tag_id: tag.id,
                top,
                bottom,
                side: b.side,
                measured: false,
            })
        };
        self.tags.iter().filter_map(predict).collect()
    }

    fn spans(&self, cfg: &Config, t_target: f64, pose: Option<Pose2d>) -> Vec<Span> {
        let mut spans: Vec<Span> = self
            .last
            .iter()
            .map(|s| {
                let shift = s.rows_per_s * (t_target - s.t);
                Span {
                    tag_id: s.tag.tag_id,
                    top: s.tag.top + shift,
                    bottom: s.tag.bottom + shift,
                    side: s.tag.side_px,
                    measured: true,
                }
            })
            .collect();
        let predicted = pose.map_or(Vec::new(), |p| self.predicted_spans(cfg, p));
        // Correct predicted-only tags by the median measured-vs-predicted offset
        let mut offsets: Vec<f64> = Vec::new();
        for m in &spans {
            if let Some(p) = predicted.iter().find(|p| p.tag_id == m.tag_id) {
                offsets.push(m.center() - p.center());
            }
        }
        offsets.sort_by(f64::total_cmp);
        let n = offsets.len();
        let offset = match n {
            0 => 0.0,
            _ if n % 2 == 1 => offsets[n / 2],
            _ => 0.5 * (offsets[n / 2 - 1] + offsets[n / 2]),
        };
        let measured = spans.len();
        for p in predicted {
            if !spans[..measured].iter().any(|m| m.tag_id == p.tag_id) {
                spans.push(Span {
                    top: p.top + offset,
                    bottom: p.bottom + offset,
                    ..p
                });
            }
        }
        spans
    }

    // ---- placement ----

    /// Strip top row maximizing the weight of tags fully inside (with margin).
    fn best_y(&self, cfg: &Config, spans: &[Span], current: i32) -> Option<i32> {
        let height = f64::from(STRIP_H);
        let margin = cfg.track_margin_px as f64;
        let fit: Vec<Span> = spans
            .iter()
            .filter(|s| s.bottom - s.top <= height - 2.0 * margin)
            .copied()
            .collect();
        if fit.is_empty() {
            // All too tall: center on the measured (or largest) one; it may still decode
            let better = |a: &Span, b: &Span| {
                (b.measured && !a.measured) || (b.measured == a.measured && b.side > a.side)
            };
            let s = spans
                .iter()
                .reduce(|a, b| if better(a, b) { b } else { a })?;
            return Some(clip_row(s.center() - height / 2.0) as i32);
        }
        let placements = fit.iter().flat_map(|s| {
            [
                s.top - margin,
                s.bottom + margin - height,
                s.center() - height / 2.0,
            ]
            .map(|y| clip_row(y.round_ties_even()) as i32)
        });
        let candidates = std::iter::once(current.clamp(0, STRIP_Y_MAX)).chain(placements);

        let mut best = None;
        let mut best_score = -1.0;
        for y in pycompat::set_order(candidates) {
            let mut score = self.weight(inside(cfg, &fit, y));
            if y != current {
                score -= 0.25; // a move costs an ambiguous frame
            }
            // Prefer small moves: a tie-breaker
            score -= 1e-4 * f64::from((y - current).abs());
            if score > best_score {
                (best, best_score) = (Some(y), score);
            }
        }
        let best = best.filter(|_| best_score > 0.0)?;
        Some(if cfg.strip_centering {
            self.center(cfg, &fit, current, best)
        } else {
            best
        })
    }

    /// The best strip for the useful tags that the one at `main` misses, if there are any.
    fn other_strip(&self, cfg: &Config, spans: &[Span], main: i32) -> Option<OtherStrip> {
        // Half the margin, as in `edge_risk`: a tag just past the margin is still seen
        let margin = cfg.track_margin_px as f64 / 2.0;
        let (top, bottom) = (f64::from(main), f64::from(main + STRIP_H));
        let (seen, missed): (Vec<Span>, Vec<Span>) = spans
            .iter()
            .partition(|s| s.top >= top + margin && s.bottom <= bottom - margin);
        let biggest = seen.iter().map(|s| s.side).fold(0.0, f64::max);
        // Farther than this, a tag gives no pose by itself
        let farthest = cfg.camera_matrix[(0, 0)] * cfg.tag_size_m / cfg.max_single_tag_distance_m;
        let smallest = (ALTERNATE_MIN_SIZE * biggest)
            .max(self.min_tag_px)
            .max(farthest);
        let room = f64::from(STRIP_H) - 2.0 * cfg.track_margin_px as f64;
        let useful: Vec<Span> = missed
            .into_iter()
            .filter(|s| s.side >= smallest && s.bottom - s.top <= room)
            .collect();
        let previous = self.other.as_ref().map_or(main, |o| o.y);
        let y = self.best_y(cfg, &useful, previous)?;
        let tags = inside(cfg, &useful, y).map(|s| s.tag_id).collect();
        Some(OtherStrip { y, tags })
    }

    fn weight<'a>(&self, spans: impl Iterator<Item = &'a Span>) -> f64 {
        pycompat::sum(spans.map(|s| {
            let mut w = 1.0 + s.side.min(120.0) / 120.0;
            if s.measured {
                w += 1.0;
            }
            if s.side < self.min_tag_px {
                w *= 0.3;
            }
            w
        }))
    }

    /// Centering placement. `best` decides WHICH tags to cover (it already weighs a
    /// move's cost). Then place the strip on the middle of those tags, and leave it where
    /// it is while they still have at least `RECENTER_FRACTION` of their centered room to
    /// each edge.
    fn center(&self, cfg: &Config, fit: &[Span], current: i32, best: i32) -> i32 {
        let height = f64::from(STRIP_H);
        let covered = |y: i32| self.weight(inside(cfg, fit, y));
        let stay =
            inside(cfg, fit, current).next().is_some() && covered(current) >= covered(best) - 1e-9; // current covers as much
        let group_y = if stay { current } else { best };
        let (top, bottom) = inside(cfg, fit, group_y)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(t, b), s| {
                (t.min(s.top), b.max(s.bottom))
            });
        let room = 0.5 * (height - (bottom - top)); // each side, when centered
        let cur = f64::from(current);
        let least_room = (top - cur).min(cur + height - bottom);
        if stay && least_room >= (cfg.track_margin_px as f64).max(RECENTER_FRACTION * room) {
            return current;
        }
        let y = clip_row((0.5 * (top + bottom) - height / 2.0).round_ties_even()) as i32;
        // Clipping at the sensor edge can't uncover the group, but check anyway
        if covered(y) >= covered(group_y) - 1e-9 {
            y
        } else {
            best
        }
    }
}

/// The spans fully inside a strip at `y`, with the edge margin.
fn inside<'a>(cfg: &Config, spans: &'a [Span], y: i32) -> impl Iterator<Item = &'a Span> {
    let top = (i64::from(y) + cfg.track_margin_px) as f64;
    let bottom = (i64::from(y + STRIP_H) - cfg.track_margin_px) as f64;
    spans
        .iter()
        .filter(move |s| s.top >= top && s.bottom <= bottom)
}

fn edge_risk(cfg: &Config, spans: &[Span], y: i32) -> bool {
    let margin = cfg.track_margin_px as f64 / 2.0;
    let (top, bottom) = (f64::from(y) + margin, f64::from(y + STRIP_H) - margin);
    spans
        .iter()
        .any(|s| s.measured && (s.top < top || s.bottom > bottom))
}

fn clip_row(y: f64) -> f64 {
    y.clamp(0.0, f64::from(STRIP_Y_MAX))
}
