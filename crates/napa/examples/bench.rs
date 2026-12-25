//! Times each step on the reference frames and cases.
//!
//!     taskset -c 2 cargo run --release --example bench

#[path = "../tests/common/mod.rs"]
mod common;

use std::hint::black_box;
use std::time::Instant;

use lodestone_napa::{Detection, Detector, DetectorOptions, MultiTagSolver, SingleTagSolver};

const ROUNDS: usize = 40;

#[derive(Default)]
struct Times(Vec<f64>);

impl Times {
    fn time<T>(&mut self, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let out = black_box(f());
        self.0.push(start.elapsed().as_secs_f64() * 1e6);
        out
    }

    fn print(&mut self, what: &str) {
        self.0.sort_by(f64::total_cmp);
        let at = |q: usize| self.0[(self.0.len() - 1) * q / 100];
        println!(
            "{what:34} p50 {:8.1} us  p99 {:8.1} us  n={}",
            at(50),
            at(99),
            self.0.len()
        );
    }
}

fn main() {
    let reference = common::load();
    let single = SingleTagSolver::new(reference.layout.tag_size(), 5.0);
    let mut multi = MultiTagSolver::new(reference.layout.clone(), 5.0);

    for min_tag_px in [24, 16] {
        let options = DetectorOptions {
            min_tag_px,
            ..Default::default()
        };
        let mut detector = Detector::new(options).unwrap();
        let (mut detect, mut solve, mut total) = <(Times, Times, Times)>::default();
        let camera = &reference.cameras[0];
        let mut tags: Vec<Detection> = Vec::new();
        let mut singles = Vec::new();
        for _ in 0..ROUNDS {
            for frame in &reference.frames {
                let start = Instant::now();
                detect.time(|| {
                    tags.clear();
                    let found = detector.detect(frame.image()).unwrap();
                    tags.extend(found.iter().map(|d| d.shifted_down(frame.strip_y)));
                });
                solve.time(|| {
                    singles.clear();
                    singles.extend(tags.iter().filter_map(|d| single.solve(d, camera)));
                    multi.solve(&tags, &singles, camera)
                });
                total.0.push(start.elapsed().as_secs_f64() * 1e6);
            }
        }
        detect.print(&format!("frame, min_tag_px {min_tag_px}: detect"));
        solve.print("  tag poses and multi-tag pose");
        total.print("  total");
    }

    let (mut one, mut all, mut covariance) = <(Times, Times, Times)>::default();
    for _ in 0..ROUNDS / 4 {
        for case in &reference.cases {
            let camera = &reference.cameras[case.lens];
            let solved = one.time(|| -> Vec<_> {
                case.detections
                    .iter()
                    .filter_map(|d| Some((*d, single.solve(d, camera)?)))
                    .collect()
            });
            if solved.len() < 2 {
                continue;
            }
            let (tags, singles): (Vec<_>, Vec<_>) = solved.into_iter().unzip();
            if let Some(pose) = all.time(|| multi.solve(&tags, &singles, camera)) {
                covariance.time(|| {
                    let pose = multi.covariance(&pose, false, &tags, camera)?;
                    pose.transform_by(&reference.camera_to_robot).to_pose2d()
                });
            }
        }
    }
    one.print("cases: tag poses");
    all.print("cases: multi-tag pose");
    covariance.print("cases: covariance");
}
