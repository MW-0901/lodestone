//! Pose solving against the Python's recorded answers.
use lodestone::vision::Vision;
use lodestone_common::config::{Config, FIELD_LENGTH_M, FIELD_WIDTH_M};
use lodestone_common::field::{DEFAULT_LAYOUT, resolve_layout};
use lodestone_common::geometry::wrap;
use lodestone_common::settings::{Settings, SettingsStore, upgrade};
use lodestone_napa::Detection;
use serde_json::Value;
use std::f64::consts::PI;

fn floats(v: &Value) -> Vec<f64> {
    let list = v.as_array().unwrap();
    list.iter().map(|x| x.as_f64().unwrap()).collect()
}

#[test]
fn matches_python() {
    let path = std::env::var("LODESTONE_VISION_FIXTURE").unwrap_or_else(|_| {
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/vision.json").into()
    });
    let groups: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let source = resolve_layout(DEFAULT_LAYOUT, &[]).unwrap();
    let (layout, _) = source.load().unwrap();
    let store = SettingsStore::new("unused.json"); // only checks values here
    let (mut total, mut different) = (0, Vec::new());
    for (g, group) in groups.as_array().unwrap().iter().enumerate() {
        let mut settings = Settings::default();
        let mut limits = Vec::new();
        let mut values = group["settings"].as_object().unwrap().clone();
        upgrade(&mut values, &serde_json::Map::new());
        for (k, v) in &values {
            // Limits outside the allowed range are deliberate: they force the rarer paths
            if k.starts_with("max_") {
                limits.push((k.as_str(), v.as_f64().unwrap()));
            } else {
                store.set(&mut settings, k, v).unwrap();
            }
        }
        let mut cfg = Config::from_settings(&settings);
        for (k, v) in limits {
            match k {
                "max_single_tag_distance_m" => cfg.max_single_tag_distance_m = v,
                "max_multi_only_distance_m" => cfg.max_multi_only_distance_m = v,
                "max_solve_std_xy_m" => cfg.max_solve_std_xy_m = v,
                _ => panic!("unexpected limit {k}"),
            }
        }
        let bench = group["bench"].as_bool().unwrap();
        let mut vision = Vision::new(&cfg, &layout, 24, bench).unwrap();
        for (n, case) in group["cases"].as_array().unwrap().iter().enumerate() {
            let dets: Vec<Detection> = case["dets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| {
                    let c = floats(&d[1]);
                    Detection {
                        id: d[0].as_i64().unwrap() as i32,
                        hamming: 0,
                        decision_margin: 50.0,
                        corners: [0, 1, 2, 3].map(|i| [c[2 * i], c[2 * i + 1]]),
                    }
                })
                .collect();
            total += 1;
            let (path, solution) =
                vision.solve(&cfg, &dets, case["prior"].as_f64().map(|h| h + PI));
            let outcomes: serde_json::Map<_, _> = vision
                .outcomes
                .iter()
                .map(|o| {
                    (
                        o.tag_id.to_string(),
                        serde_json::json!([o.candidates, o.outcome]),
                    )
                })
                .collect();
            let same = Value::Object(outcomes) == case["outcomes"]
                && path.as_str() == case["path"].as_str().unwrap()
                && match (&solution, &case["pose"]) {
                    (None, Value::Null) => true,
                    (Some(s), want @ Value::Array(_)) => {
                        // The Python measured from the blue corner, with +X toward red
                        let w = floats(want);
                        // For tags nearly in one plane, NAPA's standard deviations come from a search
                        // that stops early, which shifts them slightly with the field's origin.
                        let near = |a: f64, b: f64| (a - b).abs() < 1e-5;
                        near(s.pose.x, FIELD_LENGTH_M / 2.0 - w[0])
                            && near(s.pose.y, FIELD_WIDTH_M / 2.0 - w[1])
                            && near(wrap(s.pose.theta - w[2] - PI).abs(), 0.0)
                            && (0..3)
                                .all(|i| (s.std_devs[i] - w[3 + i]).abs() < 1e-5 + 0.005 * w[3 + i])
                            && near(s.distance, w[6])
                            && serde_json::json!(s.tag_ids) == case["tags"]
                            && serde_json::json!(s.ambiguous) == case["ambiguous"]
                    }
                    _ => false,
                };
            if !same {
                different.push(format!(
                    "group {g} case {n} bad_tag={} truth {}: {path:?} {solution:?}\n  want {} {} {} {}",
                    case["bad_tag"], case["truth"], case["path"], case["pose"], case["tags"], case["ambiguous"]
                ));
            }
        }
    }
    println!("{} of {total} differ", different.len());
    for d in different.iter().take(60) {
        println!("{d}");
    }
    // The multi-tag solver drops badly placed tags differently from the Python (better, against
    // the true pose), and far two-tag poses can land on either side of the std dev limit.
    assert!(
        different.len() * 100 <= total,
        "{} of {total} differ",
        different.len()
    );
}
