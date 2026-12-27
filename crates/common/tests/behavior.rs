//! The Python's unit tests for these modules, and checks
//! of the settings file that need no reference.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::f64::consts::{FRAC_PI_2, PI};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use lodestone_common::config::{Config, FIELD_LENGTH_M, FIELD_WIDTH_M, HOLD_TIMING, STRIP_H};
use lodestone_common::field::{
    DEFAULT_LAYOUT, Layout, LayoutSource, ProjectedTag, available_layouts, parse_layout,
    resolve_layout, visible_tags,
};
use lodestone_common::gate::{TrackGate, model_std_devs};
use lodestone_common::settings::SettingsStore;
use lodestone_common::strip_timing::StripTiming;
use lodestone_common::tracker::{PosePredictor, PoseSource, StripTracker, TagRows, TrackerState};
use lodestone_common::{Pose2d, Settings};
use serde_json::json;

fn default_layout() -> Layout {
    resolve_layout(DEFAULT_LAYOUT, &[])
        .unwrap()
        .load()
        .unwrap()
        .0
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lodestone-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn strip_timing_guard_band() {
    let mut st = StripTiming::new(100, 0.001, 0.00015, 0.0, 0.00025);
    st.record_move(10.0, 200); // applies to frames with ts >= 10.001
    assert_eq!(st.strip_for(10.0005), Some(100));
    assert_eq!(st.strip_for(10.0010), None);
    assert_eq!(st.strip_for(10.00105), None);
    assert_eq!(st.strip_for(10.0012), Some(200));
    st.record_move(10.002, 300);
    assert_eq!(st.strip_for(10.0025), Some(200));
    assert_eq!(st.strip_for(10.0040), Some(300));

    // A write that would land within the guard of a boundary waits past it
    let period = Config::default().frame_period_s;
    let last_ts = 20.0;
    for k in 0..200 {
        let now = last_ts + f64::from(k) * period / 200.0;
        let delay = st.write_delay(now, Some(last_ts), period);
        let done = now + delay + 0.00025;
        for n in 1..4 {
            let boundary = last_ts + f64::from(n) * period - 0.001;
            assert!((done - boundary).abs() >= 0.00015 - 1e-9, "{k} {n} {delay}");
        }
        assert!(delay <= 2.0 * 0.00015 + 1e-4);
    }
}

/// Hold 2: a write that starts before the last move took effect cancels it.
#[test]
fn group_launch_moves_wait_for_each_other() {
    let cfg = Config::default();
    let hold = HOLD_TIMING[2];
    let (period, last_ts) = (cfg.frame_period_s, 20.0);
    for k in 0..400 {
        let written = last_ts + (f64::from(k) / 400.0 - 1.0) * period;
        let mut st = StripTiming::for_hold_mode(&cfg, 2, None, 100).unwrap();
        st.record_move(written, 200);
        let latched = (-1..3)
            .map(|n| last_ts + f64::from(n) * period - hold.latch_offset_s)
            .find(|&t| t >= written)
            .unwrap();
        for now in [written.max(last_ts), last_ts + 0.5 * period] {
            let delay = st.write_delay(now, Some(last_ts), period);
            assert!((0.0..2.0 * period).contains(&delay), "{k} {delay}");
            assert!(now + delay >= latched, "{k} {delay}");
            let first = st.next_applicable_ts(now, Some(last_ts), period);
            assert!(first >= now + delay + hold.i2c_write_s + hold.latch_offset_s);
        }
    }
}

/// Real OV9281, hold 0: negative offset, and no write may complete in
/// (boundary - pre_guard, boundary + guard), where the first new frame can glitch.
#[test]
fn strip_timing_avoids_the_glitch_window() {
    let cfg = Config::default();
    let st = StripTiming::for_hold_mode(&cfg, 0, None, 100).unwrap();
    let hold = HOLD_TIMING[0];
    let (offset, guard, pre) = (hold.latch_offset_s, 0.00015, hold.latch_pre_guard_s);
    let (period, last_ts) = (cfg.frame_period_s, 20.0);
    let frame = |n: i32| last_ts + f64::from(n) * period;
    let mut worst: f64 = 0.0;
    for k in 0..400 {
        let now = last_ts + f64::from(k) * period / 400.0;
        let delay = st.write_delay(now, Some(last_ts), period);
        let done = now + delay + hold.i2c_write_s;
        for n in 0..5 {
            let b = frame(n) - offset;
            assert!(
                !(b - pre - 1e-9 < done && done < b + guard - 1e-9),
                "{k} {n} {delay}"
            );
        }
        worst = worst.max(delay);
        let first = (1..6)
            .map(frame)
            .find(|ts| *ts >= done + offset + guard - 1e-9)
            .unwrap();
        assert!(
            (st.next_applicable_ts(now, Some(last_ts), period) - first).abs() < 1e-9,
            "{k}"
        );
    }
    assert!(0.0 < worst && worst <= pre + guard + 1e-4);
    assert!(StripTiming::for_hold_mode(&cfg, 3, None, 100).is_none());
}

#[test]
fn gate_rejects_outliers_and_follows_real_jumps() {
    let cfg = Config::default();
    let mut g = TrackGate::new();
    let dt = 0.0025;
    let mut check = |i: i32, x, y, th| {
        g.check(&cfg, f64::from(i) * dt, Pose2d::new(x, y, th))
            .accepted()
    };
    let start: Vec<bool> = (0..5)
        .map(|i| check(i, 1.0 + 0.004 * f64::from(i), 2.0, 0.1))
        .collect();
    assert_eq!(start, [false, false, true, true, true]);
    assert!(!check(5, 1.8, 2.0, 0.1)); // single outlier
    assert!(check(6, 1.024, 2.0, 0.1));
    let jump: Vec<bool> = (7..12).map(|i| check(i, 3.0, 3.0, 0.5)).collect();
    assert_eq!(jump, [false, false, false, true, true]);
    assert_eq!((g.rejected, g.resets), (6, 1));

    // Two alternating hypotheses never confirm the wrong one
    let mut g = TrackGate::new();
    for i in 0..13 {
        let x = if i >= 3 && i % 2 == 1 { 2.0 } else { 1.0 };
        let ok = g
            .check(&cfg, f64::from(i) * dt, Pose2d::new(x, 1.0, 0.0))
            .accepted();
        assert_eq!(ok, i >= 2 && x == 1.0, "{i}");
    }
}

#[test]
fn std_devs_have_a_floor() {
    assert_eq!(model_std_devs(0.001, 0.2, 0.001), [0.01, 0.2, 0.005]);
    assert!(model_std_devs(f64::NAN, 0.2, 0.1)[0].is_nan()); // not hidden by the floor
}

#[test]
fn predictor_anchors_robot_motion_to_own_fix() {
    let mut p = PosePredictor::new();
    // Odometry says it moved +1 m in its own x while turning 90 deg, but its absolute
    // pose is offset (a fault); the own fix anchors the absolute pose
    p.add_robot_pose(0.0, Pose2d::new(10.0, 10.0, 0.0));
    p.add_robot_pose(0.1, Pose2d::new(11.0, 10.0, FRAC_PI_2));
    p.set_own(0.0, Pose2d::new(2.0, 3.0, FRAC_PI_2));
    let (pose, source) = p.predict(0.1).unwrap();
    assert_eq!(source, PoseSource::Own);
    assert!((pose.x - 2.0).abs() < 1e-9 && (pose.y - 4.0).abs() < 1e-9);
    assert!((pose.theta.abs() - PI).abs() < 1e-9);
    // Own fix too old -> robot pose; robot pose too old -> nothing
    p.add_robot_pose(0.5, Pose2d::new(11.0, 11.0, FRAC_PI_2));
    let (pose, source) = p.predict(0.5).unwrap();
    assert_eq!(source, PoseSource::Robot);
    assert!((pose.y - 11.0).abs() < 1e-9);
    assert!(
        p.predict(0.5 + PosePredictor::ROBOT_MAX_AGE_S + 0.01)
            .is_none()
    );
}

#[test]
fn tracker_sweeps_until_a_useful_frame() {
    let cfg = Config::default();
    let mut tr = StripTracker::new(&cfg, &default_layout(), 24);
    let mut seen = BTreeSet::new();
    let mut t = 0.0;
    for _ in 0..40 {
        let y = tr.next_strip(&cfg, t, None);
        seen.insert(y);
        tr.on_frame(&cfg, t, y, &[], false);
        t += cfg.frame_period_s;
    }
    assert_eq!(tr.state(), TrackerState::Sweep);
    assert!(cfg.sweep_positions.iter().all(|y| seen.contains(y)));
    // Detections that don't give a pose don't count as found
    let far = [TagRows {
        tag_id: 5,
        top: 300.0,
        bottom: 330.0,
        side_px: 26.0,
    }];
    for _ in 0..10 {
        tr.on_frame(&cfg, t, tr.y, &far, false);
        tr.next_strip(&cfg, t, None);
        t += cfg.frame_period_s;
    }
    assert!(matches!(
        tr.state(),
        TrackerState::Sweep | TrackerState::Reacquire
    ));
    tr.on_frame(&cfg, t, tr.y, &far, true);
    tr.next_strip(&cfg, t, None);
    assert_eq!(tr.state(), TrackerState::Tracking);
}

#[test]
fn tracker_centers_the_strip() {
    let mut cfg = Config::default();
    let t = cfg.frame_period_s;
    let tag = |top, bottom| {
        [TagRows {
            tag_id: 7,
            top,
            bottom,
            side_px: 40.0,
        }]
    };
    for centering in [true, false] {
        cfg.strip_centering = centering;
        let mut tr = StripTracker::new(&cfg, &default_layout(), 24);
        tr.y = 200;
        tr.on_frame(&cfg, 0.0, 200, &tag(455.0, 495.0), true); // 5 px from the bottom edge
        let y = tr.next_strip(&cfg, 2.0 * t, None);
        if !centering {
            assert_eq!(i64::from(y), 495 + cfg.track_margin_px - i64::from(STRIP_H));
            continue;
        }
        assert!((y + STRIP_H / 2 - 475).abs() <= 1, "{y}");
        // Drift 20 px over a few frames: inside the deadband, no move
        for (k, c) in (1..).zip([477.0, 481.0, 485.0, 489.0, 493.0]) {
            tr.on_frame(&cfg, f64::from(k) * t, y, &tag(c - 20.0, c + 20.0), true);
            assert_eq!(tr.next_strip(&cfg, f64::from(k + 2) * t, None), y);
        }
    }
}

/// How many of 360 frames each tag is in, for a robot that stands still. Moves land two frames
/// later, as they do on the camera.
fn follow(cfg: &Config, robot: Pose2d, blocked: &[i32]) -> BTreeMap<i32, usize> {
    let layout = default_layout();
    let camera = robot.to_matrix() * cfg.robot_to_camera;
    let mut in_view = visible_tags(cfg, &layout, &camera, 6.0, 75.0);
    in_view.retain(|s| s.fully_in_frame && s.side_px >= 24.0 && !blocked.contains(&s.tag_id));
    let mut tr = StripTracker::new(cfg, &layout, 24);
    let mut strips = VecDeque::from([tr.y, tr.y]);
    let mut frames = BTreeMap::new();
    for i in 0..400 {
        let t = f64::from(i) * cfg.frame_period_s;
        let y = strips.pop_front().unwrap();
        let inside =
            |s: &&ProjectedTag| s.top >= f64::from(y) && s.bottom <= f64::from(y + STRIP_H);
        let tags: Vec<TagRows> = in_view
            .iter()
            .filter(inside)
            .map(|s| TagRows {
                tag_id: s.tag_id,
                top: s.top,
                bottom: s.bottom,
                side_px: s.side_px,
            })
            .collect();
        let good = !tags.is_empty();
        tr.on_frame(cfg, t, y, &tags, good);
        tr.check_other(cfg, t, y, &tags, good);
        if i >= 40 {
            for d in &tags {
                *frames.entry(d.tag_id).or_insert(0) += 1;
            }
        }
        strips.push_back(tr.next_strip(cfg, t + 2.0 * cfg.frame_period_s, Some(robot)));
    }
    frames
}

#[test]
fn tracker_alternates_between_tags_that_dont_fit_together() {
    let mut s = Settings {
        fx: 951.7,
        fy: 951.7,
        mount_pitch: 30.0,
        mount_up: 0.5,
        ..Default::default()
    };
    // Tags 9 and 10 are too far apart for one strip
    let robot = Pose2d::new(-5.2705, -0.5345, 60f64.to_radians());
    let off = Config::from_settings(&s);
    s.alternate_strips = true;
    let on = Config::from_settings(&s);
    assert_eq!(follow(&off, robot, &[]).len(), 1);
    assert_eq!(
        follow(&on, robot, &[]),
        BTreeMap::from([(9, 180), (10, 180)])
    );
    // Something is in front of one: nearly all frames go to the other, whichever it is
    for (blocked, seen) in [(9, 10), (10, 9)] {
        let frames = follow(&on, robot, &[blocked]);
        assert_eq!(frames.len(), 1);
        assert!(frames[&seen] >= 340, "{frames:?}");
    }
    assert!(follow(&on, robot, &[9, 10]).is_empty());

    // A pipeline that is behind doesn't move, wherever the strip is
    let mut tr = StripTracker::new(&on, &default_layout(), 24);
    let camera = robot.to_matrix() * on.robot_to_camera;
    let in_view = visible_tags(&on, &default_layout(), &camera, 6.0, 75.0);
    let tag = in_view.iter().find(|s| s.tag_id == 10).unwrap();
    let tag = [TagRows {
        tag_id: 10,
        top: tag.top,
        bottom: tag.bottom,
        side_px: tag.side_px,
    }];
    let mut places = Vec::new();
    for i in 0..12 {
        let t = f64::from(i) * on.frame_period_s;
        tr.on_frame(&on, t, tr.y, &tag, true);
        tr.behind = i >= 4 && i % 4 < 2;
        let before = tr.y;
        places.push(tr.next_strip(&on, t, Some(robot)));
        assert!(i < 2 || (tr.y == before) == tr.behind, "{places:?}");
    }
}

/// The Python raises IndexError here.
#[test]
fn sweep_survives_a_shorter_list() {
    let mut cfg = Config::default();
    let mut tr = StripTracker::new(&cfg, &Layout::default(), 24);
    for i in 0..4 {
        tr.next_strip(&cfg, f64::from(i), None);
    }
    cfg.sweep_positions = vec![100, 400];
    let next: Vec<i32> = (4..8)
        .map(|i| tr.next_strip(&cfg, f64::from(i), None))
        .collect();
    assert_eq!(next, [100, 400, 100, 400]);
}

#[test]
fn layouts_are_found_by_name() {
    let dir = temp_dir("layouts");
    fs::create_dir_all(&dir).unwrap();
    let dirs = [dir.clone()];
    for name in ["mine.fmap", "field_z.csv", "notes.txt", ".csv"] {
        fs::write(dir.join(name), "").unwrap();
    }
    assert_eq!(
        available_layouts(&dirs),
        [DEFAULT_LAYOUT, "field_z.csv", "mine.fmap"]
    );
    let file = |name: &str| Some(LayoutSource::File(dir.join(name)));
    assert_eq!(resolve_layout("mine.fmap", &dirs), file("mine.fmap"));
    assert_eq!(
        resolve_layout(dir.join("x.json").to_str().unwrap(), &[]),
        file("x.json")
    );
    assert_eq!(resolve_layout("nope.fmap", &dirs), None);
    // An imported file wins over the built-in one of the same name
    assert!(matches!(
        resolve_layout(DEFAULT_LAYOUT, &dirs),
        Some(LayoutSource::Shipped { .. })
    ));
    fs::write(dir.join(DEFAULT_LAYOUT), "").unwrap();
    assert_eq!(resolve_layout(DEFAULT_LAYOUT, &dirs), file(DEFAULT_LAYOUT));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn broken_settings_files_give_defaults() {
    let dir = temp_dir("broken");
    let store = SettingsStore::new(dir.join("settings.json"));
    assert_eq!(store.load(), Settings::default()); // no folder
    fs::create_dir_all(&dir).unwrap();
    for bytes in [&b""[..], b"{\"fx\": 900", b"[1]", b"null", b"\xff\xfe"] {
        fs::write(store.path(), bytes).unwrap();
        assert_eq!(store.load(), Settings::default());
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn save_replaces_the_file_whole() {
    let dir = temp_dir("save");
    let store = SettingsStore::new(dir.join("new/settings.json"));
    let mut s = Settings::default();
    store.save(&s).unwrap(); // creates the folder
    assert_eq!(fs::read_to_string(store.path()).unwrap(), "{}\n");
    store.set(&mut s, "team", &json!(" 9999 ")).unwrap();
    store.set(&mut s, "fx", &json!(951)).unwrap();
    assert!(store.set(&mut s, "fy", &json!("far")).is_err());
    store.save(&s).unwrap();
    let text = fs::read_to_string(store.path()).unwrap();
    assert_eq!(text, "{\n  \"fx\": 951.0,\n  \"team\": \"9999\"\n}\n");
    assert_eq!(store.load(), s);
    let folder = store.path().parent().unwrap();
    assert_eq!(
        fs::read_dir(folder).unwrap().count(),
        1,
        "temporary files left behind"
    );
    assert_eq!(
        fs::metadata(store.path()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // A failed save leaves no temporary file
    let blocked = SettingsStore::new(folder.to_path_buf());
    assert!(blocked.save(&s).is_err());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn layout_folders_follow_the_settings_file() {
    let store = SettingsStore::new("/srv/a/../robot/settings.json");
    assert_eq!(store.layout_dirs()[0], PathBuf::from("/srv/robot/layouts"));
    assert_eq!(store.layout_dirs().len(), 2);
}

#[test]
fn both_kinds_of_wpilib_csv_give_the_same_tags() {
    // Tag 4 of 2025's field leaned forward by 30 degrees
    let old = "ID,X,Y,Z,Z-Rotation,X-Rotation\n4,365.2,241.64,73.54,0,30\n";
    let (length, width) = (FIELD_LENGTH_M / 0.0254, FIELD_WIDTH_M / 0.0254);
    let (x, y) = (length / 2.0 - 365.2, width / 2.0 - 241.64);
    let new = format!("ID,X,Y,Z,Z-Rotation,Y-Rotation\n4,{x},{y},73.54,180,30\n");
    let (old, info) = parse_layout("2025.csv", old).unwrap();
    assert_eq!(info.origin, "blue corner");
    let (new, info) = parse_layout("2027.csv", &new).unwrap();
    assert_eq!(info.origin, "field center");
    let [old, new] = [old, new].map(|l| l.get(4).unwrap().field_to_tag);
    assert!((old - new).amax() < 1e-9, "{old} {new}");
    // It faces red, which is -X, and down
    assert!((old[(0, 0)] + 30f64.to_radians().cos()).abs() < 1e-9);
    assert!((old[(2, 0)] + 0.5).abs() < 1e-9);
}

#[test]
fn both_kinds_of_wpilib_layout_give_the_same_tags() {
    // The first two tags of WPILib 2027's 2026-rebuilt-welded.json
    let new = r#"{"field-dimensions": {"length": 16.541, "width": 8.069}, "field-tags": [
        {"ID": 1, "pose": {
            "translation": {"x": -3.6074798000000112, "y": -3.3902756000000087, "z": 0.889},
            "rotation": {"quaternion": {"W": 1.0, "X": 0.0, "Y": 0.0, "Z": 0.0}}}},
        {"ID": 2, "pose": {
            "translation": {"x": -3.644919400000011, "y": -0.603540000000009, "z": 1.12395},
            "rotation": {"quaternion": {
                "W": -0.7071067811865475, "X": 0.0, "Y": 0.0, "Z": 0.7071067811865476}}}}]}"#;
    let (new, info) = parse_layout("2027.json", new).unwrap();
    assert_eq!(info.origin, "field center");
    let shipped = default_layout();
    for tag in new.tags() {
        let difference = tag.field_to_tag - shipped.get(tag.id).unwrap().field_to_tag;
        assert!(difference.amax() < 1e-6, "{difference}");
    }
}
