//! Tag detection on a strip, and the robot pose from one frame's tags.
//!
//! Corners are detected in strip coordinates, shifted to full-sensor rows, and solved with
//! the full-sensor calibration, so the strip offset is exact.
use lodestone_common::config::{
    FIELD_LENGTH_M, FIELD_WIDTH_M, MIN_THETA_STD_DEV, MIN_XY_STD_DEV, STD_DEV_INFLATION,
};
use lodestone_common::field::Layout;
use lodestone_common::geometry::{rot_z, rotation, transform, translation, wrap};
use lodestone_common::tracker::TagRows;
use lodestone_common::{Config, Pose2d};
use lodestone_napa::{
    Camera, CameraPose, Detection, Detector, DetectorOptions, GrayImage, MultiTagSolver,
    SingleTagPose, SingleTagSolver, TagLayout,
};
use nalgebra::{Matrix3, Matrix4, Vector3};

/// Tags and solves that fit worse than this are refused.
const MAX_REPROJECTION_PX: f64 = 5.0;
/// The covariance costs more than the solve and changes slowly, so it is kept this many frames.
const COV_EVERY: u32 = 8;
/// How far off the robot's heading is assumed to be, when a position is worked out from it.
const HEADING_STD_DEV: f64 = 1.0 * std::f64::consts::PI / 180.0;
/// Past this, the tag itself says that the robot's heading is wrong. Along a simulated drive, tags
/// up to 6 m away still agreed with the right heading in 95% of frames, and with one 10 degrees off
/// in 5%.
const MAX_HEADING_DISAGREEMENT: f64 = 5.0 * std::f64::consts::PI / 180.0;
/// Such a position says nothing about the heading, so the robot mustn't learn any from it.
const NO_HEADING_STD_DEV: f64 = 100.0;

/// The robot's pose from one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Solution {
    pub pose: Pose2d,
    /// x, y (m) and heading (rad).
    pub std_devs: [f64; 3],
    pub tag_ids: Vec<i32>,
    pub distance: f64,
    /// A tag fit two robot poses, and the reference heading had to pick one.
    pub ambiguous: bool,
}

/// How a frame's solve ended. The strings are the telemetry codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    /// The mean of the tags' own poses.
    PerTag,
    /// All tags solved together, because no tag's own pose could be used.
    Multi,
    /// One tag's position, with the robot's own heading.
    KnownHeading,
    NoSingle,
    NoTagPose,
    FarMulti,
    Uncertain,
}

impl Path {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PerTag => "per_tag",
            Self::Multi => "multi",
            Self::KnownHeading => "known_heading",
            Self::NoSingle => "no_single",
            Self::NoTagPose => "no_tag_pose",
            Self::FarMulti => "far_multi",
            Self::Uncertain => "uncertain",
        }
    }
}

/// What became of one tag in the last solve, for the recording.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TagOutcome {
    pub tag_id: i32,
    pub distance: Option<f64>,
    pub error: Option<f64>,
    /// Of the mirror solution.
    pub other_error: Option<f64>,
    /// Plausible robot poses.
    pub candidates: u8,
    /// Its robot pose, if one was chosen.
    pub pose: Option<Pose2d>,
    /// One of the codes that `record` explains.
    pub outcome: &'static str,
}

struct CachedStdDevs {
    ids: Vec<i32>,
    alternative: bool,
    std_devs: [f64; 3],
    uses: u32,
    distance: f64,
}

pub struct Vision {
    detector: Detector,
    camera: Camera,
    single: SingleTagSolver,
    multi: MultiTagSolver,
    cached: Option<CachedStdDevs>,
    /// Accept poses that don't put the robot flat on the floor inside the field, for a
    /// hand-held tag on the bench. Never on a robot.
    bench: bool,
    /// Tags of the last `detect` dropped for touching the strip's edge.
    pub clipped: u32,
    /// Tags of the last `detect` that aren't in the layout.
    pub unknown: u32,
    /// The tags of the last `solve`.
    pub outcomes: Vec<TagOutcome>,
}

impl Vision {
    pub fn new(
        cfg: &Config,
        layout: &Layout,
        min_tag_px: u32,
        bench: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let k = &cfg.camera_matrix;
        let tags = TagLayout::new(
            cfg.tag_size_m,
            layout.tags().iter().map(|t| (t.id, t.field_to_tag)),
        );
        Ok(Self {
            detector: Detector::new(DetectorOptions {
                min_tag_px,
                ..Default::default()
            })?,
            camera: Camera::new(
                [k[(0, 0)], k[(1, 1)]],
                [k[(0, 2)], k[(1, 2)]],
                &cfg.distortion,
            )?,
            single: SingleTagSolver::new(cfg.tag_size_m, MAX_REPROJECTION_PX),
            multi: MultiTagSolver::new(tags, MAX_REPROJECTION_PX),
            cached: None,
            bench,
            clipped: 0,
            unknown: 0,
            outcomes: Vec::with_capacity(64),
        })
    }

    /// Find the layout's tags in a `width`-wide strip whose top is at image row `strip_y`.
    /// `out` gets them in full-sensor pixels. Tags touching the top or bottom edge are
    /// dropped: their corners may be cut off.
    pub fn detect(
        &mut self,
        cfg: &Config,
        strip: &[u8],
        width: usize,
        strip_y: i32,
        out: &mut Vec<Detection>,
    ) -> Result<(), lodestone_napa::Error> {
        out.clear();
        (self.clipped, self.unknown) = (0, 0);
        let height = strip.len() / width;
        let image = GrayImage::new(strip, width, height, width)?;
        for d in self.detector.detect(image)? {
            let rows = d.corners.map(|c| c[1]);
            let top = rows.iter().copied().fold(f64::INFINITY, f64::min);
            let bottom = rows.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            if top < 1.5 || bottom > height as f64 - 2.5 {
                self.clipped += 1;
            } else if !self.multi.layout().contains(d.id) {
                self.unknown += 1;
            } else if !cfg.disabled_tags.contains(&d.id) {
                out.push(d.shifted_down(f64::from(strip_y)));
            }
        }
        Ok(())
    }

    /// The robot's pose from one frame's detections (at least one).
    ///
    /// 1. With two or more tags, solving them together gives a reference. It isn't used
    ///    directly: it trusts the spacing between tags, and real placement errors (~1 cm) bias
    ///    it by many cm at range.
    /// 2. Each tag's own pose has two candidates. One must put the robot flat on the floor in
    ///    the field, near the reference heading (else `heading_prior`) and position.
    /// 3. The result is the weighted mean of the tags' robot poses, or the reference if none
    ///    survived.
    pub fn solve(
        &mut self,
        cfg: &Config,
        detections: &[Detection],
        heading_prior: Option<f64>,
    ) -> (Path, Option<Solution>) {
        self.outcomes.clear();
        let mut tags: Vec<Detection> = Vec::with_capacity(detections.len());
        let mut singles: Vec<SingleTagPose> = Vec::with_capacity(detections.len());
        for d in detections {
            let Some(s) = self.single.solve(d, &self.camera) else {
                self.outcomes.push(TagOutcome {
                    tag_id: d.id,
                    outcome: "nosolve",
                    ..Default::default()
                });
                continue;
            };
            tags.push(*d);
            singles.push(s);
        }
        if tags.is_empty() {
            return (Path::NoSingle, None);
        }
        let together = (tags.len() >= 2)
            .then(|| self.multi.solve(&tags, &singles, &self.camera))
            .flatten();
        let reference = together
            .as_ref()
            .and_then(|t| self.pick_reference(cfg, t, heading_prior));
        let ref_pose = reference.map(|(pose, _)| pose);

        let mut used: Vec<(Pose2d, f64, i32)> = Vec::with_capacity(tags.len());
        let mut ambiguous = false;
        for s in &singles {
            let mut tag = TagOutcome {
                tag_id: s.tag_id,
                distance: Some(s.distance),
                error: Some(s.error),
                other_error: s.alternative.as_ref().map(|a| a.1),
                outcome: "far",
                ..Default::default()
            };
            if s.distance <= cfg.max_single_tag_distance_m {
                let heading = ref_pose.map(|r| r.theta).or(heading_prior);
                (tag.candidates, tag.pose, tag.outcome) = self.pick_candidate(cfg, s, heading);
                ambiguous |= tag.candidates == 2 && !(self.bench && heading.is_none());
            }
            if let Some(pose) = tag.pose {
                if ref_pose.is_some_and(|r| (pose.x - r.x).hypot(pose.y - r.y) > 0.5) {
                    tag.outcome = "ref_far";
                } else {
                    used.push((pose, s.distance, s.tag_id));
                }
            }
            self.outcomes.push(tag);
        }
        if !used.is_empty() {
            return (Path::PerTag, Some(mean(cfg, &used, ambiguous)));
        }

        let (Some(together), Some((pose, alternative))) = (together, reference) else {
            return (Path::NoTagPose, None);
        };
        let distance = together.average_tag_distance;
        if distance > cfg.max_multi_only_distance_m {
            return (Path::FarMulti, None);
        }
        let std_devs = self
            .std_devs(cfg, &together, alternative, &tags)
            .filter(|s| s[0].max(s[1]) <= cfg.max_solve_std_xy_m);
        let Some([x, y, theta]) = std_devs else {
            return (Path::Uncertain, None);
        };
        let floor = cfg.std_floor_xy_m + cfg.std_per_m_multi * distance;
        let solution = Solution {
            pose,
            std_devs: [
                x.max(floor),
                y.max(floor),
                theta.max(cfg.std_floor_theta_rad),
            ],
            tag_ids: together.tag_ids().to_vec(),
            distance,
            ambiguous: false,
        };
        (Path::Multi, Some(solution))
    }

    /// The robot's position from one tag, taking its heading as known. A tag's own angle is the
    /// least certain thing about it, and far away it moves the position a lot. In exchange, an
    /// error in `heading` moves the position too, and doesn't average out.
    ///
    /// `None` if the tag is too far, or disagrees with the heading, or if the robot wouldn't be on
    /// the floor.
    pub fn solve_with_heading(
        &self,
        cfg: &Config,
        detection: &Detection,
        heading: f64,
    ) -> Option<Solution> {
        let single = self.single.solve(detection, &self.camera)?;
        let distance = single.distance;
        if distance > cfg.max_single_tag_distance_m {
            return None;
        }
        let field_to_tag = self.multi.layout().field_to_tag(single.tag_id)?;
        let (first, second) = single.field_to_camera(field_to_tag);
        let agrees = |m: Matrix4<f64>| {
            let m = m * cfg.camera_to_robot;
            wrap(m[(1, 0)].atan2(m[(0, 0)]) - heading).abs() <= MAX_HEADING_DISAGREEMENT
        };
        if !agrees(first) && !second.is_some_and(agrees) {
            return None;
        }

        // Every corner is on a known line from the camera, so where the camera is follows from
        // least squares
        let turn = rot_z(heading) * rotation(&cfg.robot_to_camera);
        let h = self.multi.layout().tag_size() / 2.0;
        // In the detector's order: bottom right, bottom left, top left, top right
        let corners = [(h, -h), (-h, -h), (-h, h), (h, h)].map(|(y, z)| {
            rotation(field_to_tag) * Vector3::new(0.0, y, z) + translation(field_to_tag)
        });
        let (mut a, mut b) = (Matrix3::zeros(), Vector3::zeros());
        for (corner, &pixel) in corners.iter().zip(&detection.corners) {
            let [x, y] = self.camera.undistort(pixel);
            // A robot's axes are forward, left and up; a picture's are right, down and forward
            for across in [Vector3::new(x, 1.0, 0.0), Vector3::new(y, 0.0, 1.0)] {
                let n = turn * across;
                a += n * n.transpose();
                b += n * n.dot(corner);
            }
        }
        let camera = a.try_inverse()? * b;
        let to_camera = turn.transpose();
        let squares = corners
            .iter()
            .zip(&detection.corners)
            .map(|(corner, &[u, v])| {
                let p = to_camera * (corner - camera);
                let seen = self.camera.project(&Vector3::new(-p.y, -p.z, p.x));
                (seen.x - u).powi(2) + (seen.y - v).powi(2)
            });
        // Per image axis, like the tag's own error
        let error = (squares.sum::<f64>() / 8.0).sqrt();
        let pose = self.on_floor(&(transform(&turn, &camera) * cfg.camera_to_robot))?;
        if error > MAX_REPROJECTION_PX {
            return None;
        }
        let xy = single_tag_std_dev(cfg, distance).hypot(HEADING_STD_DEV * distance);
        Some(Solution {
            pose,
            std_devs: [xy, xy, NO_HEADING_STD_DEV],
            tag_ids: vec![single.tag_id],
            distance,
            ambiguous: false,
        })
    }

    /// The robot pose from the tags solved together, and whether it is the mirror solution.
    fn pick_reference(
        &self,
        cfg: &Config,
        together: &CameraPose,
        heading_prior: Option<f64>,
    ) -> Option<(Pose2d, bool)> {
        let mirror = together.alternative.map(|(m, _)| m);
        let robot = |m: Matrix4<f64>| self.on_floor(&(m * cfg.camera_to_robot));
        let first = robot(together.field_to_camera).map(|p| (p, false));
        let second = mirror.and_then(robot).map(|p| (p, true));
        match (first, second) {
            (Some(a), Some(b)) => {
                let prior = heading_prior?;
                let off = |p: Pose2d| wrap(p.theta - prior).abs();
                Some(if off(b.0) < off(a.0) { b } else { a })
            }
            (a, b) => a.or(b),
        }
    }

    /// The robot pose from one tag, if it is clear which of the two solutions is right. Also
    /// how many were plausible, and the outcome.
    fn pick_candidate(
        &self,
        cfg: &Config,
        single: &SingleTagPose,
        heading: Option<f64>,
    ) -> (u8, Option<Pose2d>, &'static str) {
        let Some(field_to_tag) = self.multi.layout().field_to_tag(single.tag_id) else {
            return (0, None, "implausible");
        };
        let (first, second) = single.field_to_camera(field_to_tag);
        let robot = |m: Matrix4<f64>| self.on_floor(&(m * cfg.camera_to_robot));
        let (a, b) = match (robot(first), second.and_then(robot)) {
            (Some(a), Some(b)) => (a, b),
            // With one plausible candidate the heading isn't used, so a wrong robot heading,
            // e.g. after a gyro fault, can't block the measurements that would correct it.
            (None, None) => return (0, None, "implausible"),
            (a, b) => return (1, a.or(b), "used"),
        };
        let Some(heading) = heading else {
            return match self.bench {
                true => (2, Some(a), "used"), // the better fit
                false => (2, None, "amb_noref"),
            };
        };
        let [off_a, off_b] = [a, b].map(|p| wrap(p.theta - heading).abs());
        let clear =
            off_a.min(off_b) <= 20f64.to_radians() && (off_a - off_b).abs() >= 8f64.to_radians();
        if !clear {
            return (2, None, "amb_unclear");
        }
        (2, Some(if off_b < off_a { b } else { a }), "used")
    }

    /// The pose on the floor, if the robot is flat on it and roughly inside the field.
    fn on_floor(&self, m: &Matrix4<f64>) -> Option<Pose2d> {
        let pose = Pose2d::new(m[(0, 3)], m[(1, 3)], m[(1, 0)].atan2(m[(0, 0)]));
        let plausible = m[(2, 3)].abs() <= 0.15
            && m[(2, 2)] >= 10f64.to_radians().cos()
            && pose.x.abs() <= FIELD_LENGTH_M / 2.0 + 0.5
            && pose.y.abs() <= FIELD_WIDTH_M / 2.0 + 0.5;
        (self.bench || plausible).then_some(pose)
    }

    fn std_devs(
        &mut self,
        cfg: &Config,
        together: &CameraPose,
        alternative: bool,
        tags: &[Detection],
    ) -> Option<[f64; 3]> {
        let mut ids = together.tag_ids().to_vec();
        ids.sort_unstable();
        let distance = together.average_tag_distance;
        if let Some(c) = &mut self.cached
            && c.ids == ids
            && c.alternative == alternative
            && c.uses < COV_EVERY
            && (distance - c.distance).abs() <= 0.1 * c.distance
        {
            c.uses += 1;
            return Some(c.std_devs);
        }
        let std_devs = self
            .multi
            .covariance(together, alternative, tags, &self.camera)?
            .transform_by(&cfg.camera_to_robot)
            .to_pose2d()?
            .std_devs()
            .map(|s| s * STD_DEV_INFLATION);
        self.cached = Some(CachedStdDevs {
            ids,
            alternative,
            std_devs,
            uses: 1,
            distance,
        });
        Some(std_devs)
    }
}

/// How far off one tag's position may be, at a distance.
fn single_tag_std_dev(cfg: &Config, d: f64) -> f64 {
    cfg.std_floor_xy_m + cfg.std_per_m_single * d + cfg.std_single_tag_per_m2 * d * d
}

/// The mean of the tags' robot poses, weighted by an error model that grows with distance, so
/// tags fade in and out smoothly instead of toggling.
fn mean(cfg: &Config, used: &[(Pose2d, f64, i32)], ambiguous: bool) -> Solution {
    let weight = |d: f64| 1.0 / single_tag_std_dev(cfg, d).powi(2);
    let total: f64 = used.iter().map(|u| weight(u.1)).sum();
    let avg = |f: fn(&(Pose2d, f64, i32)) -> f64| {
        used.iter().map(|u| weight(u.1) / total * f(u)).sum::<f64>()
    };
    let distance = avg(|u| u.1);
    // Placement errors are independent per tag, so combining tags helps
    let xy = (1.0 / total.sqrt()).max(MIN_XY_STD_DEV);
    let theta = (cfg.std_floor_theta_rad + 0.004 * distance) / (used.len() as f64).sqrt();
    Solution {
        pose: Pose2d::new(
            avg(|u| u.0.x),
            avg(|u| u.0.y),
            avg(|u| u.0.theta.sin()).atan2(avg(|u| u.0.theta.cos())),
        ),
        std_devs: [xy, xy, theta.max(MIN_THETA_STD_DEV)],
        tag_ids: used.iter().map(|u| u.2).collect(),
        distance,
        ambiguous,
    }
}

/// The full-sensor rows a tag covers.
pub fn tag_rows(d: &Detection) -> TagRows {
    let mut r = TagRows {
        tag_id: d.id,
        top: f64::INFINITY,
        bottom: f64::NEG_INFINITY,
        side_px: 0.0,
    };
    for (i, c) in d.corners.iter().enumerate() {
        let next = d.corners[(i + 1) % 4];
        r.top = r.top.min(c[1]);
        r.bottom = r.bottom.max(c[1]);
        r.side_px += (c[0] - next[0]).hypot(c[1] - next[1]) / 4.0;
    }
    r
}
