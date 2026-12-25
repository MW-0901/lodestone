//! The lens that best explains where a flat board's corners were seen, in views from all over:
//! least squares over the lens and the board's pose in each view, like OpenCV's
//! calibrateCamera.
use lodestone_napa::Camera;
use nalgebra::{Matrix2x3, Matrix3, Rotation3, SMatrix, SVector, Vector2, Vector3};

/// fx, fy, cx, cy, k1, k2, p1, p2, k3
pub const VALUES: usize = 9;
const K3: usize = 8;

type Lens = [f64; VALUES];
type LensBlock = SMatrix<f64, VALUES, VALUES>;
type Both = SMatrix<f64, VALUES, 6>;
type PoseBlock = SMatrix<f64, 6, 6>;

/// One look at the board.
#[derive(Clone, Debug, Default)]
pub struct View {
    /// Corners on the board, in mm.
    pub board: Vec<[f64; 2]>,
    /// The same corners in the picture, in pixels.
    pub seen: Vec<[f64; 2]>,
}

/// The board, from the camera.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    r: Matrix3<f64>,
    t: Vector3<f64>,
}

impl Pose {
    /// 0 is face on.
    pub fn tilt_deg(&self) -> f64 {
        self.r[(2, 2)].abs().min(1.0).acos().to_degrees()
    }

    /// Which way it is tilted: how much closer its right and its bottom are, as the camera sees it.
    pub fn lean(&self) -> [f64; 2] {
        let normal = self.r.column(2);
        [normal.x, normal.y].map(|v| v * normal.z.signum())
    }

    fn turned(&self, d: &SVector<f64, 6>) -> Self {
        let turn = Rotation3::new(Vector3::new(d[0], d[1], d[2]));
        Self {
            r: turn.matrix() * self.r,
            t: self.t + Vector3::new(d[3], d[4], d[5]),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Fit {
    pub lens: Lens,
    /// One standard deviation of each value.
    pub std: Lens,
    /// Between corners seen and expected, root mean square.
    pub rms: f64,
    pub view_rms: Vec<f64>,
    pub poses: Vec<Pose>,
}

/// None for values no lens has.
fn camera(l: &Lens) -> Option<Camera> {
    Camera::new([l[0], l[1]], [l[2], l[3]], &l[4..]).ok()
}

/// Sums over one view for the normal equations.
struct Sums {
    lens: LensBlock,
    both: Both,
    pose: PoseBlock,
    lens_slope: SVector<f64, VALUES>,
    pose_slope: SVector<f64, 6>,
}

fn error(view: &View, camera: &Camera, pose: &Pose) -> Option<f64> {
    let mut sum = 0.0;
    for (b, s) in view.board.iter().zip(&view.seen) {
        let p = pose.r * Vector3::new(b[0], b[1], 0.0) + pose.t;
        if p.z < 1e-3 {
            return None; // behind the camera
        }
        sum += (camera.project(&p) - Vector2::from(*s)).norm_squared();
    }
    sum.is_finite().then_some(sum)
}

fn sums(view: &View, lens: &Lens, camera: &Camera, pose: &Pose, free: &[bool; VALUES]) -> Sums {
    let mut out = Sums {
        lens: LensBlock::zeros(),
        both: Both::zeros(),
        pose: PoseBlock::zeros(),
        lens_slope: SVector::zeros(),
        pose_slope: SVector::zeros(),
    };
    let [fx, fy, ..] = *lens;
    for (b, s) in view.board.iter().zip(&view.seen) {
        let turned = pose.r * Vector3::new(b[0], b[1], 0.0);
        let p = turned + pose.t;
        let (at, by_point): (_, Matrix2x3<f64>) = camera.project_with_jacobian(&p);
        let off = at - Vector2::from(*s);
        let (x, y) = (p.x / p.z, p.y / p.z);
        let r2 = x * x + y * y;
        let (xd, yd) = ((at.x - lens[2]) / fx, (at.y - lens[3]) / fy);
        let mut by_lens = SMatrix::<f64, 2, VALUES>::zeros();
        for (i, [u, v]) in [
            [xd, 0.0],
            [0.0, yd],
            [1.0, 0.0],
            [0.0, 1.0],
            [fx * x * r2, fy * y * r2],
            [fx * x * r2 * r2, fy * y * r2 * r2],
            [fx * 2.0 * x * y, fy * (r2 + 2.0 * y * y)],
            [fx * (r2 + 2.0 * x * x), fy * 2.0 * x * y],
            [fx * x * r2 * r2 * r2, fy * y * r2 * r2 * r2],
        ]
        .into_iter()
        .enumerate()
        {
            if free[i] {
                (by_lens[(0, i)], by_lens[(1, i)]) = (u, v);
            }
        }
        let mut by_pose = SMatrix::<f64, 2, 6>::zeros();
        let by_turn = by_point * -turned.cross_matrix();
        by_pose.fixed_columns_mut::<3>(0).copy_from(&by_turn);
        by_pose.fixed_columns_mut::<3>(3).copy_from(&by_point);
        out.lens += by_lens.transpose() * by_lens;
        out.both += by_lens.transpose() * by_pose;
        out.pose += by_pose.transpose() * by_pose;
        out.lens_slope += by_lens.transpose() * off;
        out.pose_slope += by_pose.transpose() * off;
    }
    out
}

/// A first guess at the board's pose, from the homography between it and the picture.
fn guess(view: &View, camera: &Camera) -> Option<Pose> {
    if view.board.len() < 4 {
        return None;
    }
    // Scaled so that all numbers are around 1
    let n = view.board.len() as f64;
    let mean = view
        .board
        .iter()
        .map(|b| Vector2::from(*b))
        .sum::<Vector2<f64>>()
        / n;
    let spread = view
        .board
        .iter()
        .map(|b| (Vector2::from(*b) - mean).norm())
        .sum::<f64>()
        / n;
    if spread <= 0.0 {
        return None;
    }
    let mut a = SMatrix::<f64, 9, 9>::zeros();
    for (b, s) in view.board.iter().zip(&view.seen) {
        let [u, v] = camera.undistort(*s);
        let q = (Vector2::from(*b) - mean) / spread;
        for row in [
            [q.x, q.y, 1.0, 0.0, 0.0, 0.0, -u * q.x, -u * q.y, -u],
            [0.0, 0.0, 0.0, q.x, q.y, 1.0, -v * q.x, -v * q.y, -v],
        ] {
            let row = SVector::<f64, 9>::from(row);
            a += row * row.transpose();
        }
    }
    let eigen = a.symmetric_eigen();
    let h = eigen
        .eigenvectors
        .column(eigen.eigenvalues.imin())
        .into_owned();
    let mut h = Matrix3::new(h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], h[8]);
    if h[(2, 2)] < 0.0 {
        h = -h; // in front of the camera
    }
    let scale = (h.column(0).norm() + h.column(1).norm()) / 2.0;
    let h = h / scale;
    let (x, y) = (h.column(0).into_owned(), h.column(1).into_owned());
    // The nearest rotation
    let svd = Matrix3::from_columns(&[x, y, x.cross(&y)]).svd(true, true);
    let r = svd.u? * svd.v_t?;
    let t = h.column(2) * spread - r * Vector3::new(mean.x, mean.y, 0.0);
    (r.determinant() > 0.0 && t.z.is_finite()).then_some(Pose { r, t })
}

/// The board's pose in a view through a known lens.
pub fn pose(view: &View, lens: &Lens) -> Option<Pose> {
    let camera = camera(lens)?;
    let start = guess(view, &camera)?;
    let none = [false; VALUES];
    refine(std::slice::from_ref(view), *lens, vec![start], &none).map(|f| f.poses[0])
}

/// Fits a lens, starting from a rough one. k3 only if asked: without corners near the edge of
/// the picture, nothing holds it down.
pub fn fit(views: &[View], start: Lens, with_k3: bool) -> Option<Fit> {
    let mut free = [true; VALUES];
    free[K3] = with_k3;
    let poses = views
        .iter()
        .map(|v| pose(v, &start))
        .collect::<Option<_>>()?;
    refine(views, start, poses, &free)
}

/// Levenberg-Marquardt. The poses only depend on each other through the lens, so each is
/// eliminated on its own, which leaves 9 equations however many views there are.
fn refine(
    views: &[View],
    mut lens: Lens,
    mut poses: Vec<Pose>,
    free: &[bool; VALUES],
) -> Option<Fit> {
    let total = |lens: &Lens, poses: &[Pose]| -> Option<Vec<f64>> {
        let camera = camera(lens)?;
        let each = views.iter().zip(poses);
        each.map(|(v, p)| error(v, &camera, p)).collect()
    };
    let mut errors = total(&lens, &poses)?;
    let mut damping = 1e-3;
    let mut std = [0.0; VALUES];
    for _ in 0..200 {
        let camera = camera(&lens)?;
        let each = views.iter().zip(&poses);
        let all: Vec<Sums> = each
            .map(|(v, p)| sums(v, &lens, &camera, p, free))
            .collect();
        // Fixed values keep an equation of their own, that they don't change
        let reduced = |damping: f64| {
            let grow = 1.0 + damping;
            let mut left = LensBlock::zeros();
            let mut right = SVector::<f64, VALUES>::zeros();
            let mut inverses = Vec::with_capacity(all.len());
            for s in &all {
                let mut pose = s.pose;
                (0..6).for_each(|i| pose[(i, i)] *= grow);
                let inverse = pose.cholesky()?.inverse();
                let mut lens = s.lens;
                (0..VALUES).for_each(|i| lens[(i, i)] *= grow);
                left += lens - s.both * inverse * s.both.transpose();
                right += s.lens_slope - s.both * inverse * s.pose_slope;
                inverses.push(inverse);
            }
            (0..VALUES)
                .filter(|&i| !free[i])
                .for_each(|i| left[(i, i)] = 1.0);
            Some((left, right, inverses))
        };
        // How sure each value is
        if free[0] {
            let points: usize = views.iter().map(|v| v.seen.len()).sum();
            let unknown = free.iter().filter(|f| **f).count() + 6 * views.len();
            let spare = (2 * points).checked_sub(unknown).filter(|&n| n > 0)?;
            let noise = errors.iter().sum::<f64>() / spare as f64;
            let sure = reduced(0.0)?.0.cholesky()?.inverse();
            std = std::array::from_fn(|i| {
                if free[i] {
                    (sure[(i, i)] * noise).sqrt()
                } else {
                    0.0
                }
            });
        }
        let old: f64 = errors.iter().sum();
        let better = loop {
            let step = reduced(damping).and_then(|(left, right, inverses)| {
                let by = -left.cholesky()?.solve(&right);
                let lens: Lens = std::array::from_fn(|i| lens[i] + by[i]);
                let poses: Vec<Pose> = (all.iter().zip(&inverses).zip(&poses))
                    .map(|((s, inverse), pose)| {
                        pose.turned(&(-inverse * (s.pose_slope + s.both.transpose() * by)))
                    })
                    .collect();
                let errors = total(&lens, &poses)?;
                (errors.iter().sum::<f64>() <= old).then_some((lens, poses, errors))
            });
            if step.is_some() || damping > 1e12 {
                break step;
            }
            damping *= 10.0;
        };
        let Some(better) = better else { break };
        (lens, poses, errors) = better;
        damping = (damping * 0.1).max(1e-12);
        if old - errors.iter().sum::<f64>() <= 1e-12 * old {
            break;
        }
    }
    let rms = |error: f64, n: usize| (error / n as f64).sqrt();
    let each = errors.iter().zip(views);
    Some(Fit {
        lens,
        std,
        rms: rms(
            errors.iter().sum(),
            views.iter().map(|v| v.seen.len()).sum(),
        ),
        view_rms: each.map(|(e, v)| rms(*e, v.seen.len())).collect(),
        poses,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Corners made up and fitted with OpenCV (tests/fixtures/lens.json).
    #[test]
    fn agrees_with_opencv() {
        let cases: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/lens.json")).unwrap();
        for case in cases.as_array().unwrap() {
            let views: Vec<View> = case["views"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| View {
                    board: serde_json::from_value(v["board"].clone()).unwrap(),
                    seen: serde_json::from_value(v["seen"].clone()).unwrap(),
                })
                .collect();
            let read = |k: &str| serde_json::from_value::<Lens>(case[k].clone()).unwrap();
            let f = fit(&views, read("start"), case["k3"] == true).unwrap();
            let (lens, std) = (read("lens"), read("std"));
            assert!(
                (f.rms - case["rms"].as_f64().unwrap()).abs() < 1e-5,
                "{f:?}"
            );
            for i in 0..VALUES {
                // OpenCV stops a little early, but well within how sure it is
                let off = (f.lens[i] - lens[i]).abs();
                assert!(
                    off <= 0.02 * std[i] + 1e-9,
                    "{i}: {off}, sure to {}",
                    std[i]
                );
                assert!(
                    (f.std[i] - std[i]).abs() <= 0.01 * std[i],
                    "{i}: {:?}",
                    f.std
                );
            }
            let tilts: Vec<f64> = serde_json::from_value(case["tilts"].clone()).unwrap();
            for (p, tilt) in f.poses.iter().zip(tilts) {
                assert!(
                    (p.tilt_deg() - tilt).abs() < 0.05,
                    "{} {tilt}",
                    p.tilt_deg()
                );
            }
        }
    }
}
