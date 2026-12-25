//! SQPnP: the globally optimal pose of 3 or more known points.
//!
//! Ported from OpenCV 5.0.0's `SOLVEPNP_SQPNP`; see `licenses/opencv/SQPNP`. Method:
//! G. Terzakis and M. Lourakis, "A Consistently Fast and Globally Optimal Solution to the
//! Perspective-n-Point Problem", ECCV 2020.

use nalgebra::{Matrix3, SMatrix, SVector, Vector2, Vector3};

use crate::geometry::Pose;

type Vector9 = SVector<f64, 9>;
type Matrix9 = SMatrix<f64, 9, 9>;
type Matrix3x9 = SMatrix<f64, 3, 9>;

const RANK_TOLERANCE: f64 = 1e-7;
const SQP_SQUARED_TOLERANCE: f64 = 1e-10;
const SQP_DET_THRESHOLD: f64 = 1.001;
const ORTHOGONALITY_SQUARED_ERROR: f64 = 1e-8;
const EQUAL_VECTORS_SQUARED_DIFF: f64 = 1e-10;
const EQUAL_SQUARED_ERRORS_DIFF: f64 = 1e-6;
const POINT_VARIANCE_THRESHOLD: f64 = 1e-5;
const SQP_MAX_ITERATIONS: usize = 15;
/// Two starts for each of 9 eigenvectors.
const MAX_SOLUTIONS: usize = 18;

#[derive(Clone, Copy)]
struct Solution {
    /// Row-major.
    r: Vector9,
    t: Vector3<f64>,
    error: f64,
}

/// Poses with (nearly) the lowest algebraic error.
pub(crate) struct Solutions {
    items: [Solution; MAX_SOLUTIONS],
    len: usize,
    min_error: f64,
}

impl Solutions {
    pub fn poses(&self) -> impl Iterator<Item = Pose> + '_ {
        self.items[..self.len].iter().map(|s| {
            // The iteration stops slightly short of a rotation.
            let r = nearest_rotation(&s.r);
            Pose {
                rotation: Matrix3::from_row_slice(r.as_slice()),
                translation: s.t,
            }
        })
    }
}

/// Solves for the pose of `points` seen along `rays` (undistorted `[x / z, y / z]`). `None` for
/// degenerate input.
pub(crate) fn solve(points: &[Vector3<f64>], rays: &[Vector2<f64>]) -> Option<Solutions> {
    let n = points.len() as f64;
    let mut omega = Matrix9::zeros();
    let mut qa = Matrix3x9::zeros();
    let (mut sum_ray, mut sum_norm) = (Vector2::<f64>::zeros(), 0.0);
    for (p, ray) in points.iter().zip(rays) {
        let norm = ray.norm_squared();
        sum_ray += ray;
        sum_norm += norm;
        // Each point adds kron(Q, p p^T) with Q = [1 0 -x; 0 1 -y; -x -y x^2+y^2].
        let ppt = p * p.transpose();
        let add = |m: &mut Matrix9, row, col, k: f64| {
            let mut block = m.fixed_view_mut::<3, 3>(row, col);
            block += ppt * k;
        };
        add(&mut omega, 0, 0, 1.0);
        add(&mut omega, 0, 6, -ray.x);
        add(&mut omega, 3, 6, -ray.y);
        add(&mut omega, 6, 6, norm);
        for i in 0..3 {
            qa[(0, i)] += p[i];
            qa[(0, 6 + i)] -= ray.x * p[i];
            qa[(1, 6 + i)] -= ray.y * p[i];
            qa[(2, 6 + i)] += norm * p[i];
        }
    }
    for i in 0..3 {
        qa[(1, 3 + i)] = qa[(0, i)];
        qa[(2, i)] = qa[(0, 6 + i)];
        qa[(2, 3 + i)] = qa[(1, 6 + i)];
        for j in 0..3 {
            omega[(3 + i, 3 + j)] = omega[(i, j)];
            omega[(6 + i, j)] = omega[(j, 6 + i)];
            omega[(6 + i, 3 + j)] = omega[(3 + j, 6 + i)];
        }
    }
    let q = Matrix3::new(
        n, 0.0, -sum_ray.x, 0.0, n, -sum_ray.y, -sum_ray.x, -sum_ray.y, sum_norm,
    );
    let variance = (n * sum_norm - sum_ray.norm_squared()) / (n * n);
    // Also true for NaN.
    if !(variance >= POINT_VARIANCE_THRESHOLD) {
        return None;
    }
    // t = p * r minimizes the error for any r.
    let p = -(q.try_inverse()? * qa);
    omega += qa.transpose() * p;
    if !omega.iter().all(|v| v.is_finite()) {
        return None;
    }

    // Eigenvectors of omega, largest eigenvalue first.
    let eigen = ((omega + omega.transpose()) * 0.5).symmetric_eigen();
    let mut order = [0, 1, 2, 3, 4, 5, 6, 7, 8];
    order.sort_by(|&a, &b| {
        eigen.eigenvalues[b]
            .abs()
            .total_cmp(&eigen.eigenvalues[a].abs())
    });
    let value = |i: usize| eigen.eigenvalues[order[i]].abs();
    let vector = |i: usize| -> Vector9 { eigen.eigenvectors.column(order[i]).into_owned() };
    let null_vectors = (0..9)
        .rev()
        .take_while(|&i| value(i) < RANK_TOLERANCE)
        .count();
    if null_vectors > 6 {
        return None;
    }

    let mut found = Solutions {
        items: [Solution {
            r: Vector9::zeros(),
            t: Vector3::zeros(),
            error: 0.0,
        }; MAX_SOLUTIONS],
        len: 0,
        min_error: f64::MAX,
    };
    let try_start = |start: &Vector9, found: &mut Solutions| {
        let r = run_sqp(&nearest_rotation(start), &omega);
        check(r, &p, &omega, points, found);
    };
    let first = 9 - null_vectors.max(1);
    for i in first..9 {
        let e = vector(i) * 3f64.sqrt();
        if orthogonality_error(&e) < ORTHOGONALITY_SQUARED_ERROR {
            check(e * det(&e), &p, &omega, points, &mut found);
        } else {
            try_start(&e, &mut found);
            try_start(&-e, &mut found);
        }
    }
    // Other eigenvectors can only lead to a better solution while their eigenvalue is small.
    for i in (1..first).rev() {
        if found.min_error <= 3.0 * value(i) {
            break;
        }
        let e = vector(i);
        try_start(&e, &mut found);
        try_start(&-e, &mut found);
    }
    (found.len > 0).then_some(found)
}

/// Sequential quadratic programming on r^T omega r, subject to r being a rotation.
fn run_sqp(start: &Vector9, omega: &Matrix9) -> Vector9 {
    let mut r = *start;
    for _ in 0..SQP_MAX_ITERATIONS {
        let delta = sqp_step(&r, omega);
        r += delta;
        // Also stops on NaN.
        if !(delta.norm_squared() > SQP_SQUARED_TOLERANCE) {
            break;
        }
    }
    let mut d = det(&r);
    if d < 0.0 {
        r = -r;
        d = -d;
    }
    if d > SQP_DET_THRESHOLD {
        nearest_rotation(&r)
    } else {
        r
    }
}

fn sqp_step(r: &Vector9, omega: &Matrix9) -> Vector9 {
    let (h, null, k) = row_and_null_space(r);
    let row = |i: usize| r.fixed_rows::<3>(3 * i);
    let g = [
        1.0 - row(0).norm_squared(),
        1.0 - row(1).norm_squared(),
        1.0 - row(2).norm_squared(),
        -row(0).dot(&row(1)),
        -row(1).dot(&row(2)),
        -row(0).dot(&row(2)),
    ];
    // Forward substitution: k is lower triangular.
    let mut x = SVector::<f64, 6>::zeros();
    for i in 0..6 {
        let known: f64 = (0..i).map(|j| k[(i, j)] * x[j]).sum();
        x[i] = (g[i] - known) / k[(i, i)];
    }
    let delta = h * x;
    let nt_omega = null.transpose() * omega;
    let w: Matrix3<f64> = nt_omega * null;
    let rhs = nt_omega * (delta + r);
    let inverse = if w.determinant().abs() < 1e-8 {
        w.pseudo_inverse(f64::EPSILON * w.norm())
            .unwrap_or_else(|_| Matrix3::zeros())
    } else {
        w.try_inverse().unwrap_or_else(Matrix3::zeros)
    };
    delta - null * (inverse * rhs)
}

/// For the constraints "r is a rotation": an orthonormal basis of their Jacobian's rows, a basis
/// of its null space, and the Jacobian in the row basis (lower triangular).
fn row_and_null_space(r: &Vector9) -> (SMatrix<f64, 9, 6>, SMatrix<f64, 9, 3>, SMatrix<f64, 6, 6>) {
    let row = |i: usize| -> Vector3<f64> { r.fixed_rows::<3>(3 * i).into_owned() };
    // The constraints' gradients: |r_i|^2 = 1, then r1.r2 = r2.r3 = r1.r3 = 0.
    let mut jacobian = SMatrix::<f64, 9, 6>::zeros();
    for (column, blocks) in [
        [(0, 0, 2.0), (0, 0, 0.0)],
        [(1, 1, 2.0), (0, 0, 0.0)],
        [(2, 2, 2.0), (0, 0, 0.0)],
        [(0, 1, 1.0), (1, 0, 1.0)],
        [(1, 2, 1.0), (2, 1, 1.0)],
        [(0, 2, 1.0), (2, 0, 1.0)],
    ]
    .iter()
    .enumerate()
    {
        for &(block, source, scale) in blocks {
            let mut view = jacobian.fixed_view_mut::<3, 1>(3 * block, column);
            view += row(source) * scale;
        }
    }
    // Gram-Schmidt, recording the coefficients.
    let mut h = SMatrix::<f64, 9, 6>::zeros();
    let mut k = SMatrix::<f64, 6, 6>::zeros();
    for i in 0..6 {
        let gradient: Vector9 = jacobian.column(i).into_owned();
        let mut v = gradient;
        for j in 0..i {
            v -= h.column(j) * gradient.dot(&h.column(j));
        }
        h.set_column(i, &(v / v.norm()));
        for j in 0..=i {
            k[(i, j)] = gradient.dot(&h.column(j));
        }
    }

    // Three well-conditioned columns of the projector onto the null space.
    let projector = Matrix9::identity() - h * h.transpose();
    let norms: [f64; 9] = std::array::from_fn(|i| projector.column(i).norm());
    let usable = |i: &usize| norms[*i] >= 0.1;
    let column = |i: usize| -> Vector9 { projector.column(i).into_owned() };
    let mut first = 0;
    for i in (0..9).filter(usable) {
        if norms[i] > norms[first] {
            first = i;
        }
    }
    let v1 = column(first);
    let pick = |skip: [usize; 2], cost: &dyn Fn(usize) -> f64| {
        let (mut best, mut low) = (0, f64::MAX);
        for i in (0..9).filter(usable).filter(|i| !skip.contains(i)) {
            let c = cost(i) / norms[i];
            if c <= low {
                (best, low) = (i, c);
            }
        }
        best
    };
    let second = pick([first; 2], &|i| column(i).dot(&v1).abs());
    let v2 = column(second);
    let third = pick([first, second], &|i| {
        column(i).dot(&v1).abs() + column(i).dot(&v2).abs()
    });
    let v3 = column(third);
    let n1 = v1 / norms[first];
    let n2 = (v2 - n1 * v2.dot(&n1)).normalize();
    let n3 = (v3 - n2 * v3.dot(&n2) - n1 * v3.dot(&n1)).normalize();
    (h, SMatrix::from_columns(&[n1, n2, n3]), k)
}

/// Keeps a solution if the points lie in front of the camera and its error is (nearly) lowest.
fn check(
    r: Vector9,
    p: &Matrix3x9,
    omega: &Matrix9,
    points: &[Vector3<f64>],
    found: &mut Solutions,
) {
    let t = p * r;
    let depth = |x: &Vector3<f64>| r[6] * x.x + r[7] * x.y + r[8] * x.z + t.z;
    let mean = points.iter().sum::<Vector3<f64>>() / points.len() as f64;
    let in_front = || points.iter().filter(|x| depth(x) > 0.0).count();
    if !(depth(&mean) > 0.0 || 2 * in_front() >= points.len()) {
        return;
    }
    let solution = Solution {
        r,
        t,
        error: (omega * r).dot(&r),
    };
    if (found.min_error - solution.error).abs() > EQUAL_SQUARED_ERRORS_DIFF {
        if found.min_error > solution.error {
            found.min_error = solution.error;
            found.items[0] = solution;
            found.len = 1;
        }
        return;
    }
    let same = found.items[..found.len]
        .iter_mut()
        .find(|s| (s.r - r).norm_squared() < EQUAL_VECTORS_SQUARED_DIFF);
    if let Some(same) = same {
        if same.error > solution.error {
            *same = solution;
        }
    } else if found.len < MAX_SOLUTIONS {
        found.items[found.len] = solution;
        found.len += 1;
    }
    found.min_error = found.min_error.min(solution.error);
}

fn det(r: &Vector9) -> f64 {
    Matrix3::from_row_slice(r.as_slice()).determinant()
}

fn orthogonality_error(e: &Vector9) -> f64 {
    let m = Matrix3::from_row_slice(e.as_slice());
    (m * m.transpose() - Matrix3::identity()).norm_squared()
}

/// The rotation nearest to a 3x3 matrix, by Lourakis' FOAM iteration.
fn nearest_rotation(e: &Vector9) -> Vector9 {
    let m = Matrix3::from_row_slice(e.as_slice());
    let row_major = |m: Matrix3<f64>| Vector9::from_iterator(m.transpose().iter().copied());
    let d = m.determinant();
    if d.abs() < 1e-4 {
        let svd = m.svd(true, true);
        let (Some(u), Some(vt)) = (svd.u, svd.v_t) else {
            return *e;
        };
        // Flip the direction of the smallest singular value, if one must be flipped.
        let mut s = Matrix3::identity();
        let smallest = svd.singular_values.imin();
        s[(smallest, smallest)] = u.determinant() * vt.determinant();
        return row_major(u * s * vt);
    }
    // The transposed adjugate (cofactors).
    let (a, b, c) = (m.row(0), m.row(1), m.row(2));
    let cofactors = Matrix3::from_rows(&[b.cross(&c), c.cross(&a), a.cross(&b)]);
    let (e_sq, adj_sq) = (m.norm_squared(), cofactors.norm_squared());
    let mut l = 0.5 * (e_sq + 3.0) * d.signum();
    let mut previous = 0.0_f64;
    for _ in 0..15 {
        if (l - previous).abs() <= 1e-12 * previous.abs() {
            break;
        }
        let u = l * l - e_sq;
        let f = u * u - 8.0 * l * d - 4.0 * adj_sq;
        let slope = 8.0 * (0.5 * u * l - d);
        previous = l;
        l -= f / slope;
    }
    let scale = 1.0 / (l * (l * l - e_sq) - 2.0 * d);
    let r = (m * (l * l + e_sq) + (cofactors * l - m * m.transpose() * m) * 2.0) * scale;
    row_major(r)
}
