//! A report on a recorded run: speed, tags, poses, agreement with the robot, and what looks
//! wrong. Meant to be read by whoever wants to know what to improve.
use crate::serve::recordings;
use lodestone_common::config::{Config, FIELD_LENGTH_M, FIELD_WIDTH_M};
use lodestone_common::field::{Layout, resolve_layout};
use lodestone_common::geometry::{translation, wrap};
use lodestone_common::recording::{events, json, rows};
use lodestone_common::settings::{Settings, SettingsStore, expand_user};
use nalgebra::Vector3;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::{Display, Write as _};
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub const HELP: &str = "\
lodestone recordings [--dir FOLDER]        list the recorded runs
lodestone report [RUN] [options]           report on one
lodestone events [RUN] [--dir FOLDER] [--kind KIND]
                                           print its events, one JSON object per line

RUN is a run's name or the start of it, its folder, or 'latest', which is the default.

  --dir FOLDER   data folder, if not the one in the settings
  --match Q12    only that match
  --from S       only from this many seconds after the start
  --to S         only until then
";

/// The part of a run to report on.
#[derive(Clone, Debug, Default)]
pub struct Window {
    pub from: Option<f64>,
    pub to: Option<f64>,
    pub in_match: Option<String>,
}

/// Numbers are kept as whole multiples of their last recorded digit: half the size, and exact.
const NONE: i32 = i32::MIN;

fn fixed(cell: &str, digits: i32) -> i32 {
    let v = cell.parse::<f64>().ok().filter(|v| v.is_finite());
    v.map_or(NONE, |v| (v * 10f64.powi(digits)).round() as i32)
}

fn real(v: i32, digits: i32) -> f64 {
    f64::from(v) / 10f64.powi(digits)
}

fn number(cell: &str) -> Option<f64> {
    cell.parse().ok()
}

fn whole<T: std::str::FromStr + Default>(cell: &str) -> T {
    cell.parse().unwrap_or_default()
}

/// Like `format!("{v:.digits$}")`, but says "nan" when there's nothing to say.
fn show(v: f64, digits: usize) -> String {
    if v.is_nan() {
        "nan".into()
    } else {
        format!("{v:.digits$}")
    }
}

/// Value at a fraction of the way through sorted values.
fn at(sorted: &[f64], q: f64) -> f64 {
    let i = (q * sorted.len() as f64) as usize;
    let last = sorted.len().saturating_sub(1);
    sorted.get(i.min(last)).copied().unwrap_or(f64::NAN)
}

fn sorted(v: impl IntoIterator<Item = f64>) -> Vec<f64> {
    let mut v: Vec<f64> = v.into_iter().collect();
    v.sort_unstable_by(f64::total_cmp);
    v
}

fn largest(sorted: &[f64]) -> f64 {
    sorted.last().copied().unwrap_or(f64::NAN)
}

fn mean(v: impl ExactSizeIterator<Item = f64>) -> f64 {
    let n = v.len() as f64;
    v.sum::<f64>() / n
}

fn percent(part: usize, of: usize) -> f64 {
    100.0 * part as f64 / of.max(1) as f64
}

/// How often each thing came up.
#[derive(Clone, Debug)]
struct Tally<K>(Vec<(K, usize)>);

impl<K: PartialEq> Tally<K> {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn add(&mut self, k: K) {
        match self.0.iter_mut().find(|e| e.0 == k) {
            Some(e) => e.1 += 1,
            None => self.0.push((k, 1)),
        }
    }

    fn of(all: impl IntoIterator<Item = K>) -> Self {
        let mut t = Self::new();
        all.into_iter().for_each(|k| t.add(k));
        t
    }

    fn count(&self, wanted: impl Fn(&K) -> bool) -> usize {
        self.0.iter().filter(|e| wanted(&e.0)).map(|e| e.1).sum()
    }

    /// Most frequent first.
    fn ranked(mut self) -> Self {
        self.0.sort_by_key(|e| std::cmp::Reverse(e.1));
        self
    }

    fn list(&self, each: impl Fn(&K, usize) -> String) -> String {
        let all: Vec<_> = self.0.iter().map(|(k, n)| each(k, *n)).collect();
        all.join(", ")
    }
}

fn plain<K: Display>(k: &K, n: usize) -> String {
    format!("{k} {n}")
}

/// Words that repeat in every row, kept once.
#[derive(Default)]
struct Words(Vec<String>);

impl Words {
    fn index(&mut self, word: &str) -> u8 {
        let i = self.0.iter().position(|w| w == word).unwrap_or_else(|| {
            self.0.push(word.into());
            self.0.len() - 1
        });
        u8::try_from(i).unwrap_or(u8::MAX)
    }

    fn get(&self, i: u8) -> &str {
        self.0.get(usize::from(i)).map_or("?", String::as_str)
    }
}

struct WithHeading {
    x: i32,
    y: i32,
    theta: i32,
    distance: i32,
}

/// One row of `frames`, kept small: a match has 50,000.
struct Frame {
    t: f64,
    seq: u64,
    /// Middle of the exposure on the robot's clock, in s.
    capture: f64,
    skipped: u32,
    /// The strip's position was known.
    known: bool,
    /// In a simulation, it was wrong.
    wrong: bool,
    simulated: bool,
    state: u8,
    tags: u16,
    /// The tag, if there was only one.
    only_tag: Option<u16>,
    clipped: u16,
    unknown: u16,
    path: u8,
    gate: u8,
    published: bool,
    used: u16,
    // In us
    delivery: i32,
    detect: i32,
    solve: i32,
    track: i32,
    strip_move: i32,
    work: i32,
    latency: i32,
    // 4 digits, but 5 for the heading and 2 for the distance
    x: i32,
    y: i32,
    theta: i32,
    /// From one tag with the robot's own heading.
    with_heading: Option<WithHeading>,
    std_x: i32,
    distance: i32,
}

impl Frame {
    fn pose(&self) -> [f64; 3] {
        [real(self.x, 4), real(self.y, 4), real(self.theta, 5)]
    }
}

/// Everything recorded about one tag.
#[derive(Default)]
struct TagLog {
    count: usize,
    side: Vec<f64>,
    margin: Vec<f64>,
    distance: Vec<f64>,
    far: Vec<f64>,
    corrected: usize,
    /// Tags with both solutions, and those where the second fit nearly as well.
    two: usize,
    unclear: usize,
    /// Between straight on and the camera, in degrees.
    angle: Vec<f64>,
    outcomes: Vec<(String, usize)>,
}

struct Second {
    t: f64,
    connected: bool,
    robot_hz: Option<f64>,
    robot_age: Option<f64>,
    mode: String,
    in_match: String,
    temperature: Option<f64>,
    throttled: String,
    cores: Vec<f64>,
    clock: Option<f64>,
    main_cpu: Option<f64>,
    preempted: Option<f64>,
}

fn seconds(run: &Path) -> Vec<Second> {
    let columns = [
        "t",
        "nt",
        "robot_hz",
        "robot_age_ms",
        "mode",
        "match",
        "temp_c",
        "throttled",
        "cpu_pct",
        "freq_mhz",
        "main_cpu_pct",
        "main_preempt",
    ];
    let mut all = Vec::new();
    rows(run, "system", columns, |c| {
        let Some(t) = number(c[0]) else { return };
        all.push(Second {
            t,
            connected: c[1] == "1",
            robot_hz: number(c[2]),
            robot_age: number(c[3]).filter(|v| (0.0..1e5).contains(v)),
            mode: c[4].into(),
            in_match: c[5].into(),
            temperature: number(c[6]),
            throttled: c[7].into(),
            cores: c[8].split(' ').filter_map(number).collect(),
            clock: number(c[9]).filter(|v| *v > 0.0),
            main_cpu: number(c[10]),
            preempted: number(c[11]),
        });
    });
    all
}

fn frames(run: &Path, inside: &impl Fn(f64) -> bool, words: &mut Words) -> Vec<Frame> {
    let columns = [
        "t",
        "seq",
        "cap_us",
        "skip",
        "strip_y",
        "true_y",
        "state",
        "ndet",
        "tags",
        "clip",
        "unk",
        "path",
        "gate",
        "pub",
        "nused",
        "lat_ms",
        "det_ms",
        "solve_ms",
        "trk_ms",
        "move_ms",
        "proc_ms",
        "pose_lat_ms",
        "x",
        "y",
        "th",
        "sx",
        "dist",
        "hx",
        "hy",
        "hth",
        "hdist",
    ];
    let mut all = Vec::new();
    rows(run, "frames", columns, |c| {
        let Some(t) = number(c[0]).filter(|t| inside(*t)) else {
            return;
        };
        all.push(Frame {
            t,
            seq: whole(c[1]),
            capture: number(c[2]).map_or(f64::NAN, |v| v * 1e-6),
            skipped: whole(c[3]),
            known: !c[4].is_empty(),
            wrong: !c[4].is_empty() && !c[5].is_empty() && c[4] != c[5],
            simulated: !c[5].is_empty(),
            state: c[6].parse().unwrap_or(u8::MAX),
            tags: whole(c[7]),
            only_tag: c[8].parse().ok(),
            clipped: whole(c[9]),
            unknown: whole(c[10]),
            path: words.index(c[11]),
            gate: words.index(c[12]),
            published: c[13] == "1",
            used: whole(c[14]),
            delivery: fixed(c[15], 3),
            detect: fixed(c[16], 3),
            solve: fixed(c[17], 3),
            track: fixed(c[18], 3),
            strip_move: fixed(c[19], 3),
            work: fixed(c[20], 3),
            latency: fixed(c[21], 3),
            x: fixed(c[22], 4),
            y: fixed(c[23], 4),
            theta: fixed(c[24], 5),
            std_x: fixed(c[25], 4),
            distance: fixed(c[26], 2),
            with_heading: number(c[27]).is_some().then(|| WithHeading {
                x: fixed(c[27], 4),
                y: fixed(c[28], 4),
                theta: fixed(c[29], 5),
                distance: fixed(c[30], 2),
            }),
        });
    });
    all
}

/// Works out the angle a tag was seen at, from the published poses.
struct Angles {
    layout: Layout,
    /// On the robot.
    camera: Vector3<f64>,
    /// How to bring its poses to today's field coordinates, for recordings from before 0.5.0-rc.6.
    old: Option<Old>,
}

/// Poses from the blue alliance's corner, with +X toward the red alliance.
enum Old {
    Field,
    /// Bench mode's tag stood in the middle and faced the same way as now.
    Bench,
}

impl Angles {
    fn new(meta: &Value) -> Option<Self> {
        let store = SettingsStore::from_env();
        let mut s = Settings::default();
        for (k, v) in meta["settings"].as_object()? {
            let _ = store.set(&mut s, k, v); // one from another version
        }
        let layout = if meta["bench"] == true {
            Layout::any_tag()
        } else {
            let path = Path::new(meta["layout"].as_str().unwrap_or(&s.field_layout));
            let name = path.file_name()?.to_str()?;
            let found = path.is_absolute() && path.exists();
            let name = if found { path.to_str()? } else { name };
            resolve_layout(name, store.layout_dirs())?.load().ok()?.0
        };
        let camera = translation(&Config::from_settings(&s).robot_to_camera);
        let old = match (meta["field_origin"].is_null(), meta["bench"] == true) {
            (false, _) => None,
            (true, false) => Some(Old::Field),
            (true, true) => Some(Old::Bench),
        };
        Some(Self {
            layout,
            camera,
            old,
        })
    }

    fn degrees(&self, tag: i32, [x, y, theta]: [f64; 3]) -> Option<f64> {
        let tag = self.layout.get(tag)?;
        let (cx, cy) = (x - FIELD_LENGTH_M / 2.0, y - FIELD_WIDTH_M / 2.0);
        let (x, y, theta) = match self.old {
            None => (x, y, theta),
            Some(Old::Field) => (-cx, -cy, theta + std::f64::consts::PI),
            Some(Old::Bench) => (cx, cy, theta),
        };
        let (sin, cos) = theta.sin_cos();
        let c = self.camera;
        let camera = Vector3::new(x + cos * c.x - sin * c.y, y + sin * c.x + cos * c.y, c.z);
        let to = camera - tag.position();
        let cos = tag.normal().dot(&to) / to.norm();
        cos.is_finite()
            .then(|| cos.clamp(-1.0, 1.0).acos().to_degrees())
    }
}

/// For each frame, the last one with a pose, if that's recent.
fn recent_poses(frames: &[Frame]) -> Vec<Option<u32>> {
    let mut last: Option<usize> = None;
    let recent = |(i, f): (usize, &Frame)| {
        if f.published {
            last = Some(i);
        }
        let i = last.filter(|&l| f.t - frames[l].t <= 0.1)?;
        u32::try_from(i).ok()
    };
    frames.iter().enumerate().map(recent).collect()
}

fn tags(run: &Path, frames: &[Frame], meta: &Value) -> BTreeMap<i32, TagLog> {
    let columns = [
        "seq", "tag", "side_px", "margin", "ham", "dist", "err0", "err1", "out",
    ];
    let angles = Angles::new(meta);
    let recent = recent_poses(frames);
    let mut order: Vec<u32> = (0..frames.len() as u32).collect();
    order.sort_by_key(|&i| frames[i as usize].seq);
    let mut all: BTreeMap<i32, TagLog> = BTreeMap::new();
    rows(run, "dets", columns, |c| {
        let (Some(seq), Ok(id)) = (c[0].parse().ok(), c[1].parse()) else {
            return;
        };
        let found = order.binary_search_by_key(&seq, |&i: &u32| frames[i as usize].seq);
        let Ok(found) = found else { return };
        let tag = all.entry(id).or_default();
        tag.count += 1;
        tag.side.extend(number(c[2]));
        tag.margin.extend(number(c[3]));
        tag.corrected += usize::from(!matches!(c[4], "" | "0"));
        let distance = number(c[5]);
        tag.distance.extend(distance);
        if c[8] == "far" {
            tag.far.extend(distance);
        }
        if let (Some(a), Some(b)) = (number(c[6]), number(c[7]))
            && a > 0.0
            && b != 0.0
        {
            tag.two += 1;
            tag.unclear += usize::from(b / a < 2.0);
        }
        let outcome = if c[8].is_empty() { "-" } else { c[8] };
        match tag.outcomes.iter_mut().find(|o| o.0 == outcome) {
            Some(o) => o.1 += 1,
            None => tag.outcomes.push((outcome.into(), 1)),
        }
        if let (Some(angles), Some(i)) = (&angles, recent[order[found] as usize]) {
            tag.angle
                .extend(angles.degrees(id, frames[i as usize].pose()));
        }
    });
    for tag in all.values_mut() {
        for list in [
            &mut tag.side,
            &mut tag.margin,
            &mut tag.distance,
            &mut tag.far,
            &mut tag.angle,
        ] {
            list.sort_unstable_by(f64::total_cmp);
        }
        tag.outcomes.sort_by_key(|o| std::cmp::Reverse(o.1));
    }
    all
}

/// The events worth more than a count.
#[derive(Default)]
struct Events {
    /// When the run started, if it's all in the window.
    started: Option<f64>,
    ended: Option<String>,
    kinds: Vec<(String, usize)>,
    changes: Vec<((String, String), usize)>,
    lost: usize,
    gaps: Vec<f64>,
    jumps: Vec<f64>,
    link: Vec<Value>,
    notable: Vec<Value>,
    slow: u64,
    pictures: Vec<(String, usize)>,
}

fn kind(e: &Value) -> &str {
    e["kind"].as_str().unwrap_or("?")
}

fn read_events(run: &Path, inside: &impl Fn(f64) -> bool) -> Events {
    let mut out = Events::default();
    let mut kinds = Tally::new();
    let mut changes = Tally::new();
    let mut pictures = Tally::new();
    events(run, |e| {
        let t = e["t"].as_f64().unwrap_or(0.0);
        let text = |k: &str| e[k].as_str().unwrap_or("?").to_string();
        match kind(&e) {
            "session_start" => out.started = out.started.or(Some(t)),
            "session_end" => out.ended = Some(text("reason")),
            _ => {}
        }
        if !inside(t) {
            return;
        }
        kinds.add(kind(&e).to_string());
        match kind(&e) {
            "state" => changes.add((text("frm"), text("to"))),
            "track_lost" => out.lost += 1,
            "track_start" => out.gaps.extend(e["gap_ms"].as_f64()),
            "gate_reset" => out.jumps.extend(e["jump_m"].as_f64()),
            "snapshot" => pictures.add(text("reason")),
            "nt" | "robot_stream" | "fms" => out.link.push(e),
            "slow_frame" => {
                out.slow += 1 + e["suppressed"].as_u64().unwrap_or(0);
                out.notable.push(e);
            }
            "error" | "skip_burst" | "disk" | "settings" | "camera" | "log" | "bench" => {
                out.notable.push(e);
            }
            _ => {}
        }
    });
    out.gaps.sort_unstable_by(f64::total_cmp);
    out.jumps.sort_unstable_by(f64::total_cmp);
    out.kinds = kinds.ranked().0;
    out.changes = changes.ranked().0;
    out.pictures = pictures.0;
    out
}

/// What an event says, without when and what kind.
fn details(e: &Value) -> Map<String, Value> {
    let mut e = e.as_object().cloned().unwrap_or_default();
    e.retain(|k, _| !matches!(k.as_str(), "t" | "wall" | "kind"));
    e
}

fn unquoted(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}

fn pairs(m: &Map<String, Value>) -> String {
    let pair = |(k, v): (&String, &Value)| format!("{k}={}", unquoted(v));
    m.iter().map(pair).collect::<Vec<_>>().join(", ")
}

struct Report {
    text: String,
    flags: Vec<String>,
}

/// A line of the report. Writing to a string can't fail.
macro_rules! line {
    ($r:expr, $($a:tt)*) => { { let _ = writeln!($r.text, $($a)*); } };
}

/// Something to look into.
macro_rules! flag {
    ($r:expr, $($a:tt)*) => { $r.flags.push(format!($($a)*)) };
}

pub fn report(run: &Path, window: &Window) -> Result<String, String> {
    let name = run.file_name().unwrap_or_default().to_string_lossy();
    let meta = json(&run.join("meta.json"));
    let mut system = seconds(run);
    let first = system.first().map(|s| s.t);
    let (from, to) = match &window.in_match {
        Some(m) => {
            let of = |s: &&Second| s.in_match == *m;
            let start = system.iter().find(of).map(|s| s.t - 1.0);
            let end = system.iter().rfind(of).map(|s| s.t + 1.0);
            if start.is_none() {
                return Err(format!("there's no match {m} in this recording"));
            }
            (start, end)
        }
        None => {
            let after = |s: f64| s + first.unwrap_or(0.0);
            (window.from.map(after), window.to.map(after))
        }
    };
    let inside = |t: f64| from.is_none_or(|f| t >= f) && to.is_none_or(|e| t <= e);
    system.retain(|s| inside(s.t));

    let mut words = Words::default();
    let nothing = words.index("");
    let frames = frames(run, &inside, &mut words);
    let events = read_events(run, &inside);
    let mut r = Report {
        text: String::new(),
        flags: Vec::new(),
    };
    line!(r, "{}", "=".repeat(78));
    let in_match = window.in_match.as_ref();
    let in_match = in_match.map_or(String::new(), |m| format!("  match {m}"));
    line!(r, "LODESTONE RECORDING  {name}{in_match}");
    line!(r, "{}", "=".repeat(78));
    let (Some(a), Some(b)) = (frames.first(), frames.last()) else {
        line!(r, "no frames in this window");
        return Ok(r.text);
    };
    let took = (b.t - a.t).max(1e-9);
    let start = events.started.filter(|_| from.is_none()).unwrap_or(a.t);
    r.about(&meta, &events, took, frames.len());
    r.timing(&frames, took);
    let with_tags = frames.iter().filter(|f| f.tags > 0).count();
    r.detection(run, &frames, &meta, with_tags);
    let codes = Codes { words, nothing };
    r.poses(&frames, took, with_tags, &codes);
    r.tracker(&frames, &events, took, &codes);
    r.against_robot(run, &frames, &codes);
    r.link(&system, &events, start);
    if window.in_match.is_none() {
        r.matches(&system);
    }
    r.events(run, &events, start);
    line!(r, "\n-- Flagged");
    if r.flags.is_empty() {
        line!(r, "nothing flagged");
    }
    for f in std::mem::take(&mut r.flags) {
        line!(r, " * {f}");
    }
    Ok(r.text)
}

struct Codes {
    words: Words,
    /// Of an empty cell.
    nothing: u8,
}

impl Codes {
    fn tally(&self, codes: impl Iterator<Item = u8>) -> Tally<&str> {
        let codes = Tally::of(codes.filter(|c| *c != self.nothing)).ranked();
        let word = |(c, n)| (self.words.get(c), n);
        Tally(codes.0.into_iter().map(word).collect())
    }
}

impl Report {
    fn about(&mut self, meta: &Value, events: &Events, took: f64, frames: usize) {
        let get = |v: &Value| v.as_str().unwrap_or("?").to_string();
        line!(
            self,
            "code {}  host {}  started {}  camera {}  duration {took:.1} s  frames {frames}",
            get(&meta["code_hash"]),
            get(&meta["host"]),
            get(&meta["started"]),
            get(&meta["args"]["camera"])
        );
        let ended = events.ended.as_deref();
        line!(
            self,
            "ended: {}",
            ended.unwrap_or("still running, or cut off (no session_end)")
        );
        if meta["bench"] == true {
            line!(
                self,
                "bench mode: poses are measured from one tag, not the field"
            );
        }
        if let Some(sha) = meta["settings_commit"].as_str() {
            let more = match meta["settings_uncommitted"] == true {
                true => " + uncommitted changes",
                false => "",
            };
            line!(
                self,
                "settings commit {}{more}",
                sha.get(..7).unwrap_or(sha)
            );
        }
        if let Some(changed) = meta["settings_changed"].as_object()
            && !changed.is_empty()
        {
            line!(self, "settings changed from default: {}", pairs(changed));
        }
    }

    fn timing(&mut self, frames: &[Frame], took: f64) {
        line!(self, "\n-- Throughput and timing");
        let start = frames[0].t;
        let published = frames.iter().filter(|f| f.published);
        let full = took as usize;
        if full >= 1 && published.clone().count() > 0 {
            let mut each = vec![0.0; full];
            let mut n = 0;
            for f in published {
                n += 1;
                if let Some(s) = each.get_mut((f.t - start) as usize) {
                    *s += 1.0;
                }
            }
            let each = sorted(each);
            line!(
                self,
                "PPS (poses to the robot per second) avg {:.0}; per second: p5 {:.0}  p50 {:.0}  \
                 min {:.0}; seconds with none: {} of {full}",
                f64::from(n) / took,
                at(&each, 0.05),
                at(&each, 0.5),
                each[0],
                each.iter().filter(|v| **v == 0.0).count()
            );
        } else {
            line!(self, "PPS (poses to the robot per second): none published");
        }
        let ms = |get: fn(&Frame) -> i32| {
            let some = frames.iter().map(get).filter(|v| *v != NONE);
            sorted(some.map(|v| real(v, 3)))
        };
        let latency = ms(|f| f.latency);
        if !latency.is_empty() {
            line!(
                self,
                "pose latency ms (capture -> sent to robot)  p50 {:.2}  p99 {:.2}  max {:.1}",
                at(&latency, 0.5),
                at(&latency, 0.99),
                largest(&latency)
            );
        }
        let n = frames.len();
        let fps = n as f64 / took;
        let period = 1000.0 / fps;
        let skipped: usize = frames.iter().map(|f| f.skipped as usize).sum();
        line!(
            self,
            "fps {fps:.1} (frame period {period:.2} ms); dropped {skipped} ({:.2}%)",
            percent(skipped, n + skipped)
        );
        let work = ms(|f| f.work);
        let p99 = at(&work, 0.99);
        line!(
            self,
            "proc ms      p50 {}  p90 {}  p99 {}  max {}",
            show(at(&work, 0.5), 2),
            show(at(&work, 0.9), 2),
            show(p99, 2),
            show(largest(&work), 1)
        );
        type Get = fn(&Frame) -> i32;
        let steps: [(&str, Get); 4] = [
            ("det_ms", |f| f.detect),
            ("solve_ms", |f| f.solve),
            ("trk_ms", |f| f.track),
            ("move_ms", |f| f.strip_move),
        ];
        let mut heavy = Vec::new();
        for (name, get) in steps {
            let v = ms(get);
            if v.is_empty() {
                continue;
            }
            let p99 = at(&v, 0.99);
            line!(
                self,
                "  {name:<10} p50 {:.3}  p99 {p99:.3}  max {:.2}",
                at(&v, 0.5),
                largest(&v)
            );
            if name != "trk_ms" && p99 > 0.6 * period {
                heavy.push(format!(
                    "{name} p99 {p99:.2} ms is most of the frame budget"
                ));
            }
        }
        let delivery = ms(|f| f.delivery);
        line!(
            self,
            "delivery latency ms  p50 {}  p99 {}  max {}",
            show(at(&delivery, 0.5), 2),
            show(at(&delivery, 0.99), 2),
            show(largest(&delivery), 1)
        );
        let over = work.iter().filter(|w| **w > period).count();
        line!(
            self,
            "frames over budget (proc > period): {over} ({:.2}%)",
            percent(over, work.len())
        );
        if p99 > period {
            flag!(
                self,
                "p99 processing {p99:.2} ms exceeds the frame period {period:.2} ms: frames will \
                 be dropped"
            );
        }
        if skipped as f64 / n as f64 > 0.03 {
            flag!(self, "{:.1}% frames dropped", percent(skipped, n));
        }
        self.flags.append(&mut heavy);
    }

    fn detection(&mut self, run: &Path, frames: &[Frame], meta: &Value, with_tags: usize) {
        line!(self, "\n-- Detection");
        let n = frames.len();
        let unclear = frames.iter().filter(|f| !f.known).count();
        let clipped: usize = frames.iter().map(|f| f.clipped as usize).sum();
        let unknown: usize = frames.iter().map(|f| f.unknown as usize).sum();
        line!(
            self,
            "ambiguous-strip frames {unclear} ({:.2}%); frames with tags {with_tags} ({:.1}%); \
             edge-clipped tags {clipped}; unknown ids {unknown}",
            percent(unclear, n),
            percent(with_tags, n)
        );
        if unclear as f64 / n as f64 > 0.05 {
            flag!(
                self,
                "{:.1}% of frames ambiguous (strip moved near the latch): check latch_offset_us / \
                 latch_guard_us with the strip timing test",
                percent(unclear, n)
            );
        }
        if with_tags > 0 && clipped as f64 / with_tags as f64 > 0.3 {
            flag!(
                self,
                "edge-clipped tags in {:.0}% of tag frames: the tracker is putting tags near the \
                 strip edge (target_tolerance_px / track_margin_px)",
                percent(clipped, with_tags)
            );
        }
        if unknown > 0 {
            flag!(
                self,
                "{unknown} detections with ids not in the field layout (wrong layout or false \
                 positives)"
            );
        }
        if frames.iter().any(|f| f.simulated) {
            let wrong = frames.iter().filter(|f| f.wrong).count();
            line!(self, "simulation: strip mismatches {wrong}");
            if wrong as f64 > 0.0005 * n as f64 {
                flag!(
                    self,
                    "{wrong} simulated frames used the wrong strip row: latch timing model is off"
                );
            }
        }
        let tags = tags(run, frames, meta);
        if tags.is_empty() {
            return;
        }
        line!(
            self,
            "{:>4} {:>7} {:>8} {:>8} {:>8} {:>10} {:>6} {:>5} {:>5}  outcomes",
            "tag",
            "dets",
            "side p50",
            "dist p50",
            "dist max",
            "margin p10",
            "ham>0",
            "amb%",
            "view°"
        );
        for (id, tag) in &tags {
            self.tag(*id, tag);
        }
        let far = sorted(tags.values().flat_map(|t| t.far.iter().copied()));
        if !far.is_empty() {
            let all = tags.values().map(|t| t.count).sum();
            line!(
                self,
                "detections beyond max_single_tag_distance_m ({} m), not used: {} ({:.0}%), \
                 distance p50 {:.1} m",
                meta["settings"]["max_single_tag_distance_m"],
                far.len(),
                percent(far.len(), all),
                far[far.len() / 2]
            );
        }
    }

    fn tag(&mut self, id: i32, tag: &TagLog) {
        let n = tag.count;
        let outcomes: Vec<_> = tag
            .outcomes
            .iter()
            .map(|(k, n)| format!("{k}:{n}"))
            .collect();
        let angle = at(&tag.angle, 0.5);
        let angle_text = if angle.is_nan() {
            "-".into()
        } else {
            show(angle, 0)
        };
        line!(
            self,
            "{id:>4} {n:>7} {:>8} {:>8} {:>8} {:>10} {:>6} {:>5.0} {angle_text:>5}  {}",
            show(at(&tag.side, 0.5), 1),
            show(at(&tag.distance, 0.5), 2),
            show(largest(&tag.distance), 2),
            show(at(&tag.margin, 0.1), 1),
            tag.corrected,
            percent(tag.unclear, tag.two),
            outcomes.join(" ")
        );
        if n <= 100 {
            return;
        }
        let is_bad = |k: &str| {
            matches!(
                k,
                "implausible" | "amb_noref" | "amb_unclear" | "ref_far" | "nosolve"
            )
        };
        let bad: Vec<_> = tag.outcomes.iter().filter(|o| is_bad(&o.0)).collect();
        let rejected: usize = bad.iter().map(|o| o.1).sum();
        if rejected as f64 / n as f64 > 0.3 {
            let why = if angle < 15.0 {
                format!(
                    "seen nearly head-on (view {angle:.0}°), where a single tag's orientation is \
                     poorly determined; expected, not a fault"
                )
            } else {
                "ambiguous pose (small tag), or a layout/mount error if the view angle is large"
                    .into()
            };
            let bad: Vec<_> = bad.iter().map(|(k, n)| format!("{k} {n}")).collect();
            flag!(
                self,
                "tag {id}: {:.0}% of {n} detections rejected ({}): {why}",
                percent(rejected, n),
                bad.join(", ")
            );
        }
        if tag.corrected as f64 / n as f64 > 0.05 {
            flag!(
                self,
                "tag {id}: {:.0}% of detections needed bit correction: blur/exposure/focus, or a \
                 damaged tag",
                percent(tag.corrected, n)
            );
        }
    }

    fn poses(&mut self, frames: &[Frame], took: f64, with_tags: usize, codes: &Codes) {
        line!(self, "\n-- Pose output");
        let published = || frames.iter().filter(|f| f.published);
        let n = published().count();
        line!(
            self,
            "published {n} ({:.0}/s); of frames with tags: {:.1}%",
            n as f64 / took,
            percent(n, with_tags)
        );
        let paths = codes.tally(frames.iter().map(|f| f.path));
        line!(self, "solve paths: {}", paths.list(plain));
        let gates = codes.tally(frames.iter().map(|f| f.gate));
        line!(self, "gate: {}", gates.list(plain));
        let mut used = Tally::of(published().map(|f| f.used));
        used.0.sort_unstable();
        let used = used.list(|k, n| format!("{k}: {n}"));
        line!(self, "tags per published pose: {used}");
        if n > 0 {
            let std = sorted(published().map(|f| real(f.std_x, 4)));
            line!(
                self,
                "published std x (m): p50 {:.3}  p90 {:.3}",
                at(&std, 0.5),
                at(&std, 0.9)
            );
        }
        let held = gates.count(|k| matches!(*k, "new_pending" | "rej_pending"));
        if with_tags > 0 && held as f64 / with_tags as f64 > 0.1 {
            flag!(
                self,
                "gate held back {:.0}% of solved frames: noisy solves or gate tolerances too tight",
                percent(held, with_tags)
            );
        }
        let failed = |k: &&str| !matches!(*k, "per_tag" | "multi" | "known_heading");
        let without = paths.count(failed);
        if with_tags > 0 && without as f64 / with_tags as f64 > 0.15 {
            let why: Vec<_> = paths.0.iter().map(|p| p.0).filter(failed).collect();
            flag!(
                self,
                "{:.0}% of frames with tags gave no pose ({})",
                percent(without, with_tags),
                why.join(", ")
            );
        }
    }

    fn tracker(&mut self, frames: &[Frame], events: &Events, took: f64, codes: &Codes) {
        const TRACKING: u8 = 1;
        const COASTING: u8 = 2;
        line!(self, "\n-- Tracker");
        let names = ["idle", "tracking", "coasting", "reacquire", "sweep"];
        let mut states = Tally::of(frames.iter().map(|f| f.state));
        states.0.sort_unstable();
        let share = states.list(|s, n| {
            let name = names.get(usize::from(*s)).unwrap_or(&"?");
            format!("{name} {:.1}%", percent(n, frames.len()))
        });
        line!(self, "state share: {share}");
        let changes = &events.changes;
        let n: usize = changes.iter().map(|c| c.1).sum();
        let per_minute = |n: usize| 60.0 * n as f64 / took.max(1.0);
        let top = changes.iter().take(6);
        let top: Vec<_> = top.map(|((a, b), n)| format!("{a}->{b} {n}")).collect();
        line!(
            self,
            "state changes {n} ({:.0}/min): {}",
            per_minute(n),
            top.join(", ")
        );
        line!(
            self,
            "outages (no published pose > 250 ms): {}; recovery gap ms p50 {} p90 {} max {}",
            events.lost,
            show(at(&events.gaps, 0.5), 0),
            show(at(&events.gaps, 0.9), 0),
            show(largest(&events.gaps), 0)
        );
        if !events.jumps.is_empty() {
            line!(
                self,
                "gate track resets {}; jump m p50 {:.2} max {:.2}",
                events.jumps.len(),
                at(&events.jumps, 0.5),
                largest(&events.jumps)
            );
        }
        // The first frame without a usable pose says why
        let drops = frames
            .windows(2)
            .filter(|w| w[0].state == TRACKING && w[1].state == COASTING);
        let why = Tally::of(drops.filter_map(|w| {
            let f = &w[1];
            let path = codes.words.get(f.path);
            Some(match path {
                _ if !f.known => "ambiguous strip".into(),
                _ if f.tags == 0 => "no tag detected".into(),
                "far_multi" => "tags too far (far_multi)".into(),
                "no_tag_pose" => "tags implausible/ambiguous (no_tag_pose)".into(),
                "" => return None,
                _ if f.gate == codes.nothing => format!("{path}/-"),
                _ => format!("{path}/{}", codes.words.get(f.gate)),
            })
        }))
        .ranked();
        if !why.0.is_empty() {
            line!(self, "drops to coasting by cause: {}", why.list(plain));
        }
        let flips = changes.iter().filter(|((a, b), _)| {
            matches!(
                (a.as_str(), b.as_str()),
                ("tracking", "coasting") | ("coasting", "tracking")
            )
        });
        let flips: usize = flips.map(|c| c.1).sum();
        if per_minute(flips) > 120.0 {
            let top = why.0.first().map_or("?", |w| w.0.as_str());
            let hint = if top == "no tag detected" {
                "the detector missed the tag: check tag_lost snapshots, exposure, coast_frames"
            } else {
                "tags are detected but sit at the edge of usable range, so the pose comes and \
                 goes: see the per-tag outcomes"
            };
            flag!(
                self,
                "tracking<->coasting flips {:.0} times/min, mostly '{top}': {hint}",
                per_minute(flips)
            );
        }
    }

    fn against_robot(&mut self, run: &Path, frames: &[Frame], codes: &Codes) {
        line!(self, "\n-- Lodestone vs robot fused pose (at capture time)");
        let mut robot: Vec<[f64; 4]> = Vec::new();
        rows(run, "robot", ["server_t", "x", "y", "th"], |c| {
            let v = c.map(number);
            if let [Some(t), Some(x), Some(y), Some(theta)] = v {
                robot.push([t, x, y, theta]);
            }
        });
        robot.sort_by(|a, b| a[0].total_cmp(&b[0]));
        self.with_heading(frames, &robot, codes);
        if robot.is_empty() || !frames.iter().any(|f| f.published) {
            let missing = if robot.is_empty() {
                "robot poses received"
            } else {
                "published poses"
            };
            line!(self, "no {missing}");
            return;
        }
        let published = frames.iter().filter(|f| f.published);
        let off: Vec<Offset> = published.filter_map(|f| Offset::of(f, &robot)).collect();
        if off.is_empty() {
            return;
        }
        let cm = sorted(off.iter().map(|o| o.distance * 100.0));
        let turn = sorted(off.iter().map(|o| o.turn.to_degrees().abs()));
        line!(
            self,
            "{} matched: position cm p50 {:.1} p90 {:.1} p99 {:.1}; heading deg p50 {:.2} p99 \
             {:.2}",
            off.len(),
            at(&cm, 0.5),
            at(&cm, 0.9),
            at(&cm, 0.99),
            at(&turn, 0.5),
            at(&turn, 0.99)
        );
        line!(
            self,
            "mean residual in robot frame: forward {:+.1} cm, left {:+.1} cm, heading {:+.2} deg",
            100.0 * mean(off.iter().map(|o| o.forward)),
            100.0 * mean(off.iter().map(|o| o.left)),
            mean(off.iter().map(|o| o.turn)).to_degrees()
        );
        let in_stds = sorted(off.iter().map(|o| o.distance / o.std.max(1e-6)));
        let p95 = at(&in_stds, 0.95);
        line!(
            self,
            "residual / published std: p50 {:.2} p95 {p95:.2}",
            at(&in_stds, 0.5)
        );
        line!(
            self,
            "(the robot pose already includes Lodestone, so this understates error; a steady\n \
             bias per tag or per direction is what to look for)"
        );
        let mut by_distance: BTreeMap<u8, Vec<f64>> = BTreeMap::new();
        for o in &off {
            let bin = by_distance.entry(o.tag_distance.min(6.0) as u8);
            bin.or_default().push(o.distance * 100.0);
        }
        let bins = by_distance.into_iter().map(|(m, v)| {
            let (n, v) = (v.len(), sorted(v));
            format!("{m}-{}m p50 {:.1}cm (n={n})", m + 1, at(&v, 0.5))
        });
        line!(self, "by distance: {}", bins.collect::<Vec<_>>().join("  "));
        self.each_tag_against_robot(&off);
        if p95 > 3.0 {
            flag!(
                self,
                "residuals are {p95:.1}x the published std at p95: std devs too small (robot \
                 over-trusts Lodestone)"
            );
        }
    }

    /// One tag's position with the robot's heading taken as known, next to what was sent, by
    /// distance: is it worth turning on?
    fn with_heading(&mut self, frames: &[Frame], robot: &[[f64; 4]], codes: &Codes) {
        // Meters: frames, those with a pose of their own, cm off for both
        let mut bins: BTreeMap<u8, (usize, usize, Vec<f64>, Vec<f64>)> = BTreeMap::new();
        let mut sent = 0;
        for f in frames {
            let Some(h) = &f.with_heading else { continue };
            let bin = bins.entry(real(h.distance, 2).min(9.0) as u8).or_default();
            bin.0 += 1;
            if codes.words.get(f.path) == "known_heading" {
                sent += 1;
            } else if f.published {
                bin.1 += 1;
                bin.2
                    .extend(Offset::of(f, robot).map(|o| o.distance * 100.0));
            }
            let pose = [real(h.x, 4), real(h.y, 4), real(h.theta, 5)];
            bin.3
                .extend(Offset::at(f, pose, robot).map(|o| o.distance * 100.0));
        }
        if bins.is_empty() {
            return;
        }
        line!(
            self,
            "one tag, with the robot's heading taken as known (known_heading), {sent} sent:"
        );
        let p50 = |v: Vec<f64>| match v.is_empty() {
            true => "-".into(),
            false => format!("{:.1} cm", at(&sorted(v), 0.5)),
        };
        for (m, (n, own, normal, known)) in bins {
            line!(
                self,
                "  {m}-{}m  n={n:<6} normal pose sent {:3.0}%, p50 {}  with heading p50 {}",
                m + 1,
                percent(own, n),
                p50(normal),
                p50(known)
            );
        }
    }

    fn each_tag_against_robot(&mut self, off: &[Offset]) {
        let mut by_tag: BTreeMap<u16, Vec<&Offset>> = BTreeMap::new();
        for o in off {
            if let Some(tag) = o.only_tag {
                by_tag.entry(tag).or_default().push(o);
            }
        }
        by_tag.retain(|_, v| v.len() >= 50);
        if !by_tag.is_empty() {
            line!(
                self,
                "single-tag frames by tag (mean robot-frame residual):"
            );
        }
        for (tag, v) in by_tag {
            let forward = 100.0 * mean(v.iter().map(|o| o.forward));
            let left = 100.0 * mean(v.iter().map(|o| o.left));
            let cm = sorted(v.iter().map(|o| o.distance * 100.0));
            line!(
                self,
                "  tag {tag:>3}  n={:<6} fwd {forward:+6.1} cm  left {left:+6.1} cm  p50 {:.1} cm",
                v.len(),
                at(&cm, 0.5)
            );
            let bias = forward.hypot(left);
            if bias > 8.0 {
                flag!(
                    self,
                    "tag {tag}: single-tag poses biased {bias:.0} cm vs the robot: tag \
                     moved/mis-surveyed, or mount yaw error"
                );
            }
        }
    }

    fn link(&mut self, system: &[Second], events: &Events, start: f64) {
        line!(self, "\n-- NT link and robot");
        for e in &events.link {
            let t = e["t"].as_f64().unwrap_or(0.0) - start;
            line!(self, "  +{t:8.1}s {}: {}", kind(e), pairs(&details(e)));
        }
        if system.is_empty() {
            return;
        }
        let hz = sorted(system.iter().filter_map(|s| s.robot_hz));
        let age = sorted(system.iter().filter_map(|s| s.robot_age));
        let first = system.iter().position(|s| s.connected);
        let last = system.iter().rposition(|s| s.connected);
        if let (Some(a), Some(b)) = (first, last) {
            // Before and after, the robot may just have been off
            let span = &system[a..=b];
            let up = span.iter().filter(|s| s.connected).count();
            line!(
                self,
                "NT: first connected after {:.0} s; connected {:.0}% of the time after that; \
                 robot poses/s p50 {}; newest robot pose age ms p50 {} p99 {}",
                span[0].t - start,
                percent(up, span.len()),
                show(at(&hz, 0.5), 0),
                show(at(&age, 0.5), 0),
                show(at(&age, 0.99), 0)
            );
            if (up as f64) < span.len() as f64 * 0.98 {
                flag!(
                    self,
                    "NT dropped {} s while the robot was up (see 'nt' events)",
                    span.len() - up
                );
            }
        } else {
            line!(self, "NT never connected");
            flag!(
                self,
                "NT never connected: wrong team/server setting or no network"
            );
        }
        if at(&hz, 0.5) < 40.0 {
            flag!(
                self,
                "robot pose rate only {:.0}/s: re-acquire prediction will lag",
                at(&hz, 0.5)
            );
        }
        self.computer(system);
    }

    fn computer(&mut self, system: &[Second]) {
        line!(self, "\n-- System");
        let hottest = largest(&sorted(system.iter().filter_map(|s| s.temperature)));
        let throttled: BTreeSet<_> = system.iter().map(|s| s.throttled.as_str()).collect();
        let throttled = throttled.into_iter().filter(|t| !matches!(*t, "" | "0x0"));
        let throttled = throttled.collect::<Vec<_>>().join(", ");
        let clock = sorted(system.iter().filter_map(|s| s.clock));
        line!(
            self,
            "temp C max {}; throttled flags {}; pipeline core MHz min {}",
            show(hottest, 1),
            if throttled.is_empty() {
                "none"
            } else {
                &throttled
            },
            show(at(&clock, 0.0), 0)
        );
        let cpu = sorted(system.iter().filter_map(|s| s.main_cpu));
        let preempted = sorted(system.iter().filter_map(|s| s.preempted));
        line!(
            self,
            "pipeline main thread CPU% p50 {}; involuntary preemptions/s p50 {} max {}",
            show(at(&cpu, 0.5), 0),
            show(at(&preempted, 0.5), 0),
            show(largest(&preempted), 0)
        );
        let cores: Vec<_> = system.iter().filter(|s| !s.cores.is_empty()).collect();
        if let Some(first) = cores.first() {
            let busy = (0..first.cores.len()).map(|i| {
                let sum: f64 = cores.iter().filter_map(|s| s.cores.get(i)).sum();
                format!("c{i} {:.0}", sum / cores.len() as f64)
            });
            line!(
                self,
                "core busy% mean: {}",
                busy.collect::<Vec<_>>().join("  ")
            );
        }
        if hottest > 80.0 {
            flag!(
                self,
                "the processor reached {hottest:.0} C: throttling risk, add cooling"
            );
        }
        if !throttled.is_empty() {
            flag!(
                self,
                "firmware throttling flags seen: {throttled} (under-voltage or thermal)"
            );
        }
        if at(&preempted, 0.5) > 200.0 {
            flag!(
                self,
                "pipeline thread involuntarily preempted {:.0}/s: other threads or programs share \
                 its core",
                at(&preempted, 0.5)
            );
        }
    }

    fn matches(&mut self, system: &[Second]) {
        let mut all: Vec<(&str, Tally<&str>)> = Vec::new();
        for s in system.iter().filter(|s| !s.in_match.is_empty()) {
            match all.iter_mut().find(|m| m.0 == s.in_match) {
                Some(m) => m.1.add(&s.mode),
                None => all.push((&s.in_match, Tally::of([s.mode.as_str()]))),
            }
        }
        if !all.is_empty() {
            line!(self, "\n-- Matches seen (use --match to narrow the report)");
        }
        for (name, modes) in all {
            let s = modes.count(|_| true);
            line!(
                self,
                "  {name}: {s} s ({})",
                modes.list(|k, n| format!("{k} {n}s"))
            );
        }
    }

    fn events(&mut self, run: &Path, events: &Events, start: f64) {
        line!(self, "\n-- Events");
        let kinds = Tally(events.kinds.clone());
        line!(self, "{}", kinds.list(plain));
        for e in &events.notable {
            let t = e["t"].as_f64().unwrap_or(0.0) - start;
            let about = Value::Object(details(e)).to_string();
            let about: String = about.chars().take(300).collect();
            line!(self, "  +{t:8.1}s {}: {about}", kind(e));
        }
        let errors = kinds.count(|k| k == "error");
        if errors > 0 {
            flag!(self, "{errors} errors logged (see events)");
        }
        if events.slow > 0 {
            flag!(self, "{} slow frames (> 2 frame periods)", events.slow);
        }
        if !events.pictures.is_empty() {
            let pictures = Tally(events.pictures.clone());
            line!(
                self,
                "snapshots: {} in {} ({})",
                pictures.count(|_| true),
                run.join("snapshots").display(),
                pictures.list(plain)
            );
        }
    }
}

/// How far a published pose was from the robot's own.
struct Offset {
    distance: f64,
    turn: f64,
    forward: f64,
    left: f64,
    only_tag: Option<u16>,
    tag_distance: f64,
    std: f64,
}

impl Offset {
    fn of(f: &Frame, robot: &[[f64; 4]]) -> Option<Self> {
        Self::at(f, f.pose(), robot)
    }

    /// The same for another pose of that frame.
    fn at(f: &Frame, [x, y, seen_theta]: [f64; 3], robot: &[[f64; 4]]) -> Option<Self> {
        let i = robot.partition_point(|r| r[0] < f.capture);
        let (a, b) = (robot.get(i.checked_sub(1)?)?, robot.get(i)?);
        if f.capture.is_nan() || b[0] - a[0] > 0.1 {
            return None;
        }
        let part = (f.capture - a[0]) / (b[0] - a[0]);
        let between = |i: usize| a[i] + part * (b[i] - a[i]);
        let theta = a[3] + part * wrap(b[3] - a[3]);
        let (dx, dy) = (x - between(1), y - between(2));
        let (sin, cos) = theta.sin_cos();
        let or = |v: i32, digits, instead| match v {
            NONE | 0 => instead,
            v => real(v, digits),
        };
        Some(Self {
            distance: dx.hypot(dy),
            turn: wrap(seen_theta - theta),
            forward: dx * cos + dy * sin,
            left: dy * cos - dx * sin,
            only_tag: f.only_tag,
            tag_distance: or(f.distance, 2, 0.0),
            std: or(f.std_x, 4, 1.0),
        })
    }
}

#[derive(Default)]
struct Args {
    folder: Option<PathBuf>,
    run: Option<String>,
    kind: Option<String>,
    window: Window,
}

fn parse(command: &str, mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        let seconds = |v: String| {
            let number = v.parse::<f64>().ok().filter(|v| v.is_finite());
            number.ok_or(format!("{arg}: '{v}' is not a number"))
        };
        match (command, arg.as_str()) {
            (_, "--dir") => a.folder = Some(value()?.into()),
            ("report", "--match") => a.window.in_match = Some(value()?),
            ("report", "--from") => a.window.from = Some(seconds(value()?)?),
            ("report", "--to") => a.window.to = Some(seconds(value()?)?),
            ("events", "--kind") => a.kind = Some(value()?),
            ("report" | "events", run) if a.run.is_none() && !run.starts_with('-') => {
                a.run = Some(run.into());
            }
            _ => return Err(format!("unknown option '{arg}'\n\n{HELP}")),
        }
    }
    if a.window.in_match.is_some() && (a.window.from.is_some() || a.window.to.is_some()) {
        return Err("--match can't be used with --from or --to".into());
    }
    Ok(a)
}

fn find(data: &Path, run: Option<&str>) -> Result<PathBuf, String> {
    let run = run.unwrap_or("latest");
    if Path::new(run).is_dir() {
        return Ok(run.into());
    }
    let mut newest_first = recordings::all(data).into_iter();
    let found = newest_first.find(|s| run == "latest" || s.id.starts_with(run));
    found.map(|s| s.folder).ok_or_else(|| match run {
        "latest" => format!("there are no recordings in {}", data.display()),
        _ => format!("there's no recording '{run}' in {}", data.display()),
    })
}

fn list(data: &Path) -> String {
    let mut text = String::new();
    for s in recordings::all(data).iter().rev() {
        let i = s.info();
        let number = |k: &str| i[k].as_f64().unwrap_or(0.0);
        let matches = i["matches"].as_array().into_iter().flatten();
        let matches: Vec<_> = matches.filter_map(Value::as_str).collect();
        let _ = writeln!(
            text,
            "{:<24} {:8.1} MB  {:7.0} s  frames {:>8}  pub {:>8}  matches {:<12} code {}  {}",
            s.id,
            number("bytes") / 1e6,
            number("duration_s"),
            number("frames"),
            number("published"),
            if matches.is_empty() {
                "-".into()
            } else {
                matches.join(",")
            },
            i["code"].as_str().unwrap_or("?"),
            match i["live"] == true {
                true => "being recorded",
                false => i["end"].as_str().unwrap_or("cut off"),
            }
        );
    }
    text
}

/// `lodestone recordings`, `report` or `events`.
pub fn run(command: &str, args: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = args.collect();
    let text = if args.iter().any(|a| a == "--help" || a == "-h") {
        HELP.into()
    } else {
        let a = parse(command, args.into_iter())?;
        let data = a
            .folder
            .unwrap_or_else(|| expand_user(Path::new(&SettingsStore::from_env().load().data_dir)));
        match command {
            "recordings" => list(&data),
            "events" => {
                let mut text = String::new();
                events(&find(&data, a.run.as_deref())?, |e| {
                    if a.kind.as_deref().is_none_or(|k| k == kind(&e)) {
                        let _ = writeln!(text, "{e}");
                    }
                });
                text
            }
            _ => report(&find(&data, a.run.as_deref())?, &a.window)?,
        }
    };
    match std::io::stdout().write_all(text.as_bytes()) {
        // Such as `lodestone report | head`
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::fs;

    fn pack(path: &Path, text: &str, cut: usize) {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(text.as_bytes()).unwrap();
        gz.flush().unwrap();
        gz.write_all(b"1,never finished").unwrap();
        let mut packed = gz.finish().unwrap();
        packed.truncate(packed.len() - cut);
        fs::write(path, packed).unwrap();
    }

    /// Ten seconds at 100 fps, cut off, with a match in the second half. The robot thinks it's
    /// 10 cm further back than the tag says.
    #[test]
    fn says_what_was_recorded() {
        let run = std::env::temp_dir().join(format!("lodestone-report-{}", std::process::id()));
        fs::create_dir_all(&run).unwrap();
        fs::write(
            run.join("meta.json"),
            r#"{"code_hash":"abc","settings":{}}"#,
        )
        .unwrap();
        let mut frames = String::from(
            "t,ts,seq,lat_ms,skip,strip_y,true_y,state,ndet,tags,clip,unk,path,gate,pub,x,y,th,\
             sx,dist,nused,proc_ms,cap_us,hx,hy,hth,hdist\n",
        );
        let mut tags = String::from("seq,tag,side_px,margin,ham,dist,err0,err1,out\n");
        for i in 0..1000 {
            let t = 50.0 + f64::from(i) * 0.01;
            let seen = i % 10 != 9;
            let pose = "1,5.0000,4.0000,0.00000,0.0200,1.50,1";
            let result = match seen {
                true => format!("1,1,7,0,0,per_tag,ok,{pose}"),
                false => "2,0,,0,0,,,0,,,,,,".into(),
            };
            let us = t * 1e6;
            let _ = writeln!(
                frames,
                "{t:.6},{t:.6},{i},1.000,0,100,,{result},0.500,{us:.0},{}",
                if seen {
                    "4.9500,4.0000,0.00000,1.50"
                } else {
                    ",,,"
                }
            );
            if seen {
                let _ = writeln!(tags, "{i},7,50.0,90.0,0,1.500,0.1,0.15,used");
            }
        }
        pack(&run.join("frames-000.csv.gz"), &frames, 12);
        pack(&run.join("dets-000.csv.gz"), &tags, 12);
        let robot = (0..600).map(|i| format!("0,{:.6},4.9,4.0,0.0\n", 49.0 + f64::from(i) * 0.02));
        let robot = format!("t,server_t,x,y,th\n{}", robot.collect::<String>());
        pack(&run.join("robot-000.csv.gz"), &robot, 12);
        let second = |i| format!("{}.0,1,50,,{}\n", 50 + i, if i < 5 { "" } else { "Q12" });
        let system: String = (0..10).map(second).collect();
        let system = format!("t,nt,robot_hz,mode,match\n{system}");
        pack(&run.join("system.csv.gz"), &system, 12);
        let events = r#"{"t":50,"kind":"session_start"}
{"t":51,"kind":"error","error":"it broke"}
{"t":52,"kind"#;
        fs::write(run.join("events.jsonl"), events).unwrap();

        let all = report(&run, &Window::default()).unwrap();
        for part in [
            "frames 1000",
            "ended: still running, or cut off",
            "fps 100.1 (frame period 9.99 ms); dropped 0 (0.00%)",
            "   7     900     50.0     1.50     1.50       90.0      0   100",
            "published 900 (90/s); of frames with tags: 100.0%",
            "drops to coasting by cause: no tag detected 100",
            "900 matched: position cm p50 10.0",
            "forward +10.0 cm, left +0.0 cm",
            "  1-2m  n=900    normal pose sent 100%, p50 10.0 cm  with heading p50 5.0 cm",
            "  Q12: 5 s",
            "  +     1.0s error: {\"error\":\"it broke\"}",
            " * tag 7: single-tag poses biased 10 cm",
            " * residuals are 5.0x the published std",
            " * 1 errors logged",
        ] {
            assert!(all.contains(part), "no '{part}' in:\n{all}");
        }
        let of = |window: Window| report(&run, &window);
        let q12 = |name: &str| {
            of(Window {
                in_match: Some(name.into()),
                ..Default::default()
            })
        };
        // From a second before it to a second after
        assert!(q12("Q12").unwrap().contains("match Q12"));
        assert!(q12("Q12").unwrap().contains("frames 600"));
        assert!(q12("Q13").is_err());
        let from_to = |from, to| {
            of(Window {
                from,
                to,
                in_match: None,
            })
        };
        let early = from_to(None, Some(1.995)).unwrap();
        assert!(early.contains("frames 200"), "{early}");
        assert!(from_to(Some(60.0), None).unwrap().contains("no frames"));
        fs::remove_dir_all(run).unwrap();
    }
}
