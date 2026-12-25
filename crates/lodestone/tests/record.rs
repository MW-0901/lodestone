//! What `lodestone run` records, from a short made-up replay.
use flate2::read::GzDecoder;
use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::Command;

fn csv(path: &Path) -> Vec<Vec<String>> {
    let mut text = String::new();
    let file = fs::File::open(path).unwrap();
    GzDecoder::new(file).read_to_string(&mut text).unwrap();
    let row = |l: &str| l.split(',').map(str::to_string).collect::<Vec<_>>();
    let rows: Vec<_> = text.lines().map(row).collect();
    let columns = rows[0].len();
    assert!(rows.iter().all(|r| r.len() == columns), "{path:?}");
    rows
}

#[test]
fn a_run_is_recorded() {
    let dir = std::env::temp_dir().join(format!("lodestone-record-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let data = dir.join("data");
    let settings = dir.join("settings.json");
    fs::write(&settings, json!({"data_dir": data}).to_string()).unwrap();
    // Two gray strips
    let mut replay = b"LDRP\x02\0\0\0".to_vec();
    for y in [100i32, 400] {
        replay.extend(y.to_le_bytes());
        replay.extend(vec![90u8; 1280 * 300]);
    }
    fs::write(dir.join("gray.ldrp"), replay).unwrap();
    let run = |more: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_lodestone"))
            .args(["run", "--bench", "--no-web", "--seconds", "1.6", "--replay"])
            .arg(dir.join("gray.ldrp"))
            .args(more)
            .env("LODESTONE_SETTINGS", &settings)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["--no-record"]);
    assert!(!data.exists());
    run(&[]);

    let read = |p: &Path| -> Value { serde_json::from_slice(&fs::read(p).unwrap()).unwrap() };
    let index = read(&data.join("index.jsonl"));
    let run = data.join(index["dir"].as_str().unwrap());
    assert!(run.to_str().unwrap().ends_with("-replay"));
    let summary = read(&run.join("summary.json"));
    assert_eq!(summary["end_reason"], "seconds");
    assert_eq!(summary["snapshots"], 0);
    let meta = read(&run.join("meta.json"));
    assert_eq!(
        (&meta["bench"], &meta["settings"]["data_dir"]),
        (&json!(true), &json!(data))
    );

    let frames = csv(&run.join("frames-000.csv.gz"));
    assert_eq!(summary["frames"], frames.len() - 1);
    let column = |name: &str| frames[0].iter().position(|c| c == name).unwrap();
    assert!(
        frames[1..]
            .iter()
            .all(|r| r[column("ndet")] == "0" && r[column("pub")] == "0")
    );
    assert!(frames[1..].iter().any(|r| r[column("strip_y")] == "400"));
    assert_eq!(csv(&run.join("dets-000.csv.gz")).len(), 1);
    assert_eq!(csv(&run.join("system.csv.gz")).len(), 2);
    let events = fs::read_to_string(run.join("events.jsonl")).unwrap();
    let kind = |l: &str| serde_json::from_str::<Value>(l).unwrap()["kind"].clone();
    let kinds: Vec<_> = events.lines().map(kind).collect();
    assert_eq!(kinds.first().unwrap(), "session_start");
    assert_eq!(kinds.last().unwrap(), "session_end");
    let readme = fs::read_to_string(data.join("README.md")).unwrap();
    assert!(
        readme.contains("| `strip_y` |") && !readme.contains("}\n"),
        "{readme}"
    );
    fs::remove_dir_all(dir).unwrap();
}
