//! Pose uncertainty, linearized from corner reprojection.
//!
//! Ported from NAPA's covariance.py, whose module docstring and docs/api.md explain the method.
//! A 6x6 covariance is ordered `[x, y, z, rx, ry, rz]`: the error in translation, in the parent
//! frame, then a small rotation about the parent frame's axes, `R_true = exp([r]x) * R`. A flat
//! target's pose can be a weighted set of solutions, since it has two that may fit equally well.

use std::f64::consts::{PI, TAU};

use nalgebra::{Matrix3, Matrix3x6, Matrix4, Matrix6, SMatrix, SVector, Vector2, Vector3, Vector6};

use crate::geometry::{
    OPENCV_FROM_WPILIB, Pose, invert_transform, rotation_from_vector, rotation_of, skew, transform,
    translation_of, vector_from_rotation,
};
use crate::multi::MAX_TAGS;
use crate::{Camera, ippe};

/// Part of each variance added back to the diagonal, which caps every correlation at 1 / 1.1.
const CORRELATION_SLACK: f64 = 0.1;
/// Tempering of the likelihoods that weight a single tag's two solutions.
const LIKELIHOOD_TEMPERING: f64 = 2.0;
/// The same for steps along a multi-tag pose's mirror path, which are re-solved.
const MIRROR_PATH_TEMPERING: f64 = 1.0;
/// Steps from the solved pose (0) to its mirror (1).
const MIRROR_PATH_STEPS: [f64; 7] = [0.0, -0.25, 0.25, 0.5, 0.75, 1.0, 1.25];
const MIRROR_PATH_ITERATIONS: usize = 3;
/// The path is skipped when the mirror is this many standard deviations away and fits this many
/// sigma^2 worse.
const MIRROR_SKIP_SIGMAS: f64 = 30.0;
const MIRROR_SKIP_SSR: f64 = 100.0;

/// Matching field points and pixels, seen by one camera.
#[derive(Clone, Copy)]
pub(crate) struct Target<'a> {
    pub points: &'a [Vector3<f64>],
    pub pixels: &'a [Vector2<f64>],
    pub camera: &'a Camera,
    /// Corner noise per axis, in pixels.
    pub noise: f64,
}

/// The normal equations of the reprojection error at one pose.
#[derive(Clone, Copy)]
struct Fit {
    information: Matrix6<f64>,
    /// J^T (pixels - projected)
    gradient: Vector6<f64>,
    squared_error: f64,
}

impl Target<'_> {
    /// `camera_to_field` maps field points to WPILib camera axes. `None` if a point isn't in
    /// front of the camera, when `strict`.
    fn fit(&self, camera_to_field: &Matrix4<f64>, strict: bool) -> Option<Fit> {
        let (r, t) = (
            rotation_of(camera_to_field),
            translation_of(camera_to_field),
        );
        let mut fit = Fit {
            information: Matrix6::zeros(),
            gradient: Vector6::zeros(),
            squared_error: 0.0,
        };
        for (point, pixel) in self.points.iter().zip(self.pixels) {
            let rotated = r * point;
            let p = OPENCV_FROM_WPILIB * (rotated + t);
            // Also true for NaN.
            if strict && !(p.z > 1e-3 && p.iter().all(|v| v.is_finite())) {
                return None;
            }
            let (projected, jacobian) = self.camera.project_with_jacobian(&p);
            let by_point = jacobian * OPENCV_FROM_WPILIB;
            let residual = pixel - projected;
            for axis in 0..2 {
                let a: Vector3<f64> = by_point.row(axis).transpose();
                // A small rotation w moves a point by w x p, and a . (w x p) = (p x a) . w.
                let b = rotated.cross(&a);
                let row = Vector6::new(a.x, a.y, a.z, b.x, b.y, b.z);
                fit.information.ger(1.0, &row, &row, 1.0);
                fit.gradient += row * residual[axis];
            }
            fit.squared_error += residual.norm_squared();
        }
        (!strict || fit.squared_error.is_finite()).then_some(fit)
    }

    /// `noise^2 * information^-1`, or `None` if the corners don't constrain all six degrees of
    /// freedom.
    fn covariance(&self, fit: &Fit) -> Option<Matrix6<f64>> {
        if !fit.information.iter().all(|v| v.is_finite()) {
            return None;
        }
        let eigen = fit.information.symmetric_eigen();
        if !(eigen.eigenvalues.min() > 1e-12 * eigen.eigenvalues.max()) {
            return None;
        }
        let v = eigen.eigenvectors;
        let scale = eigen.eigenvalues.map(|e| self.noise * self.noise / e);
        Some(v * Matrix6::from_diagonal(&scale) * v.transpose())
    }

    /// Weights `exp(-SSR / (2 T sigma^2))`, not normalized, for each squared error.
    fn likelihood(&self, squared_error: f64, lowest: f64, tempering: f64) -> f64 {
        (-(squared_error - lowest) / (2.0 * tempering * self.noise * self.noise)).exp()
    }
}

#[derive(Clone, Copy, Debug)]
struct Component {
    transform: Matrix4<f64>,
    covariance: Matrix6<f64>,
    weight: f64,
}

/// A rigid transform and the covariance of its error.
///
/// It may carry several weighted solutions. Every operation moves each one exactly, so the
/// spread between them isn't linearized.
#[derive(Clone, Copy, Debug)]
pub struct PoseWithCovariance {
    /// The first is the pose itself.
    components: [Component; MIRROR_PATH_STEPS.len()],
    len: usize,
}

/// A pose on the floor, and the covariance of (x, y, yaw) in meters and radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose2dWithCovariance {
    pub x: f64,
    pub y: f64,
    /// Counterclockwise.
    pub yaw: f64,
    pub covariance: Matrix3<f64>,
}

impl Pose2dWithCovariance {
    /// Standard deviations of (x, y, yaw), along the parent frame's axes.
    pub fn std_devs(&self) -> [f64; 3] {
        [0, 1, 2].map(|i| self.covariance[(i, i)].max(0.0).sqrt())
    }
}

impl PoseWithCovariance {
    fn single(transform: Matrix4<f64>, covariance: Matrix6<f64>) -> Self {
        let mut out = Self::empty();
        out.push(transform, covariance, 1.0);
        out
    }

    fn empty() -> Self {
        let none = Component {
            transform: Matrix4::identity(),
            covariance: Matrix6::zeros(),
            weight: 0.0,
        };
        Self {
            components: [none; MIRROR_PATH_STEPS.len()],
            len: 0,
        }
    }

    fn push(&mut self, transform: Matrix4<f64>, covariance: Matrix6<f64>, weight: f64) {
        self.components[self.len] = Component {
            transform,
            covariance,
            weight,
        };
        self.len += 1;
    }

    fn normalized(mut self) -> Self {
        let total: f64 = self.items().iter().map(|c| c.weight).sum();
        self.components[..self.len]
            .iter_mut()
            .for_each(|c| c.weight /= total);
        self
    }

    fn items(&self) -> &[Component] {
        &self.components[..self.len]
    }

    pub fn transform(&self) -> &Matrix4<f64> {
        &self.components[0].transform
    }

    /// The solutions' second moment about [`transform`](Self::transform), with every
    /// correlation capped at 1 / 1.1.
    pub fn covariance(&self) -> Matrix6<f64> {
        let mut out = Matrix6::zeros();
        for c in self.items() {
            let offset = pose_difference(self.transform(), &c.transform);
            out += (c.covariance + offset * offset.transpose()) * c.weight;
        }
        out.set_diagonal(&(out.diagonal() * (1.0 + CORRELATION_SLACK)));
        out
    }

    fn map(
        mut self,
        f: impl Fn(&Matrix4<f64>) -> Matrix4<f64>,
        jacobian: impl Fn(&Matrix4<f64>) -> Matrix6<f64>,
    ) -> Self {
        for c in &mut self.components[..self.len] {
            let j = jacobian(&c.transform);
            c.covariance = symmetrized(j * c.covariance * j.transpose());
            c.transform = f(&c.transform);
        }
        self
    }

    /// The parent's pose in the child frame.
    pub fn inverse(&self) -> Self {
        self.map(invert_transform, |pose| {
            let rt = rotation_of(pose).transpose();
            blocks(&-rt, &(-rt * skew(&translation_of(pose))), &-rt)
        })
    }

    /// The pose of a frame rigidly attached to the child, `self * offset`, with `offset` exact.
    /// `field_to_camera.transform_by(camera_to_robot)` is the robot's pose.
    pub fn transform_by(&self, offset: &Matrix4<f64>) -> Self {
        self.map(
            |pose| pose * offset,
            |pose| {
                let arm = rotation_of(pose) * translation_of(offset);
                blocks(&Matrix3::identity(), &-skew(&arm), &Matrix3::identity())
            },
        )
    }

    /// The pose on the parent's X/Y plane. `None` if the child's +X axis points straight up or
    /// down, where yaw is undefined.
    pub fn to_pose2d(&self) -> Option<Pose2dWithCovariance> {
        let (value, _) = planar(self.transform())?;
        let mut covariance = Matrix3::zeros();
        for c in self.items() {
            let (v, j) = planar(&c.transform)?;
            let mut offset = v - value;
            offset.z = (offset.z + PI).rem_euclid(TAU) - PI;
            let own = j * c.covariance * j.transpose();
            let own = (own + own.transpose()) / 2.0;
            covariance += (own + offset * offset.transpose()) * c.weight;
        }
        covariance.set_diagonal(&(covariance.diagonal() * (1.0 + CORRELATION_SLACK)));
        Some(Pose2dWithCovariance {
            x: value.x,
            y: value.y,
            yaw: value.z,
            covariance,
        })
    }
}

fn symmetrized(m: Matrix6<f64>) -> Matrix6<f64> {
    (m + m.transpose()) / 2.0
}

/// `[a b; 0 d]`
fn blocks(a: &Matrix3<f64>, b: &Matrix3<f64>, d: &Matrix3<f64>) -> Matrix6<f64> {
    let mut m = Matrix6::zeros();
    m.fixed_view_mut::<3, 3>(0, 0).copy_from(a);
    m.fixed_view_mut::<3, 3>(0, 3).copy_from(b);
    m.fixed_view_mut::<3, 3>(3, 3).copy_from(d);
    m
}

/// (x, y, yaw) of a pose, and its Jacobian with respect to the pose's error.
fn planar(m: &Matrix4<f64>) -> Option<(Vector3<f64>, Matrix3x6<f64>)> {
    let heading = Vector3::new(m[(0, 0)], m[(1, 0)], m[(2, 0)]);
    let flat = heading.x * heading.x + heading.y * heading.y;
    if flat < 1e-12 {
        return None;
    }
    let mut j = Matrix3x6::zeros();
    j[(0, 0)] = 1.0;
    j[(1, 1)] = 1.0;
    j[(2, 3)] = -heading.x * heading.z / flat;
    j[(2, 4)] = -heading.y * heading.z / flat;
    j[(2, 5)] = 1.0;
    Some((
        Vector3::new(m[(0, 3)], m[(1, 3)], heading.y.atan2(heading.x)),
        j,
    ))
}

/// `other`'s offset from `pose` in the covariance's convention.
fn pose_difference(pose: &Matrix4<f64>, other: &Matrix4<f64>) -> Vector6<f64> {
    let t = translation_of(other) - translation_of(pose);
    let r = vector_from_rotation(&(rotation_of(other) * rotation_of(pose).transpose()));
    Vector6::new(t.x, t.y, t.z, r.x, r.y, r.z)
}

/// The camera's pose from one tag, covering the tag's other solution too.
pub(crate) fn one_tag(
    target: &Target<'_>,
    field_to_camera: &Matrix4<f64>,
    other: &Matrix4<f64>,
) -> Option<PoseWithCovariance> {
    let poses = [field_to_camera, other].map(invert_transform);
    let fits = [target.fit(&poses[0], false)?, target.fit(&poses[1], false)?];
    let lowest = fits[0].squared_error.min(fits[1].squared_error);
    let mut out = PoseWithCovariance::empty();
    for (pose, fit) in poses.iter().zip(&fits) {
        let weight = target.likelihood(fit.squared_error, lowest, LIKELIHOOD_TEMPERING);
        out.push(*pose, target.covariance(fit)?, weight);
    }
    Some(out.normalized().inverse())
}

/// The mirror of a multi-tag pose whose tags lie nearly in one plane, as `camera_to_field`.
/// `None` when depth across the tags rules a mirror out.
///
/// Only a rough guide to where it lies, from the points flattened onto their plane.
/// `points` are in OpenCV axes, and `rays` are where they were seen.
pub(crate) fn planar_mirror(
    points: &[Vector3<f64>],
    rays: &[Vector2<f64>],
    camera_to_field: &Matrix4<f64>,
) -> Option<Matrix4<f64>> {
    let centroid = points.iter().sum::<Vector3<f64>>() / points.len() as f64;
    let mut scatter: Matrix3<f64> = Matrix3::zeros();
    for p in points {
        let d = p - centroid;
        scatter += d * d.transpose();
    }
    let eigen = scatter.symmetric_eigen();
    let mut order = [0, 1, 2];
    order.sort_by(|&a, &b| eigen.eigenvalues[b].total_cmp(&eigen.eigenvalues[a]));
    // The scatter's eigenvalues are the squares of the points' singular values.
    let [largest, _, smallest] = order.map(|i| eigen.eigenvalues[i].max(0.0));
    if smallest > 0.25 * 0.25 * largest {
        return None;
    }
    let axis = |i: usize| -> Vector3<f64> { eigen.eigenvectors.column(order[i]).into_owned() };
    let (x, y) = (axis(0), axis(1));
    let plane = Matrix3::from_columns(&[x, y, x.cross(&y)]).transpose();
    let mut flat = [Vector2::zeros(); 4 * MAX_TAGS];
    let flat = flat.get_mut(..points.len())?;
    for (f, p) in flat.iter_mut().zip(points) {
        *f = (plane * (p - centroid)).xy();
    }

    let c = OPENCV_FROM_WPILIB;
    let solved = c * rotation_of(camera_to_field) * c.transpose();
    let mut best: Option<(f64, Pose)> = None;
    for pose in ippe::solve_planar(flat, rays)? {
        let rotation = pose.rotation * plane;
        let pose = Pose {
            rotation,
            translation: pose.translation - rotation * centroid,
        };
        if !pose.is_finite() || !points.iter().all(|p| pose.apply(p).z > 0.0) {
            continue;
        }
        let cosine = ((rotation * solved.transpose()).trace() - 1.0) / 2.0;
        let angle = cosine.clamp(-1.0, 1.0).acos();
        if best.as_ref().is_none_or(|(a, _)| angle > *a) {
            best = Some((angle, pose));
        }
    }
    best.map(|(_, pose)| pose.to_wpilib())
}

/// A pose (as `camera_to_field`) whose covariance follows the error surface toward its mirror.
///
/// Steps along the rotation between them, re-solving the other five degrees of freedom at each
/// step, and weights each step by how well it fits.
pub(crate) fn toward_mirror(
    target: &Target<'_>,
    start: &Matrix4<f64>,
    mirror: Option<&Matrix4<f64>>,
) -> Option<PoseWithCovariance> {
    let start_fit = target.fit(start, false)?;
    let linear = target.covariance(&start_fit)?;
    let alone = PoseWithCovariance::single(*start, linear);
    let Some(mirror) = mirror else {
        return Some(alone);
    };
    let direction = pose_difference(start, mirror);
    let (shift, turn) = split(&direction);
    let angle = turn.norm();
    if angle < 1e-9 {
        return Some(alone);
    }
    let axis = turn / angle;
    let variance = axis.dot(&(linear.fixed_view::<3, 3>(3, 3) * axis));
    let worse = target.fit(mirror, false)?.squared_error - start_fit.squared_error;
    if angle > MIRROR_SKIP_SIGMAS * variance.sqrt()
        && worse > MIRROR_SKIP_SSR * target.noise * target.noise
    {
        return Some(alone);
    }

    // Free directions: translation, and rotation about the axes perpendicular to the path's.
    let (u, v) = perpendiculars(&axis);
    let mut free = SMatrix::<f64, 6, 5>::zeros();
    free.fixed_view_mut::<3, 3>(0, 0).fill_with_identity();
    free.fixed_view_mut::<3, 1>(3, 3).copy_from(&u);
    free.fixed_view_mut::<3, 1>(3, 4).copy_from(&v);

    let mut steps: [Option<(Matrix4<f64>, Fit)>; MIRROR_PATH_STEPS.len()] =
        [None; MIRROR_PATH_STEPS.len()];
    for (slot, step) in steps.iter_mut().zip(MIRROR_PATH_STEPS) {
        let pose = perturbed(start, &(shift * step), &(turn * step));
        *slot = target.fit(&pose, true).map(|fit| (pose, fit));
    }
    if steps[0].is_none() {
        return Some(alone);
    }
    for (pose, fit) in steps.iter_mut().skip(1).flatten() {
        for _ in 0..MIRROR_PATH_ITERATIONS {
            if !improve(target, &free, pose, fit) {
                break;
            }
        }
    }

    let lowest = steps
        .iter()
        .flatten()
        .map(|(_, f)| f.squared_error)
        .fold(f64::MAX, f64::min);
    let mut out = PoseWithCovariance::empty();
    for (i, (pose, fit)) in steps.iter().flatten().enumerate() {
        let weight = target.likelihood(fit.squared_error, lowest, MIRROR_PATH_TEMPERING);
        match target.covariance(fit) {
            Some(covariance) => out.push(*pose, covariance, weight),
            None if i == 0 => return None,
            None => {}
        }
    }
    Some(out.normalized())
}

/// One damped Gauss-Newton step in the free directions. False if it doesn't lower the error.
fn improve(
    target: &Target<'_>,
    free: &SMatrix<f64, 6, 5>,
    pose: &mut Matrix4<f64>,
    fit: &mut Fit,
) -> bool {
    let normal = free.transpose() * fit.information * free;
    let damping = 1e-9 * normal.trace() / 5.0 + 1e-12;
    let damped = normal + SMatrix::<f64, 5, 5>::identity() * damping;
    let rhs: SVector<f64, 5> = free.transpose() * fit.gradient;
    let Some(update) = damped.lu().solve(&rhs) else {
        return false;
    };
    let (shift, turn) = split(&(free * update));
    for scale in [1.0, 0.5, 0.25] {
        let candidate = perturbed(pose, &(shift * scale), &(turn * scale));
        if let Some(better) = target
            .fit(&candidate, true)
            .filter(|f| f.squared_error < fit.squared_error)
        {
            (*pose, *fit) = (candidate, better);
            return true;
        }
    }
    false
}

fn perturbed(pose: &Matrix4<f64>, shift: &Vector3<f64>, turn: &Vector3<f64>) -> Matrix4<f64> {
    transform(
        &(rotation_from_vector(turn) * rotation_of(pose)),
        &(translation_of(pose) + shift),
    )
}

fn split(v: &Vector6<f64>) -> (Vector3<f64>, Vector3<f64>) {
    (
        v.fixed_rows::<3>(0).into_owned(),
        v.fixed_rows::<3>(3).into_owned(),
    )
}

/// Two unit vectors that complete `axis` to an orthonormal basis.
fn perpendiculars(axis: &Vector3<f64>) -> (Vector3<f64>, Vector3<f64>) {
    let mut other = Vector3::zeros();
    other[axis.iamin()] = 1.0;
    let u = axis.cross(&other).normalize();
    (u, axis.cross(&u))
}
