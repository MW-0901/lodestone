use super::*;
use flate2::{Compression, write::GzEncoder};
use std::io::Write;

const FRAMES: &str =
    "t,cap_us,skip,strip_y,state,tags,path,gate,pub,x,y,th,sx,dist,proc_ms,pose_lat_ms";

struct Files(tar::Builder<Vec<u8>>);

impl Files {
    fn add(&mut self, name: &str, contents: &[u8]) {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_cksum();
        let path = format!("20270102-030405/{name}");
        self.0.append_data(&mut header, path, contents).unwrap();
    }

    fn add_table(&mut self, name: &str, text: &str) {
        let mut zip = GzEncoder::new(Vec::new(), Compression::fast());
        zip.write_all(text.as_bytes()).unwrap();
        self.add(name, &zip.finish().unwrap());
    }

    fn open(self) -> Result<Playback> {
        Playback::read(std::io::Cursor::new(self.0.into_inner().unwrap()))
    }
}

fn files(meta: &str) -> Files {
    let mut files = Files(tar::Builder::new(Vec::new()));
    files.add("meta.json", meta.as_bytes());
    files
}

/// 4 s at 100 frames per second, driving along x at 1 m/s, 10 cm from where the robot says it is.
/// There's no tag from 1 to 2 s, and an unclear one from 3 to 3.5 s.
fn drive(meta: &str) -> Playback {
    let mut parts = [format!("{FRAMES}\n"), format!("{FRAMES}\n")];
    let mut robot = "t,server_t,x,y,th\n".to_string();
    for i in 0..400 {
        let s = f64::from(i) / 100.0;
        let (t, x) = (1000.0 + s, s);
        let part = &mut parts[usize::from(i >= 200)];
        let cap = (5000.0 + s) * 1e6;
        *part += &match i {
            100..200 => format!("{t},{cap},0,10,4,,,,,,,,,,2.5,\n"),
            300..350 => format!("{t},{cap},0,10,1,7,no_tag_pose,,,,,,,,0.5,\n"),
            _ => format!("{t},{cap},0,10,1,7 8,per_tag,ok,1,{x},1.1,0.5,0.03,2.5,0.4,4\n"),
        };
    }
    for i in 0..220 {
        let s = f64::from(i) / 50.0 - 0.1;
        robot += &format!("{},{},{s},1.0,0.5\n", 1000.0 + s, 5000.0 + s);
    }
    let mut files = files(meta);
    // Out of order, as they can be in a folder
    files.add_table("frames-001.csv.gz", &parts[1]);
    files.add_table("frames-000.csv.gz", &parts[0]);
    files.add_table("robot-000.csv.gz", &robot);
    files.add_table(
        "system.csv.gz",
        "t,temp_c,mode,match\n1000.5,50,auto,Q12\n1001.5,55.5,teleop,Q12\n1003,52,disabled,\n",
    );
    files.add(
        "events.jsonl",
        br#"{"kind":"session_start","t":999.9}
{"kind":"nt","connected":false,"server":"","t":1000.1}
{"kind":"gate_reset","jump_m":0.5,"dhdg_deg":-3,"t":1002.5}
{"kind":"snapshot","file":"snapshots/5_periodic.png","t":1000.2}
{"kind":"fms","mode":"auto","match":"Q12","t":1000.5}
"#,
    );
    files.open().unwrap()
}

const META: &str = r#"{"field_origin": "center", "layout": "field_2026_rebuilt_welded.csv"}"#;

#[test]
fn finds_what_is_worth_a_look() {
    let all = drive(META).overview(None);
    assert_eq!((all.seconds, all.has_robot, all.bench), (3.99, true, false));
    assert!(all.tags.len() > 10 && all.no_layout.is_none());
    assert_eq!(all.matches[0].name, "Q12");
    assert_eq!(all.pictures[0].file, "snapshots/5_periodic.png");
    let texts: Vec<_> = all.moments.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Autonomous in Q12.",
            "No pose for 1.0 s. No tag in view.",
            "The pose jumped 0.50 m and turned 3°.",
            "No pose for 0.5 s. No tag gave one clear pose.",
        ]
    );
}

#[test]
fn counts_only_the_part_that_shows() {
    let run = drive(META);
    let all = run.part(0.0, 3.99, 4).numbers;
    assert_eq!((all.frames, all.with_tag, all.with_pose), (400, 300, 250));
    assert!((all.fps.unwrap() - 100.0).abs() < 0.01);
    assert!((all.longest_gap_s - 1.01).abs() < 1e-9);
    assert_eq!(all.reasons, [("No tag gave one clear pose", 50)]);
    assert_eq!(all.tags, [(7, 300), (8, 250)]);
    assert_eq!(all.work_ms, Some([0.4, 2.5]));
    assert_eq!(all.latency_ms, Some([4.0, 4.0]));
    assert_eq!(all.hottest, Some(55.5));
    let [middle, high] = all.off_m.unwrap();
    assert!((middle - 0.1).abs() < 0.002 && (high - 0.1).abs() < 0.002);

    let part = run.part(1.0, 3.0, 2);
    assert_eq!(
        (part.frames, part.with_pose),
        (vec![100, 100], vec![0, 100])
    );
    assert_eq!(part.work, [Some(2.5), Some(0.4)]);
    assert!(part.path[0].is_none() && (part.path[1].unwrap()[0] - 2.99).abs() < 1e-5);
    // Past the end, and nothing at all
    assert_eq!(run.part(50.0, 60.0, 3).frames, [0, 0, 0]);
    assert_eq!(run.part(2.0, 2.0, 0).frames.len(), 1);
}

#[test]
fn shows_any_moment() {
    let run = drive(META);
    let now = run.now(0.5, 0);
    assert_eq!((now.t, now.published), (0.5, true));
    assert_eq!(now.tags, [7, 8]);
    assert!((now.robot.unwrap()[0] - 0.5).abs() < 0.021);
    assert!((now.off_m.unwrap() - 0.1).abs() < 0.001);
    assert_eq!(
        (now.mode.as_str(), now.in_match.as_str()),
        ("teleop", "Q12")
    );
    assert_eq!(run.now(0.5, 1).t, 0.51);
    assert_eq!(run.now(0.5, -10).t, 0.4);
    // The ends
    assert_eq!((run.now(-1.0, -5).t, run.now(99.0, 5).t), (0.0, 3.99));
    // Just after the last pose, it's still there; later, it isn't
    let (soon, later) = (run.now(1.05, 0), run.now(1.5, 0));
    assert!(!soon.published && soon.pose.is_some() && soon.why == "No tag in view");
    assert!(later.pose.is_none() && later.trail.iter().any(Option::is_some));
    assert_eq!(later.state, "Searching everywhere");
}

#[test]
fn brings_old_poses_to_the_center() {
    let near = |meta: &str, x: f64, theta: f64| {
        let run = drive(meta);
        let pose = run.now(0.5, 0).pose.unwrap();
        assert!((f64::from(pose[0]) - x).abs() < 1e-4, "{pose:?}");
        assert!((f64::from(pose[2]) - theta).abs() < 1e-4, "{pose:?}");
        // Both turn together, so the difference stays
        assert!((run.now(0.5, 0).off_m.unwrap() - 0.1).abs() < 0.001);
    };
    near(META, 0.5, 0.5);
    near("{}", FIELD_LENGTH_M / 2.0 - 0.5, 0.5 - PI);
    near(r#"{"bench": true}"#, 0.5 - FIELD_LENGTH_M / 2.0, 0.5);
}

#[test]
fn copes_with_missing_and_broken_files() {
    assert!(files(META).open().is_err());
    assert!(Playback::read(std::io::Cursor::new(b"not a tar file")).is_err());
    let mut run = files(r#"{"layout": "ours.fmap", "field_origin": "center"}"#);
    let full = format!("{FRAMES}\n1,,,,,,,,,,,,,,,\n1.01,,,,9,x y,,,,,,,,,nan,\n1.0");
    run.add_table("frames.csv.gz", &full);
    let run = run.open().unwrap();
    assert_eq!(run.missing_layout(), Some("ours.fmap"));
    let all = run.overview(None);
    assert_eq!(all.no_layout.as_deref(), Some("ours.fmap"));
    assert!(all.tags.is_empty() && !all.has_robot);
    assert_eq!(run.part(0.0, 1.0, 1).numbers.frames, 2);
    assert!(run.now(0.0, 0).pose.is_none());
}

/// Set `LODESTAR_TEST_RECORDING` to the `.tar` of a real one, to see how long it takes.
#[test]
#[ignore = "needs a recording"]
fn reads_a_real_one() {
    let path = std::env::var("LODESTAR_TEST_RECORDING").unwrap();
    let start = std::time::Instant::now();
    let run = Playback::read(std::fs::File::open(path).unwrap()).unwrap();
    println!("read {} frames in {:?}", run.frames.len(), start.elapsed());
    let all = run.overview(None);
    let start = std::time::Instant::now();
    let part = run.part(0.0, all.seconds, 1000);
    println!("all of it in {:?}: {:#?}", start.elapsed(), part.numbers);
    let start = std::time::Instant::now();
    println!("{:?}", run.now(all.seconds / 2.0, 0));
    println!("a moment in {:?}", start.elapsed());
    for m in all.moments {
        println!("{:8.2} {} {}", m.t, m.kind, m.text);
    }
}
