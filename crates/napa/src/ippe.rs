//! Infinitesimal Plane-based Pose Estimation: the two poses of a planar target.
//!
//! Ported from OpenCV 5.0.0's `SOLVEPNP_IPPE_SQUARE` and `SOLVEPNP_IPPE`; see
//! `licenses/opencv/IPPE`. Method: T. Collins and A. Bartoli, "Infinitesimal Plane-Based Pose
//! Estimation", IJCV 2014.
//!
//! Two deliberate differences. OpenCV takes the square root of `1 - |column|^2`, which rounding
//! can make negative when the target is tilted about exactly one of its axes (or not at all), and
//! then returns NaN; here it is clamped at zero. And rotations stay matrices, instead of passing
//! through a rotation vector whose `acos` loses precision near a head-on view (a half turn).

use nalgebra::{Matrix2, Matrix3, Matrix3x2, Vector2, Vector3};

use crate::geometry::Pose;

const EPSILON: f64 = f32::EPSILON as f64;

/// Both poses of a square of side `2 * half` centered on the origin, from the undistorted rays of
/// its corners (-,+), (+,+), (+,-), (-,-). `None` if the corners are degenerate.
pub(crate) fn solve_square(rays: &[Vector2<f64>; 4], half: f64) -> Option<[Pose; 2]> {
    let corners = [[-half, half], [half, half], [half, -half], [-half, -half]];
    let h = homography_from_square(rays, half)?;
    solve_canonical(&h, || {
        corners
            .iter()
            .map(|c| Vector2::from(*c))
            .zip(rays.iter().copied())
    })
}

/// Both poses of a planar target with 4 or more points at z = 0.
pub(crate) fn solve_planar(points: &[Vector2<f64>], rays: &[Vector2<f64>]) -> Option<[Pose; 2]> {
    let mean = points.iter().sum::<Vector2<f64>>() / points.len() as f64;
    let pairs = || points.iter().map(|p| p - mean).zip(rays.iter().copied());
    let h = homography(pairs, points.len())?;
    let mut poses = solve_canonical(&h, pairs)?;
    for pose in &mut poses {
        pose.translation -= pose.rotation.fixed_columns::<2>(0) * mean;
    }
    Some(poses)
}

fn solve_canonical<I>(h: &Matrix3<f64>, pairs: impl Fn() -> I) -> Option<[Pose; 2]>
where
    I: Iterator<Item = (Vector2<f64>, Vector2<f64>)>,
{
    // The homography's Jacobian at the target's center, and the center's ray.
    let (p, q) = (h[(0, 2)], h[(1, 2)]);
    let j = Matrix2::new(
        h[(0, 0)] - h[(2, 0)] * p,
        h[(0, 1)] - h[(2, 1)] * p,
        h[(1, 0)] - h[(2, 0)] * q,
        h[(1, 1)] - h[(2, 1)] * q,
    );
    Some(rotations(&j, p, q)?.map(|rotation| Pose {
        rotation,
        translation: translation(&rotation, pairs()),
    }))
}

/// The two rotations whose projection has Jacobian `j` at the ray (p, q).
fn rotations(j: &Matrix2<f64>, p: f64, q: f64) -> Option<[Matrix3<f64>; 2]> {
    let rv = z_axis_to(&Vector3::new(p, q, 1.0));
    let b = Matrix2::new(
        rv[(0, 0)] - p * rv[(2, 0)],
        rv[(0, 1)] - p * rv[(2, 1)],
        rv[(1, 0)] - q * rv[(2, 0)],
        rv[(1, 1)] - q * rv[(2, 1)],
    );
    let inv = 1.0 / (b[(0, 0)] * b[(1, 1)] - b[(0, 1)] * b[(1, 0)]);
    let b_inv = Matrix2::new(b[(1, 1)], -b[(0, 1)], -b[(1, 0)], b[(0, 0)]) * inv;
    let a = b_inv * j;

    // Dividing by the largest singular value gives the top-left block of a rotation.
    let aat = a * a.transpose();
    let spread = aat[(0, 0)] - aat[(1, 1)];
    let gamma =
        (0.5 * (aat.trace() + (spread * spread + 4.0 * aat[(0, 1)] * aat[(0, 1)]).sqrt())).sqrt();
    // Also true for NaN.
    if !(gamma >= EPSILON) {
        return None;
    }
    let r = a / gamma;
    let (c0, c1) = (r.column(0), r.column(1));
    let b0 = (1.0 - c0.norm_squared()).max(0.0).sqrt();
    let mut b1 = (1.0 - c1.norm_squared()).max(0.0).sqrt();
    if c0.dot(&c1) > 0.0 {
        b1 = -b1;
    }
    let rotation = |b0: f64, b1: f64| {
        let x = Vector3::new(c0[0], c0[1], b0);
        let y = Vector3::new(c1[0], c1[1], b1);
        rv * Matrix3::from_columns(&[x, y, x.cross(&y)])
    };
    Some([rotation(b0, b1), rotation(-b0, -b1)])
}

/// The smallest rotation taking the z axis to the direction of `v`. `v.z` must be positive.
fn z_axis_to(v: &Vector3<f64>) -> Matrix3<f64> {
    let a = v / v.norm();
    let d = 1.0 / (1.0 + a.z);
    let xy = -a.x * a.y * d;
    Matrix3::new(
        1.0 - a.x * a.x * d,
        xy,
        a.x,
        xy,
        1.0 - a.y * a.y * d,
        a.y,
        -a.x,
        -a.y,
        1.0 - (a.x * a.x + a.y * a.y) * d,
    )
}

/// The least-squares translation for a rotation, from the normal equations.
fn translation(
    r: &Matrix3<f64>,
    pairs: impl Iterator<Item = (Vector2<f64>, Vector2<f64>)>,
) -> Vector3<f64> {
    let (mut n, mut a02, mut a12, mut a22) = (0.0, 0.0, 0.0, 0.0);
    let mut b = Vector3::zeros();
    for (point, ray) in pairs {
        let q = r.fixed_columns::<2>(0) * point;
        let (x, y) = (-ray.x, -ray.y);
        n += 1.0;
        a02 += x;
        a12 += y;
        a22 += x * x + y * y;
        let (bx, by) = (-x * q.z - q.x, -y * q.z - q.y);
        b += Vector3::new(bx, by, x * bx + y * by);
    }
    let det_inv = 1.0 / (n * n * a22 - n * a12 * a12 - n * a02 * a02);
    let s = Matrix3::new(
        n * a22 - a12 * a12,
        a02 * a12,
        -a02 * n,
        a12 * a02,
        n * a22 - a02 * a02,
        -n * a12,
        -n * a02,
        -n * a12,
        n * n,
    );
    s * b * det_inv
}

/// The homography from the square's corners to their rays, in closed form.
fn homography_from_square(rays: &[Vector2<f64>; 4], half: f64) -> Option<Matrix3<f64>> {
    let [[x1, y1], [x2, y2], [x3, y3], [x4, y4]] = rays.map(|p| [-p.x, -p.y]);
    let det =
        half * (x1 * y2 - x2 * y1 - x1 * y4 + x2 * y3 - x3 * y2 + x4 * y1 + x3 * y4 - x4 * y3);
    // Also true for NaN.
    if !(det.abs() >= 1e-9) {
        return None;
    }
    let s = -1.0 / det;
    Some(Matrix3::new(
        s * (x1 * x3 * y2 - x2 * x3 * y1 - x1 * x4 * y2 + x2 * x4 * y1 - x1 * x3 * y4
            + x1 * x4 * y3
            + x2 * x3 * y4
            - x2 * x4 * y3),
        s * (x1 * x2 * y3 - x1 * x3 * y2 - x1 * x2 * y4 + x2 * x4 * y1 + x1 * x3 * y4
            - x3 * x4 * y1
            - x2 * x4 * y3
            + x3 * x4 * y2),
        s * half
            * (x1 * x2 * y3 - x2 * x3 * y1 - x1 * x2 * y4 + x1 * x4 * y2 - x1 * x4 * y3
                + x3 * x4 * y1
                + x2 * x3 * y4
                - x3 * x4 * y2),
        s * (x1 * y2 * y3 - x2 * y1 * y3 - x1 * y2 * y4 + x2 * y1 * y4 - x3 * y1 * y4
            + x4 * y1 * y3
            + x3 * y2 * y4
            - x4 * y2 * y3),
        s * (x2 * y1 * y3 - x3 * y1 * y2 - x1 * y2 * y4 + x4 * y1 * y2 + x1 * y3 * y4
            - x4 * y1 * y3
            - x2 * y3 * y4
            + x3 * y2 * y4),
        s * half
            * (x1 * y2 * y3 - x3 * y1 * y2 - x2 * y1 * y4 + x4 * y1 * y2 - x1 * y3 * y4
                + x3 * y1 * y4
                + x2 * y3 * y4
                - x4 * y2 * y3),
        -s * (x1 * y3 - x3 * y1 - x1 * y4 - x2 * y3 + x3 * y2 + x4 * y1 + x2 * y4 - x4 * y2),
        s * (x1 * y2 - x2 * y1 - x1 * y3 + x3 * y1 + x2 * y4 - x4 * y2 - x3 * y4 + x4 * y3),
        1.0,
    ))
}

/// Harker and O'Leary's least-squares homography between `n` pairs, scaled to `h22 = 1`.
fn homography<I>(pairs: impl Fn() -> I, n: usize) -> Option<Matrix3<f64>>
where
    I: Iterator<Item = (Vector2<f64>, Vector2<f64>)>,
{
    let count = n as f64;
    let (mut ma, mut mb) = (Vector2::zeros(), Vector2::zeros());
    for (a, b) in pairs() {
        ma += a;
        mb += b;
    }
    (ma, mb) = (ma / count, mb / count);
    let (mut ka, mut kb) = (0.0, 0.0);
    for (a, b) in pairs() {
        ka += (a - ma).norm_squared();
        kb += (b - mb).norm_squared();
    }
    let (sa, sb) = ((2.0 * count / ka).sqrt(), (2.0 * count / kb).sqrt());
    let normalized = || pairs().map(|(a, b)| ((a - ma) * sa, (b - mb) * sb));

    // Mean of -b * a^T: one row per image axis.
    let mut c: Matrix2<f64> = Matrix2::zeros();
    let mut aa: Matrix2<f64> = Matrix2::zeros();
    for (a, b) in normalized() {
        c -= b * a.transpose() / count;
        aa += a * a.transpose();
    }
    let aa_inv = aa.try_inverse()?;
    // The design rows for each image axis, and their projection onto the points.
    let rows = |a: &Vector2<f64>, b: &Vector2<f64>| {
        let m = -b * a.transpose() - c;
        [0, 1].map(|axis| Vector3::new(m[(axis, 0)], m[(axis, 1)], -b[axis]))
    };
    let mut onto = [Matrix3x2::<f64>::zeros(); 2];
    for (a, b) in normalized() {
        for (o, row) in onto.iter_mut().zip(rows(&a, &b)) {
            *o += row * (aa_inv * a).transpose();
        }
    }
    let mut dtd: Matrix3<f64> = Matrix3::zeros();
    for (a, b) in normalized() {
        for (o, row) in onto.iter().zip(rows(&a, &b)) {
            let d = row - o * a;
            dtd += d * d.transpose();
        }
    }
    if !dtd.iter().all(|v| v.is_finite()) {
        return None;
    }
    let eigen = dtd.symmetric_eigen();
    let last: Vector3<f64> = eigen
        .eigenvectors
        .column(eigen.eigenvalues.imin())
        .into_owned();
    let row = |axis: usize| {
        let h = -(onto[axis].transpose() * last);
        [h.x, h.y, -(c[(axis, 0)] * last.x + c[(axis, 1)] * last.y)]
    };
    let ([h00, h01, h02], [h10, h11, h12]) = (row(0), row(1));
    let h = Matrix3::new(h00, h01, h02, h10, h11, h12, last.x, last.y, last.z);
    let from_normal = Matrix3::new(1.0 / sb, 0.0, mb.x, 0.0, 1.0 / sb, mb.y, 0.0, 0.0, 1.0);
    let to_normal = Matrix3::new(sa, 0.0, -sa * ma.x, 0.0, sa, -sa * ma.y, 0.0, 0.0, 1.0);
    let h = from_normal * h * to_normal;
    Some(h / h[(2, 2)])
}
