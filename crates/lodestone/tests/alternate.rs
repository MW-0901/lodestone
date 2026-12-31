//! Following tags from pixels to poses: a made-up camera drives up to rendered tags, and its
//! strip goes where the pipeline says, two frames later as on the real one.
use lodestone::pipeline::{FrameTimes, Pipeline};
use lodestone_common::config::{Config, SENSOR_H, SENSOR_W, STRIP_H};
use lodestone_common::field::{Layout, Tag, visible_tags};
use lodestone_common::geometry::{rigid_inverse, rot_z, rotation, transform, translation};
use lodestone_common::{Pose2d, Settings};
use nalgebra::{Matrix4, Vector3};
use std::collections::{BTreeMap, VecDeque};

const WIDTH: usize = SENSOR_W as usize;
const FRAMES: usize = 300;
/// Until the poses are confirmed and both tags are followed.
const START: usize = 20;

/// 36h11 codes of the tags used here.
const CODES: [(i32, u64); 2] = [(1, 0xd_da66_4ca7), (2, 0xd_c4a1_c821)];
/// Where each of a code's 36 bits is, in squares from the tag's corner, first bit first.
#[rustfmt::skip]
const BITS: [(i32, i32); 36] = [
    (1, 1), (2, 1), (3, 1), (4, 1), (5, 1), (2, 2), (3, 2), (4, 2), (3, 3),
    (6, 1), (6, 2), (6, 3), (6, 4), (6, 5), (5, 2), (5, 3), (5, 4), (4, 3),
    (6, 6), (5, 6), (4, 6), (3, 6), (2, 6), (5, 5), (4, 5), (3, 5), (4, 4),
    (1, 6), (1, 5), (1, 4), (1, 3), (1, 2), (2, 5), (2, 4), (2, 3), (3, 4),
];

/// The brightness `x`, `y` squares from the corner of a tag. None outside its white border.
fn shade(code: u64, x: i32, y: i32) -> Option<f64> {
    if !(-1..=8).contains(&x) || !(-1..=8).contains(&y) {
        return None;
    }
    let bit = BITS.iter().position(|&b| b == (x, y));
    let border = !(0..8).contains(&x) || !(0..8).contains(&y);
    let white = border || bit.is_some_and(|i| code >> (35 - i) & 1 == 1);
    Some(if white { 200.0 } else { 25.0 })
}

/// The whole picture, through a lens without distortion.
fn picture(cfg: &Config, layout: &Layout, field_to_camera: &Matrix4<f64>) -> Vec<u8> {
    let mut out = vec![90u8; WIDTH * SENSOR_H as usize];
    let k = &cfg.camera_matrix;
    for seen in visible_tags(cfg, layout, field_to_camera, 6.0, 75.0) {
        let code = CODES.iter().find(|c| c.0 == seen.tag_id).unwrap().1;
        let tag = layout.get(seen.tag_id).unwrap();
        let to_tag = rigid_inverse(&tag.field_to_tag) * field_to_camera;
        let (from, turn) = (translation(&to_tag), rotation(&to_tag));
        let square = cfg.tag_size_m / 8.0;
        let at = |u: f64, v: f64| {
            // The camera's axes are forward, left and up
            let (x, y) = ((u - k[(0, 2)]) / k[(0, 0)], (v - k[(1, 2)]) / k[(1, 1)]);
            let ray = turn * Vector3::new(1.0, -x, -y);
            let hit = from - ray * (from.x / ray.x);
            let (x, y) = (hit.y / square + 4.0, 4.0 - hit.z / square);
            shade(code, x.floor() as i32, y.floor() as i32).unwrap_or(90.0)
        };
        let columns = seen.corners.map(|c| c.x);
        let left = columns.iter().copied().fold(f64::INFINITY, f64::min) - 40.0;
        let right = columns.iter().copied().fold(0.0, f64::max) + 40.0;
        for v in (seen.top as usize).saturating_sub(20)..(seen.bottom as usize + 20) {
            for u in left as usize..(right as usize).min(WIDTH) {
                let samples = [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)];
                let sum: f64 = samples
                    .iter()
                    .map(|(du, dv)| at(u as f64 + du, v as f64 + dv))
                    .sum();
                out[v * WIDTH + u] = (sum / 4.0) as u8;
            }
        }
    }
    out
}

/// In how many frames each tag was found. `hidden` isn't there, though the layout has it.
fn drive(alternate: bool, hidden: Option<i32>) -> BTreeMap<i32, usize> {
    let cfg = Config::from_settings(&Settings {
        fx: 951.7,
        fy: 951.7,
        mount_up: 0.75,
        alternate_strips: alternate,
        ..Default::default()
    });
    // One above the other, half a meter apart: over 300 rows from this close
    let (mut layout, mut there) = (Layout::default(), Layout::default());
    for (id, up) in [(1, 1.0), (2, 0.5)] {
        let turn = rot_z(200f64.to_radians());
        let tag = Tag {
            id,
            field_to_tag: transform(&turn, &Vector3::new(1.6, 0.0, up)),
        };
        if Some(id) != hidden {
            there.insert(tag.clone());
        }
        layout.insert(tag);
    }
    let mut pipeline = Pipeline::new(cfg, &layout, 24, false).unwrap();
    let mut strips = VecDeque::from([pipeline.tracker.y; 2]);
    let mut found = BTreeMap::new();
    let (mut poses, mut with_tags) = (0, 0);
    for i in 0..FRAMES {
        let t = 100.0 + i as f64 * pipeline.cfg.frame_period_s;
        let robot = Pose2d::new(0.5 * (t - 100.0), 0.05, 0.02); // 0.5 m/s, straight ahead
        pipeline.predictor.add_robot_pose(t, robot);
        let camera = robot.to_matrix() * pipeline.cfg.robot_to_camera;
        let image = picture(&pipeline.cfg, &there, &camera);
        let y = strips.pop_front().unwrap();
        let strip = &image[y as usize * WIDTH..][..STRIP_H as usize * WIDTH];
        let times = FrameTimes {
            ts: t,
            capture: t,
            capture_server: t,
        };
        let pose = pipeline.solve(strip, WIDTH, y, times).unwrap();
        pipeline.finish(y, times, pose.as_ref());
        if let Some(s) = &pose {
            let off = (s.pose.x - robot.x).hypot(s.pose.y - robot.y);
            assert!(
                off < 0.03,
                "frame {i}: {off:.3} m off, from {:?}",
                s.tag_ids
            );
        }
        if i >= START {
            poses += usize::from(pose.is_some());
            with_tags += usize::from(!pipeline.detections.is_empty());
            for d in &pipeline.detections {
                *found.entry(d.id).or_insert(0) += 1;
            }
        }
        let next = t + 2.0 * pipeline.cfg.frame_period_s;
        strips.push_back(pipeline.next_strip(next, next).0);
    }
    assert_eq!(poses, with_tags, "every frame with a tag gives a pose");
    found
}

#[test]
fn two_tags_too_far_apart_for_one_strip() {
    let half = (FRAMES - START) / 2;
    let runs = std::thread::scope(|s| {
        [
            (false, None),
            (true, None),
            (true, Some(1)),
            (true, Some(2)),
        ]
        .map(|(alternate, hidden)| s.spawn(move || drive(alternate, hidden)))
        .map(|run| run.join().unwrap())
    });
    let [off, on, only_2, only_1] = runs;
    assert_eq!(off.len(), 1, "{off:?}");
    assert_eq!(on, BTreeMap::from([(1, half), (2, half)]));
    // The one that is missing costs a few frames now and then
    for (frames, id) in [(only_2, 2), (only_1, 1)] {
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert!(frames[&id] >= 2 * half - 15, "{frames:?}");
    }
}
