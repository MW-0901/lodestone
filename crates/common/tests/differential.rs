//! Compares with reference results from the Python Lodestone started as.

use std::fs;
use std::path::{Path, PathBuf};

use lodestone_common::config::{self, Config, FIELD_LENGTH_M, FIELD_WIDTH_M, HOLD_TIMING};
use lodestone_common::field::{Layout, layout_info, parse_layout, visible_tags};
use lodestone_common::gate::TrackGate;
use lodestone_common::geometry::limelight_mount_to_robot_to_camera;
use lodestone_common::settings::{SettingError, SettingsStore, upgrade};
use lodestone_common::strip_timing::StripTiming;
use lodestone_common::tracker::{PosePredictor, StripTracker, TagRows};
use lodestone_common::{Pose2d, Settings};
use serde_json::{Value, json};

const TOL: f64 = 1e-9;

fn fixture(name: &str) -> Value {
    let dir = std::env::var_os("LODESTONE_FIXTURES").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"),
        PathBuf::from,
    );
    let text = fs::read_to_string(dir.join(name)).expect("fixture file");
    serde_json::from_str(&text).expect("fixture JSON")
}

fn list(v: &Value) -> &[Value] {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}"))
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

fn int(v: &Value) -> i32 {
    v.as_i64()
        .and_then(|v| v.try_into().ok())
        .unwrap_or_else(|| panic!("not an int: {v}"))
}

fn pose(v: &[Value]) -> Pose2d {
    Pose2d::new(num(&v[0]), num(&v[1]), num(&v[2]))
}

#[track_caller]
fn assert_close(got: impl IntoIterator<Item = f64>, want: &Value, what: &str) {
    let got: Vec<f64> = got.into_iter().collect();
    let want: Vec<f64> = list(want).iter().map(num).collect();
    assert_eq!(got.len(), want.len(), "{what}");
    for (g, w) in got.iter().zip(&want) {
        assert!(
            (g - w).abs() <= TOL * w.abs().max(1.0),
            "{what}: {got:?}, expected {want:?}"
        );
    }
}

fn temp_store(name: &str, imported: Option<&str>) -> (PathBuf, SettingsStore) {
    let dir = std::env::temp_dir().join(format!("lodestone-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let layouts = dir.join("layouts");
    fs::create_dir_all(&layouts).unwrap();
    if let Some(file) = imported {
        fs::write(layouts.join(file), "{}").unwrap();
    }
    let store = SettingsStore::new(dir.join("settings.json")).with_layout_dirs(vec![layouts]);
    (dir, store)
}

fn settings_from(v: &Value) -> Settings {
    let store = SettingsStore::new("unused.json").with_layout_dirs(vec![]);
    let mut settings = Settings::default();
    let mut values = v.as_object().unwrap().clone();
    upgrade(&mut values, &serde_json::Map::new());
    for (k, v) in &values {
        store.set(&mut settings, k, v).unwrap();
    }
    settings
}

fn config_from(v: &Value) -> Config {
    Config::from_settings(&settings_from(v))
}

#[test]
fn settings_match_python() {
    let f = fixture("settings.json");
    let (dir, store) = temp_store("differential", f["imported_layout"].as_str());

    let mut payload = serde_json::to_value(store.payload()).unwrap();
    payload["path"] = json!("");
    // Newer than the Python program that these came from
    let newer = ["known_heading", "alternate_strips"];
    for part in ["values", "defaults"] {
        let part = payload[part].as_object_mut().unwrap();
        part.retain(|key, _| !newer.contains(&key.as_str()));
    }
    let schema = payload["schema"].as_array_mut().unwrap();
    schema.retain(|s| !newer.iter().any(|key| s["key"] == *key));
    for s in schema {
        s.as_object_mut().unwrap().remove("scope").unwrap();
    }
    assert_eq!(payload, f["payload"]);
    // Same key order too, in the schema and in each entry
    let keys = |v: &Value| -> Vec<String> {
        list(&v["schema"])
            .iter()
            .map(|s| s["key"].as_str().unwrap().into())
            .collect()
    };
    assert_eq!(keys(&payload), keys(&f["payload"]));
    assert_eq!(Settings::default().restart_hash(), f["default_hash"]);

    for case in list(&f["validate"]) {
        let (key, input) = (case[0].as_str().unwrap(), &case[1]);
        match store.validate(key, input) {
            Ok(v) => {
                // The Python keeps `true` and 1.0 where a choice is 1; here it becomes 1
                let same = v == case[2] || (v.is_i64() && key == "hold_mode" && !case[2].is_null());
                assert!(same, "{key} {input}: {v}, expected {case}");
            }
            Err(e) => assert_eq!(e.to_string(), case[3], "{key} {input}"),
        }
    }
    for case in list(&f["load"]) {
        fs::write(store.path(), case["text"].as_str().unwrap()).unwrap();
        let s = store.load();
        let changed: serde_json::Map<_, _> = s
            .changed_keys(&Settings::default())
            .into_iter()
            .map(|k| (k.to_string(), s.get(k).unwrap()))
            .collect();
        assert_eq!(Value::Object(changed), case["changed"], "{}", case["text"]);
        assert_eq!(s.restart_hash(), case["hash"], "{}", case["text"]);
        store.save(&s).unwrap();
        assert_eq!(fs::read_to_string(store.path()).unwrap(), case["saved"]);
        assert_eq!(store.load(), s);
    }
    assert_eq!(
        store.validate("nope", &json!(1)),
        Err(SettingError::Unknown)
    );
    fs::remove_dir_all(dir).unwrap();
}

fn config_values(c: &Config) -> Vec<(&'static str, Vec<f64>)> {
    let row_major3 = c.camera_matrix.transpose().iter().copied().collect();
    let row_major4 =
        |m: &nalgebra::Matrix4<f64>| m.transpose().iter().copied().collect::<Vec<f64>>();
    vec![
        ("exposure_s", vec![c.exposure_s]),
        ("vblank_rows", vec![c.vblank_rows as f64]),
        ("frame_period_s", vec![c.frame_period_s]),
        ("latch_guard_s", vec![c.latch_guard_s]),
        ("camera_matrix", row_major3),
        ("distortion", c.distortion.to_vec()),
        ("robot_to_camera", row_major4(&c.robot_to_camera)),
        ("camera_to_robot", row_major4(&c.camera_to_robot)),
        ("camera_height_m", vec![c.camera_height_m]),
        ("tag_size_m", vec![c.tag_size_m]),
        ("track_margin_px", vec![c.track_margin_px as f64]),
        ("move_hysteresis_px", vec![c.move_hysteresis_px as f64]),
        (
            "strip_centering",
            vec![f64::from(u8::from(c.strip_centering))],
        ),
        ("coast_frames", vec![c.coast_frames as f64]),
        (
            "reacquire_wait_frames",
            vec![c.reacquire_wait_frames as f64],
        ),
        ("target_tolerance_px", vec![c.target_tolerance_px as f64]),
        ("max_reacquire_distance_m", vec![c.max_reacquire_distance_m]),
        (
            "sweep_positions",
            c.sweep_positions.iter().map(|&v| f64::from(v)).collect(),
        ),
        (
            "max_single_tag_distance_m",
            vec![c.max_single_tag_distance_m],
        ),
        (
            "max_multi_only_distance_m",
            vec![c.max_multi_only_distance_m],
        ),
        ("max_solve_std_xy_m", vec![c.max_solve_std_xy_m]),
        ("std_floor_xy_m", vec![c.std_floor_xy_m]),
        ("std_per_m_single", vec![c.std_per_m_single]),
        ("std_single_tag_per_m2", vec![c.std_single_tag_per_m2]),
        ("std_per_m_multi", vec![c.std_per_m_multi]),
        ("std_floor_theta_rad", vec![c.std_floor_theta_rad]),
        ("gate_stale_s", vec![c.gate_stale_s]),
        ("gate_pos_tol_m", vec![c.gate_pos_tol_m]),
        ("gate_hdg_tol_rad", vec![c.gate_hdg_tol_rad]),
        ("gate_max_speed", vec![c.gate_max_speed]),
        ("gate_max_omega", vec![c.gate_max_omega]),
        ("gate_confirm", vec![c.gate_confirm as f64]),
        (
            "gate_new_track_confirm",
            vec![c.gate_new_track_confirm as f64],
        ),
        (
            "disabled_tags",
            c.disabled_tags.iter().map(|&v| f64::from(v)).collect(),
        ),
    ]
}

#[test]
fn config_matches_python() {
    let f = fixture("config.json");
    let c = &f["constants"];
    for (name, v) in [
        ("SENSOR_W", f64::from(config::SENSOR_W)),
        ("SENSOR_H", f64::from(config::SENSOR_H)),
        ("ROW_TIME_S", config::ROW_TIME_S),
        ("STRIP_H", f64::from(config::STRIP_H)),
        ("STRIP_Y_MAX", f64::from(config::STRIP_Y_MAX)),
        ("READOUT_S", config::READOUT_S),
        ("LATCH_MARGIN_S", config::LATCH_MARGIN_S),
        ("FIELD_LENGTH_M", config::FIELD_LENGTH_M),
        ("FIELD_WIDTH_M", config::FIELD_WIDTH_M),
        ("RECENTER_FRACTION", config::RECENTER_FRACTION),
        ("STD_DEV_INFLATION", config::STD_DEV_INFLATION),
        ("MIN_XY_STD_DEV", config::MIN_XY_STD_DEV),
        ("MIN_THETA_STD_DEV", config::MIN_THETA_STD_DEV),
        ("STD_RATE_SCALE", config::STD_RATE_SCALE),
    ] {
        assert_eq!(v, num(&c[name]), "{name}");
    }
    for (h, want) in HOLD_TIMING.iter().zip(list(&c["HOLD"])) {
        assert_eq!(
            json!([h.latch_offset_s, h.i2c_write_s, h.latch_pre_guard_s]),
            *want
        );
    }
    let check = |c: &Config, want: &Value| {
        let values = config_values(c);
        assert_eq!(values.len(), want.as_object().unwrap().len());
        for (name, v) in values {
            assert_close(v, &want[name], name);
        }
    };
    for case in list(&f["cases"]) {
        let mut c = config_from(&case["settings"]);
        check(&c, &case["expect"]);
        c.apply_live(&settings_from(&case["live"]));
        check(&c, &case["after_live"]);
    }
}

/// The Python used the field coordinates from before 2027: from the blue alliance's corner, with +X
/// toward the red alliance.
fn old_pose(v: &[Value]) -> Pose2d {
    let p = pose(v);
    Pose2d::new(
        FIELD_LENGTH_M / 2.0 - p.x,
        FIELD_WIDTH_M / 2.0 - p.y,
        p.theta + std::f64::consts::PI,
    )
}

/// The same for a 4x4 by rows, on a field of this size.
fn old_transform(m: &Value, [length, width]: [f64; 2]) -> Value {
    let mut m: Vec<f64> = list(m).iter().map(num).collect();
    m[3] -= length / 2.0;
    m[7] -= width / 2.0;
    m[..8].iter_mut().for_each(|v| *v = -*v);
    json!(m)
}

#[test]
fn field_matches_python() {
    let f = fixture("field.json");
    for case in list(&f["files"]) {
        let (name, text) = (
            case["name"].as_str().unwrap(),
            case["text"].as_str().unwrap(),
        );
        match (parse_layout(name, text), case["tags"].as_array()) {
            (Ok((layout, info)), Some(want)) => {
                let size = info.field_m.unwrap_or([FIELD_LENGTH_M, FIELD_WIDTH_M]);
                assert_eq!(layout.len(), want.len(), "{text}");
                for (tag, want) in layout.tags().iter().zip(want) {
                    assert_eq!(tag.id, int(&want[0]));
                    let want = old_transform(&want[1], size);
                    assert_close(tag.field_to_tag.transpose().iter().copied(), &want, text);
                }
            }
            (Err(_), None) => {}
            (got, _) => panic!("{got:?} for {case}"),
        }
        let info = layout_info(name, text)
            .ok()
            .map(|i| serde_json::to_value(i).unwrap());
        assert_eq!(info.unwrap_or_default(), case["info"], "{text}");
    }
    for case in list(&f["mounts"]) {
        let v: Vec<f64> = list(&case[0]).iter().map(num).collect();
        let m = limelight_mount_to_robot_to_camera(v[0], v[1], v[2], v[3], v[4], v[5]);
        assert_close(m.transpose().iter().copied(), &case[1], "mount");
    }
    let layout = default_layout();
    let mut cfg = config_from(&json!({"fx": 951.7, "fy": 950.2, "cx": 641.3, "cy": 402.8}));
    for case in list(&f["views"]) {
        let m: Vec<f64> = list(&case["mount"]).iter().map(num).collect();
        cfg.robot_to_camera =
            limelight_mount_to_robot_to_camera(m[0], m[1], m[2], m[3], m[4], m[5]);
        let field_to_cam = old_pose(list(&case["pose"])).to_matrix() * cfg.robot_to_camera;
        let max = &case["max"];
        let got = visible_tags(&cfg, &layout, &field_to_cam, num(&max[0]), num(&max[1]));
        let want = list(&case["tags"]);
        assert_eq!(got.len(), want.len(), "{case}");
        for (t, want) in got.iter().zip(want) {
            assert_eq!(
                json!([t.tag_id, t.fully_in_frame]),
                json!([want[0], want[1]])
            );
            let mut v: Vec<f64> = t.corners.iter().flat_map(|c| [c.x, c.y]).collect();
            v.extend([t.distance, t.top, t.bottom, t.side_px]);
            assert_close(v, &want[2], "visible tag");
        }
    }
}

fn default_layout() -> Layout {
    use lodestone_common::field::{DEFAULT_LAYOUT, resolve_layout};
    resolve_layout(DEFAULT_LAYOUT, &[])
        .unwrap()
        .load()
        .unwrap()
        .0
}

#[test]
fn gate_matches_python() {
    for (n, seq) in list(&fixture("gate.json")).iter().enumerate() {
        let cfg = config_from(&seq["settings"]);
        let mut gate = TrackGate::new();
        for (i, (step, code)) in list(&seq["steps"])
            .iter()
            .zip(list(&seq["codes"]))
            .enumerate()
        {
            let step = list(step);
            let got = gate.check(&cfg, num(&step[0]), pose(&step[1..]));
            assert_eq!(got.as_str(), code, "sequence {n} step {i}");
        }
        assert_eq!(
            json!([gate.rejected, gate.resets]),
            json!([seq["rejected"], seq["resets"]])
        );
        assert_eq!(gate.pending_count(), int(&seq["pending"]) as usize);
        let last = gate
            .last_accepted()
            .map(|(t, p)| json!([t, p.x, p.y, p.theta]));
        assert_eq!(last.unwrap_or_default(), seq["last"]);
    }
}

#[test]
fn predictor_matches_python() {
    for ops in list(&fixture("predictor.json")) {
        let mut p = PosePredictor::new();
        for op in list(ops) {
            match op[0].as_str().unwrap() {
                "robot" => p.add_robot_pose(num(&op[1][0]), pose(&list(&op[1])[1..])),
                "own" => p.set_own(num(&op[1][0]), pose(&list(&op[1])[1..])),
                _ => match p.predict(num(&op[1])) {
                    Some((got, source)) => {
                        assert_eq!(source.as_str(), op[3], "{op}");
                        assert_close([got.x, got.y, got.theta], &op[2], "prediction");
                    }
                    None => assert!(op[2].is_null(), "{op}"),
                },
            }
        }
    }
}

#[test]
fn tracker_matches_python() {
    let layout = default_layout();
    for (n, seq) in list(&fixture("tracker.json")).iter().enumerate() {
        let cfg = config_from(&seq["settings"]);
        let mut tracker = StripTracker::new(&cfg, &layout, i64::from(int(&seq["min_tag_px"])));
        for (i, (step, want)) in list(&seq["steps"])
            .iter()
            .zip(list(&seq["expect"]))
            .enumerate()
        {
            if let Some(tags) = step[1].as_array() {
                let row = |d: &Value| TagRows {
                    tag_id: int(&d[0]),
                    top: num(&d[1]),
                    bottom: num(&d[2]),
                    side_px: num(&d[3]),
                };
                let tags: Vec<TagRows> = tags.iter().map(row).collect();
                let useful = step[2].as_bool().unwrap();
                tracker.on_frame(&cfg, num(&step[0]), tracker.y, &tags, useful);
            }
            let y =
                tracker.next_strip(&cfg, num(&step[3]), step[4].as_array().map(|p| old_pose(p)));
            assert_eq!(
                json!([y, tracker.state() as i32]),
                *want,
                "sequence {n} step {i}"
            );
        }
    }
}

#[test]
fn strip_timing_matches_python() {
    for case in list(&fixture("timing.json")) {
        let a: Vec<f64> = list(&case["args"]).iter().map(num).collect();
        let mut timing = StripTiming::new(a[0] as i32, a[1], a[2], a[3], a[4]);
        for op in list(&case["ops"]) {
            match op[0].as_str().unwrap() {
                "move" => timing.record_move(num(&op[1]), int(&op[2])),
                "strip" => assert_eq!(json!(timing.strip_for(num(&op[1]))), op[2], "{op}"),
                _ => {
                    let (now, last, period) = (num(&op[1]), op[2].as_f64(), num(&op[3]));
                    let delay = timing.write_delay(now, last, period);
                    let next = timing.next_applicable_ts(now, last, period);
                    assert!((delay - num(&op[4])).abs() < TOL, "{op}: {delay}");
                    assert!((next - num(&op[5])).abs() < TOL, "{op}: {next}");
                }
            }
        }
    }
}
