//! The camera's pose from all visible tags together.
//!
//! Ported from Lodestone's `_LeanMulti` and the parts of NAPA's `CameraPoseSolver` it falls back
//! to.

use nalgebra::{Matrix4, Vector2, Vector3};

use crate::covariance::{self, PoseWithCovariance};
use crate::geometry::{OPENCV_FROM_WPILIB, Pose, invert_transform, translation_of};
use crate::{Camera, Detection, SingleTagPose, TagLayout, sqpnp};

/// Tags used per solve. More than fit in one frame.
pub(crate) const MAX_TAGS: usize = 32;
const MAX_OUTLIERS: usize = 8;
/// Tag pairs tried when looking for an outlier: every pair of up to 6 tags.
const MAX_PAIRS: usize = 15;
/// Assumed corner noise per axis, in pixels, for covariances (NAPA's default).
const CORNER_NOISE_PX: f64 = 1.0;

/// The camera's pose in the field, in WPILib axes.
#[derive(Clone, Copy, Debug)]
pub struct CameraPose {
    ids: [i32; MAX_TAGS],
    id_count: usize,
    pub field_to_camera: Matrix4<f64>,
    /// The mirror solution and its error, when only one tag could be used.
    pub alternative: Option<(Matrix4<f64>, f64)>,
    /// RMS corner distance in pixels. With one tag, per image axis as in [`SingleTagPose`].
    pub error: f64,
    /// Mean distance from the camera to the tags used, in meters.
    pub average_tag_distance: f64,
}

impl CameraPose {
    /// The tags used, in detection order.
    pub fn tag_ids(&self) -> &[i32] {
        &self.ids[..self.id_count]
    }
}

/// Solves all tags together, dropping tags that disagree. Reuses its buffers between frames.
#[derive(Debug)]
pub struct MultiTagSolver {
    layout: TagLayout,
    max_error: f64,
    /// Indices into the detections.
    active: Vec<usize>,
    /// Corners of the tags in `active`, 4 per tag, in the order the detector reports them.
    corners: Corners,
    subset: Corners,
}

/// Matching corners, in the field and in the image.
#[derive(Clone, Debug, Default)]
struct Corners {
    /// In the field frame.
    field: Vec<Vector3<f64>>,
    /// The field frame turned to OpenCV axes.
    points: Vec<Vector3<f64>>,
    pixels: Vec<Vector2<f64>>,
    rays: Vec<Vector2<f64>>,
}

impl Corners {
    fn clear(&mut self) {
        self.field.clear();
        self.points.clear();
        self.pixels.clear();
        self.rays.clear();
    }

    fn push_from(&mut self, other: &Self, i: usize) {
        self.field.push(other.field[i]);
        self.points.push(other.points[i]);
        self.pixels.push(other.pixels[i]);
        self.rays.push(other.rays[i]);
    }

    /// The best pose with every point in front of the camera.
    fn solve(&self, camera: &Camera) -> Option<Pose> {
        let mut best: Option<(f64, Pose)> = None;
        for pose in sqpnp::solve(&self.points, &self.rays)?.poses() {
            let error = self.squared_distances(&pose, camera).sum::<f64>();
            let in_front = self.points.iter().all(|p| pose.apply(p).z > 0.0);
            let better = best.as_ref().is_none_or(|(e, _)| error < *e);
            if pose.is_finite() && error.is_finite() && in_front && better {
                best = Some((error, pose));
            }
        }
        best.map(|(_, pose)| pose)
    }

    fn squared_distances(&self, pose: &Pose, camera: &Camera) -> impl Iterator<Item = f64> {
        self.points
            .iter()
            .zip(&self.pixels)
            .map(move |(p, pixel)| (camera.project(&pose.apply(p)) - pixel).norm_squared())
    }

    /// Overall RMS corner distance, and the worst tag's with its position.
    fn residuals(&self, pose: &Pose, camera: &Camera) -> Residuals {
        let mut out = Residuals {
            overall: 0.0,
            worst: f64::NEG_INFINITY,
            worst_tag: 0,
        };
        let (mut sum, mut tag_sum) = (0.0, 0.0);
        for (i, d) in self.squared_distances(pose, camera).enumerate() {
            tag_sum += d;
            if i % 4 == 3 {
                let rms = (tag_sum / 4.0).sqrt();
                if rms > out.worst {
                    (out.worst, out.worst_tag) = (rms, i / 4);
                }
                sum += tag_sum;
                tag_sum = 0.0;
            }
        }
        out.overall = (sum / self.points.len() as f64).sqrt();
        out
    }
}

#[derive(Clone, Copy)]
struct Residuals {
    overall: f64,
    worst: f64,
    worst_tag: usize,
}

impl MultiTagSolver {
    /// Poses, and tags within them, that fit worse than `max_error` pixels are refused;
    /// Lodestone uses 5.
    pub fn new(layout: TagLayout, max_error: f64) -> Self {
        Self {
            layout,
            max_error,
            active: Vec::with_capacity(MAX_TAGS),
            corners: Corners::default(),
            subset: Corners::default(),
        }
    }

    pub fn layout(&self) -> &TagLayout {
        &self.layout
    }

    /// The camera's pose from every detection that is in the layout, using the first of any
    /// repeated ID. If only one is, `singles` must hold its pose, and the result has both of
    /// its solutions.
    pub fn solve(
        &mut self,
        detections: &[Detection],
        singles: &[SingleTagPose],
        camera: &Camera,
    ) -> Option<CameraPose> {
        self.active.clear();
        for (i, d) in detections.iter().enumerate() {
            let usable = self.layout.contains(d.id)
                && d.corners.as_flattened().iter().all(|v| v.is_finite())
                && !self.active.iter().any(|&j| detections[j].id == d.id);
            if usable && self.active.len() < MAX_TAGS {
                self.active.push(i);
            }
        }
        if let [only] = self.active[..] {
            return self.solve_one(detections[only].id, singles);
        }
        for outliers in 0..=MAX_OUTLIERS {
            if self.active.len() < 2 {
                return None;
            }
            self.gather(detections, camera);
            let limit = self.max_error;
            let within = |r: &Residuals| r.worst <= limit && r.overall <= limit;
            let mut fit = self
                .corners
                .solve(camera)
                .map(|p| (p, self.corners.residuals(&p, camera)));
            if !fit.as_ref().is_some_and(|(_, r)| within(r)) {
                let consensus = self.consensus(camera);
                fit = consensus
                    .map(|p| (p, self.corners.residuals(&p, camera)))
                    .or(fit);
            }
            let (pose, residuals) = fit?;
            if within(&residuals) {
                return Some(self.finish(&pose, residuals.overall, detections));
            }
            if self.active.len() <= 2 || outliers == MAX_OUTLIERS {
                return None;
            }
            self.active.remove(residuals.worst_tag);
        }
        None
    }

    fn gather(&mut self, detections: &[Detection], camera: &Camera) {
        self.corners.clear();
        for &i in &self.active {
            let d = &detections[i];
            let Some(tag) = self.layout.get(d.id) else {
                continue;
            };
            for (field, pixel) in tag.corners.iter().zip(&d.corners) {
                self.corners.field.push(*field);
                self.corners.points.push(OPENCV_FROM_WPILIB * field);
                self.corners.pixels.push(Vector2::from(*pixel));
                self.corners
                    .rays
                    .push(Vector2::from(camera.undistort(*pixel)));
            }
        }
    }

    fn solve_one(&self, id: i32, singles: &[SingleTagPose]) -> Option<CameraPose> {
        let single = singles.iter().rev().find(|s| s.tag_id == id)?;
        let (_, alternative_error) = single.alternative?;
        if single.error > self.max_error || alternative_error > self.max_error {
            return None;
        }
        let (first, second) = single.field_to_camera(self.layout.field_to_tag(id)?);
        let mut ids = [0; MAX_TAGS];
        ids[0] = id;
        Some(CameraPose {
            ids,
            id_count: 1,
            field_to_camera: first,
            alternative: second.map(|pose| (pose, alternative_error)),
            error: single.error,
            average_tag_distance: single.distance,
        })
    }

    fn finish(&self, pose: &Pose, error: f64, detections: &[Detection]) -> CameraPose {
        let field_to_camera = invert_transform(&pose.to_wpilib());
        let camera = translation_of(&field_to_camera);
        let mut ids = [0; MAX_TAGS];
        let mut distance = 0.0;
        for (slot, &i) in ids.iter_mut().zip(&self.active) {
            *slot = detections[i].id;
            distance += self
                .layout
                .get(*slot)
                .map_or(0.0, |t| (t.position - camera).norm());
        }
        CameraPose {
            ids,
            id_count: self.active.len(),
            field_to_camera,
            alternative: None,
            error,
            average_tag_distance: distance / self.active.len() as f64,
        }
    }

    /// A pose that most tags agree on, for finding the tag that doesn't fit.
    ///
    /// NAPA uses OpenCV's EPnP RANSAC over single corners here. Bad corners come a tag at a
    /// time, so this solves pairs of tags instead and refits to the inliers of the best pair.
    fn consensus(&mut self, camera: &Camera) -> Option<Pose> {
        let tags = self.active.len();
        if tags < 3 {
            return None;
        }
        let limit = self.max_error * self.max_error;
        let pairs = tags * (tags - 1) / 2;
        let step = pairs.div_ceil(MAX_PAIRS);
        let mut best: Option<(usize, f64, Pose)> = None;
        let all = (0..tags).flat_map(|a| (a + 1..tags).map(move |b| (a, b)));
        for (a, b) in all.step_by(step) {
            self.subset.clear();
            for i in (4 * a..4 * a + 4).chain(4 * b..4 * b + 4) {
                self.subset.push_from(&self.corners, i);
            }
            let Some(pose) = self.subset.solve(camera) else {
                continue;
            };
            let (mut count, mut sum) = (0, 0.0);
            for d in self
                .corners
                .squared_distances(&pose, camera)
                .filter(|d| *d <= limit)
            {
                count += 1;
                sum += d;
            }
            if best
                .as_ref()
                .is_none_or(|(c, s, _)| count > *c || (count == *c && sum < *s))
            {
                best = Some((count, sum, pose));
            }
        }
        let (_, _, pose) = best?;
        self.subset.clear();
        let mut agreeing = 0;
        for tag in 0..tags {
            let before = self.subset.points.len();
            for i in 4 * tag..4 * tag + 4 {
                let pixel = camera.project(&pose.apply(&self.corners.points[i]));
                if (pixel - self.corners.pixels[i]).norm_squared() <= limit {
                    self.subset.push_from(&self.corners, i);
                }
            }
            agreeing += usize::from(self.subset.points.len() - before >= 3);
        }
        if agreeing < 2 {
            return None;
        }
        let pose = self.subset.solve(camera)?;
        self.corners
            .points
            .iter()
            .all(|p| pose.apply(p).z > 0.0)
            .then_some(pose)
    }

    /// The covariance of a pose [`solve`](Self::solve) returned, for 1 px of corner noise.
    /// `detections` and `camera` must be the ones it was solved from. `alternative` asks for the
    /// mirror solution of a one-tag pose. `None` if the corners don't constrain the pose.
    ///
    /// Slower than the solve, and changes slowly: the pipeline caches it over several frames.
    pub fn covariance(
        &mut self,
        pose: &CameraPose,
        alternative: bool,
        detections: &[Detection],
        camera: &Camera,
    ) -> Option<PoseWithCovariance> {
        self.active.clear();
        for id in pose.tag_ids() {
            self.active
                .push(detections.iter().position(|d| d.id == *id)?);
        }
        self.gather(detections, camera);
        let Corners {
            field,
            points,
            pixels,
            rays,
        } = &self.corners;
        let target = covariance::Target {
            points: field,
            pixels,
            camera,
            noise: CORNER_NOISE_PX,
        };
        if pose.id_count == 1 {
            let (mirror, _) = pose.alternative?;
            let (this, other) = match alternative {
                false => (pose.field_to_camera, mirror),
                true => (mirror, pose.field_to_camera),
            };
            return covariance::one_tag(&target, &this, &other);
        }
        if alternative {
            return None;
        }
        let camera_to_field = invert_transform(&pose.field_to_camera);
        let mirror = covariance::planar_mirror(points, rays, &camera_to_field);
        covariance::toward_mirror(&target, &camera_to_field, mirror.as_ref())
            .map(|pose| pose.inverse())
    }
}
