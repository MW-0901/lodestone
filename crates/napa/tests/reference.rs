//! Checks detection, poses and covariances against the Python pipeline's results.
//!
//! `LODESTONE_NAPA_REFERENCE` names a larger file to check instead.

mod common;

use std::collections::BTreeMap;

use common::{Case, KINDS, MOVED, Multi, OUTLIER, REFERENCE_ENV, Reference, Single, load};
use lodestone_napa::{
    CameraPose, Detection, Detector, DetectorOptions, MultiTagSolver, SingleTagPose,
    SingleTagSolver,
};

const MAX_ERROR_PX: f64 = 5.0;

/// The largest difference seen of each kind.
#[derive(Default)]
struct Worst(BTreeMap<(&'static str, &'static str), f64>);

impl Worst {
    fn check(&mut self, kind: usize, what: &'static str, difference: f64, limit: f64) {
        assert!(
            difference <= limit,
            "{} {what}: {difference:e} > {limit:e}",
            KINDS[kind]
        );
        let worst = self.0.entry((KINDS[kind], what)).or_default();
        *worst = worst.max(difference);
    }

    fn print(&self) {
        for ((kind, what), value) in &self.0 {
            println!("{kind:9} {what:30} {value:.1e}");
        }
    }
}

#[test]
fn detections_are_bit_identical() {
    let reference = load();
    let mut count = 0;
    for frame in &reference.frames {
        for (min_tag_px, expected) in &frame.found {
            let options = DetectorOptions {
                min_tag_px: *min_tag_px,
                ..Default::default()
            };
            let mut detector = Detector::new(options).unwrap();
            // Again with warm buffers.
            for _ in 0..2 {
                assert_eq!(detector.detect(frame.image()).unwrap(), expected);
            }
            count += expected.len();
        }
    }
    assert!(count > 10);
}

fn solve_singles(
    solver: &SingleTagSolver,
    case: &Case,
    reference: &Reference,
) -> Vec<Option<SingleTagPose>> {
    let camera = &reference.cameras[case.lens];
    case.detections
        .iter()
        .map(|d| solver.solve(d, camera))
        .collect()
}

/// What the pipeline gives the multi-tag solver: the tags whose own solve succeeded.
fn solve_multi(
    solver: &mut MultiTagSolver,
    singles: &[Option<SingleTagPose>],
    case: &Case,
    reference: &Reference,
) -> (Vec<Detection>, Option<CameraPose>) {
    let (detections, singles): (Vec<_>, Vec<_>) = case
        .detections
        .iter()
        .zip(singles)
        .filter_map(|(d, s)| Some((*d, (*s)?)))
        .unzip();
    let pose = (detections.len() >= 2)
        .then(|| solver.solve(&detections, &singles, &reference.cameras[case.lens]))
        .flatten();
    (detections, pose)
}

#[test]
fn single_tag_poses_match() {
    let reference = load();
    let solver = SingleTagSolver::new(reference.layout.tag_size(), MAX_ERROR_PX);
    let mut worst = Worst::default();
    for case in &reference.cases {
        for (got, expected) in solve_singles(&solver, case, &reference)
            .iter()
            .zip(&case.singles)
        {
            let mut solutions = Vec::new();
            if let Some(s) = got {
                solutions.push((s.pose, s.error));
                solutions.extend(s.alternative);
            }
            assert_eq!(solutions.len(), expected.len(), "{case:?}");
            // The same solution must come first, however close the two errors are.
            for (
                (pose, error),
                Single {
                    rotation,
                    translation,
                    error: e,
                },
            ) in solutions.iter().zip(expected)
            {
                let kind = case.kind;
                // OpenCV's rotations pass through a rotation vector, which loses precision near
                // a half turn, and 1 - |column|^2 cancels when a tilt is about a tag axis.
                worst.check(
                    kind,
                    "tag rotation",
                    (pose.rotation - rotation).norm(),
                    3e-7,
                );
                worst.check(
                    kind,
                    "tag translation, m",
                    (pose.translation - translation).norm(),
                    1e-11,
                );
                worst.check(kind, "tag error, px", (error - e).abs(), 3e-6);
            }
        }
    }
    worst.print();
}

#[test]
fn multi_tag_poses_and_covariances_match() {
    let reference = load();
    let single = SingleTagSolver::new(reference.layout.tag_size(), MAX_ERROR_PX);
    let mut multi = MultiTagSolver::new(reference.layout.clone(), MAX_ERROR_PX);
    let mut worst = Worst::default();
    let (mut compared, mut ambiguous, mut outliers) = (0, 0, [0; 2]);
    for case in &reference.cases {
        let singles = solve_singles(&single, case, &reference);
        let (detections, got) = solve_multi(&mut multi, &singles, case, &reference);
        if case.kind == OUTLIER {
            // The search for a bad tag differs from NAPA's (see `consensus`), so the tags kept may
            // too, but only for the better.
            let moved = case
                .detections
                .iter()
                .find(|d| d.hamming == MOVED)
                .unwrap()
                .id;
            let ids = |m: &Multi| m.tag_ids.clone();
            let expected = case.multi.as_ref().map(ids);
            let got = got.as_ref().map(|p| p.tag_ids().to_vec());
            if got != expected {
                // Never the moved tag, and never fewer good ones than NAPA.
                let good = |ids: Vec<i32>| ids.iter().filter(|&&id| id != moved).count();
                let got = got.unwrap_or_default();
                assert!(!got.is_empty() && !got.contains(&moved), "{case:?}");
                assert!(good(got) >= expected.map_or(0, good), "{case:?}");
                outliers[1] += 1;
                continue;
            }
            outliers[0] += 1;
        }
        assert_eq!(got.is_some(), case.multi.is_some(), "{case:?}");
        let (Some(got), Some(expected)) = (got, &case.multi) else {
            continue;
        };
        assert_eq!(got.tag_ids(), expected.tag_ids);
        assert_eq!(
            1 + usize::from(got.alternative.is_some()),
            expected.poses.len()
        );
        compared += 1;

        // Two tags on one wall can fit two poses equally well, or a long valley of them. Where
        // SQPnP ends then depends on rounding: OpenCV's own answer moves as far if the field's
        // origin does.
        let first = (got.field_to_camera - expected.poses[0].field_to_camera).norm();
        if first > 1e-5 {
            assert!(expected.tag_ids.len() == 2, "{case:?}");
            assert!((got.error - expected.error).abs() < 0.02, "{case:?}");
            ambiguous += 1;
            continue;
        }
        let kind = case.kind;
        worst.check(
            kind,
            "multi error, px",
            (got.error - expected.error).abs(),
            1e-6,
        );
        let distance = (got.average_tag_distance - expected.distance).abs();
        worst.check(kind, "multi distance, m", distance, 1e-5);
        let camera = &reference.cameras[case.lens];
        let poses = [
            Some(got.field_to_camera),
            got.alternative.map(|(pose, _)| pose),
        ];
        for (i, (pose, expected)) in poses.into_iter().flatten().zip(&expected.poses).enumerate() {
            worst.check(
                kind,
                "multi pose",
                (pose - expected.field_to_camera).norm(),
                1e-5,
            );
            let covariance = multi.covariance(&got, i == 1, &detections, camera).unwrap();
            let difference = (covariance.covariance() - expected.covariance).norm();
            let relative = difference / expected.covariance.norm();
            worst.check(kind, "camera covariance, relative", relative, 1e-4);

            let robot = covariance
                .transform_by(&reference.camera_to_robot)
                .to_pose2d()
                .unwrap();
            let [x, y, yaw] = expected.robot;
            let off = (robot.x - x)
                .abs()
                .max((robot.y - y).abs())
                .max((robot.yaw - yaw).abs());
            worst.check(kind, "robot pose", off, 1e-5);
            for (i, std) in robot.std_devs().into_iter().enumerate() {
                let expected = expected.robot_covariance[(i, i)].sqrt();
                worst.check(
                    kind,
                    "robot std devs, relative",
                    (std / expected - 1.0).abs(),
                    1e-4,
                );
            }
        }
    }
    worst.print();
    println!("{compared} compared, {ambiguous} ambiguous; outliers: {outliers:?} same, better");
    let allowed = if std::env::var_os(REFERENCE_ENV).is_some() {
        compared / 50
    } else {
        0
    };
    assert!(ambiguous <= allowed, "{ambiguous} ambiguous poses");
    assert!(compared > 100 && outliers[0] > outliers[1]);
}
