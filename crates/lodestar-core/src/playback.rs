//! A recording, opened to look through: what happened when, in any part of it, and at any moment.
use crate::Result;
use lodestone_common::config::{FIELD_LENGTH_M, FIELD_WIDTH_M};
use lodestone_common::field::{Layout, parse_layout, shipped_layout};
use lodestone_common::geometry::wrap;
use lodestone_common::recording::{events_in, is_part, table};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;
use std::io::{Read, Seek};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// Times are kept as whole tenths of a millisecond since the start.
const TICKS: f64 = 1e4;
/// Shorter times without a pose aren't worth pointing out.
const GAP_S: f64 = 0.25;
const MOST_GAPS: usize = 25;
/// Of each kind of thing that happened.
const MOST_EVENTS: usize = 40;
/// How long a pose stays on screen after its frame.
const HOLD_S: f64 = 0.1;
/// How long the robot's own pose does.
const ROBOT_HOLD_S: f64 = 0.25;
const TRAIL_S: f64 = 3.0;
const TRAIL_POINTS: usize = 90;

/// One camera frame, kept small: ten hours have 13 million.
#[derive(Clone, Copy)]
struct Frame {
    t: u32,
    x: f32,
    y: f32,
    theta: f32,
    /// From the robot's own pose at the same time, in m and rad. NaN if that's not known.
    off: f32,
    turned: f32,
    /// In cm.
    distance: u16,
    /// In mm.
    std: u16,
    /// In hundredths of a ms.
    work: u16,
    latency: u16,
    tags: u16,
    skipped: u8,
    why: u8,
    state: u8,
    published: bool,
}

/// Nothing was recorded there.
const NONE: u16 = u16::MAX;

#[derive(Clone, Copy)]
struct RobotPose {
    t: u32,
    /// On the robot's clock, in s.
    at: f64,
    pose: [f32; 3],
}

struct Second {
    t: u32,
    temperature: Option<f32>,
    mode: String,
    in_match: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Moment {
    /// In s since the start.
    pub t: f64,
    pub kind: &'static str,
    pub text: String,
    /// For how long, if that's what it's about.
    pub seconds: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Picture {
    pub t: f64,
    /// In the recording's folder.
    pub file: String,
}

#[derive(Debug, Serialize)]
pub struct Tag {
    pub id: i32,
    pub x: f64,
    pub y: f64,
    pub yaw: f64,
}

#[derive(Debug, Serialize)]
pub struct MatchTime {
    pub name: String,
    pub from: f64,
    pub to: f64,
}

/// What doesn't change while looking through it.
#[derive(Debug, Serialize)]
pub struct Overview {
    /// Its name, which is when it started, and the name the camera had.
    pub id: Option<String>,
    pub camera: Option<String>,
    pub seconds: f64,
    /// On the camera's clock, in s since 1970.
    pub started: Option<f64>,
    pub version: Option<String>,
    pub bench: bool,
    pub has_robot: bool,
    /// Of the camera, in ms: how long there is for the work on each frame.
    pub period_ms: Option<f64>,
    pub field: [f64; 2],
    pub tags: Vec<Tag>,
    /// The name of a field layout that couldn't be found, so the tags aren't known.
    pub no_layout: Option<String>,
    pub matches: Vec<MatchTime>,
    pub moments: Vec<Moment>,
    pub pictures: Vec<Picture>,
}

/// A part of a recording, in slices of equal length.
#[derive(Debug, Default, Serialize)]
pub struct Part {
    /// Frames in each slice, and how many of them had a tag and a pose.
    pub frames: Vec<u32>,
    pub with_tag: Vec<u32>,
    pub with_pose: Vec<u32>,
    /// The most work on a frame, in ms.
    pub work: Vec<Option<f32>>,
    /// The furthest from the robot's own pose, in m.
    pub off: Vec<Option<f32>>,
    /// The last pose in each slice.
    pub path: Vec<Option<[f32; 2]>>,
    pub numbers: Numbers,
}

/// Something about a part of a recording, in words the page puts next to it.
#[derive(Debug, Default, Serialize)]
pub struct Numbers {
    pub frames: usize,
    pub fps: Option<f64>,
    pub skipped: usize,
    pub with_tag: usize,
    pub with_pose: usize,
    pub longest_gap_s: f64,
    pub work_ms: Option<[f64; 2]>,
    pub latency_ms: Option<[f64; 2]>,
    pub std_m: Option<[f64; 2]>,
    pub off_m: Option<[f64; 2]>,
    pub hottest: Option<f32>,
    /// Why frames with a tag gave no pose, most often first.
    pub reasons: Vec<(&'static str, usize)>,
    /// Frames each tag was in, most first.
    pub tags: Vec<(i32, usize)>,
}

#[derive(Debug, Serialize)]
pub struct Now {
    /// Of the frame that's shown, in s since the start.
    pub t: f64,
    pub tags: Vec<i32>,
    pub published: bool,
    /// Why there's no pose.
    pub why: &'static str,
    pub state: &'static str,
    /// This frame's, or the last one if that was just before.
    pub pose: Option<[f32; 3]>,
    pub robot: Option<[f32; 3]>,
    pub off_m: Option<f32>,
    pub turned: Option<f32>,
    pub distance_m: Option<f64>,
    pub std_m: Option<f64>,
    pub work_ms: Option<f64>,
    pub latency_ms: Option<f64>,
    pub temperature: Option<f32>,
    pub mode: String,
    pub in_match: String,
    /// Where it was in the last few seconds. A gap is a pause in poses.
    pub trail: Vec<Option<[f32; 2]>>,
    pub robot_trail: Vec<[f32; 2]>,
}

/// In the order of `Frame::why`.
const REASONS: [&str; 10] = [
    "",
    "No tag in view",
    "Where the strip was isn't certain",
    "No tag could be measured",
    "No tag gave one clear pose",
    "The tags were too far away",
    "The pose was too uncertain",
    "Waiting for more frames that agree",
    "Disagrees with the poses before it",
    "It wasn't sent",
];

fn why(published: bool, tags: usize, strip: &str, path: &str, gate: &str) -> u8 {
    match (published, path, gate) {
        (true, ..) => 0,
        (_, _, "new_pending") => 7,
        (_, _, "rej_pending") => 8,
        (_, "no_single", _) => 3,
        (_, "no_tag_pose", _) => 4,
        (_, "far_multi", _) => 5,
        (_, "uncertain", _) => 6,
        _ if strip.is_empty() => 2,
        _ if tags == 0 => 1,
        _ => 9,
    }
}

const STATES: [&str; 6] = [
    "Searching",
    "Following",
    "Just lost it",
    "Looking nearby",
    "Searching everywhere",
    "",
];

/// Poses in recordings from before 0.5.0-rc.6 are from the blue alliance's corner.
#[derive(Clone, Copy)]
enum Origin {
    Center,
    Corner,
    /// Bench mode's tag stood in the middle and faced the same way as now.
    BenchCorner,
}

impl Origin {
    fn of(meta: &Value) -> Self {
        match (meta["field_origin"].is_null(), meta["bench"] == true) {
            (false, _) => Self::Center,
            (true, false) => Self::Corner,
            (true, true) => Self::BenchCorner,
        }
    }

    fn center(self, [x, y, theta]: [f64; 3]) -> [f32; 3] {
        let (cx, cy) = (x - FIELD_LENGTH_M / 2.0, y - FIELD_WIDTH_M / 2.0);
        let [x, y, theta] = match self {
            Self::Center => [x, y, theta],
            Self::Corner => [-cx, -cy, wrap(theta + PI)],
            Self::BenchCorner => [cx, cy, theta],
        };
        [x as f32, y as f32, theta as f32]
    }
}

pub struct Playback {
    meta: Value,
    frames: Vec<Frame>,
    robot: Vec<RobotPose>,
    system: Vec<Second>,
    /// Each combination of tags, once. Frames have its place in here.
    tag_sets: Vec<Vec<i32>>,
    events: Vec<Value>,
    start: f64,
}

/// A frame before the parts are put together.
struct Row {
    t: f64,
    /// On the robot's clock, in s.
    capture: f64,
    frame: Frame,
}

fn number(cell: &str) -> Option<f64> {
    cell.parse().ok().filter(|v: &f64| v.is_finite())
}

/// As a whole number of small steps. Large ones stay just below `NONE`.
fn small(cell: &str, steps: f64) -> u16 {
    number(cell).map_or(NONE, |v| (v * steps).round().clamp(0.0, 65534.0) as u16)
}

fn large(v: u16, steps: f64) -> Option<f64> {
    (v != NONE).then(|| f64::from(v) / steps)
}

/// Reads each part of `frames`, several at once. A part has up to ten minutes.
fn read_parts(files: &[Vec<u8>], origin: Origin) -> (Vec<Vec<Row>>, Sets) {
    let next = AtomicUsize::new(0);
    let done = Mutex::new((Vec::new(), Sets::default()));
    let workers = thread::available_parallelism().map_or(2, |n| n.get().min(6));
    thread::scope(|s| {
        for _ in 0..workers.min(files.len()) {
            s.spawn(|| {
                while let Some(file) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut sets = Sets::default();
                    let mut rows = read_frames(file, origin, &mut sets);
                    let mut done = done.lock().unwrap_or_else(|e| e.into_inner());
                    let mut cells = vec![""; sets.all.len()];
                    for (cell, place) in &sets.places {
                        cells[usize::from(*place)] = cell;
                    }
                    let places: Vec<_> = cells.iter().map(|c| done.1.place(c).0).collect();
                    for row in &mut rows {
                        row.frame.tags = places[usize::from(row.frame.tags)];
                    }
                    done.0.push(rows);
                }
            });
        }
    });
    done.into_inner().unwrap_or_else(|e| e.into_inner())
}

fn read_frames(file: &[u8], origin: Origin, sets: &mut Sets) -> Vec<Row> {
    let columns = [
        "t",
        "cap_us",
        "skip",
        "strip_y",
        "state",
        "tags",
        "path",
        "gate",
        "pub",
        "x",
        "y",
        "th",
        "sx",
        "dist",
        "proc_ms",
        "pose_lat_ms",
    ];
    let mut all = Vec::new();
    table(file, columns, |c| {
        let Some(t) = number(c[0]) else { return };
        let (tags, count) = sets.place(c[5]);
        let published = c[8] == "1";
        let at = |i: usize| number(c[i]).unwrap_or(f64::NAN);
        let pose = match published {
            true => origin.center([at(9), at(10), at(11)]),
            false => [f32::NAN; 3],
        };
        all.push(Row {
            t,
            capture: number(c[1]).map_or(f64::NAN, |v| v * 1e-6),
            frame: Frame {
                t: 0,
                x: pose[0],
                y: pose[1],
                theta: pose[2],
                off: f32::NAN,
                turned: f32::NAN,
                distance: small(c[13], 100.0),
                std: small(c[12], 1000.0),
                work: small(c[14], 100.0),
                latency: small(c[15], 100.0),
                tags,
                skipped: c[2].parse::<u32>().map_or(0, |v| v.min(255) as u8),
                why: why(published, count, c[3], c[6], c[7]),
                state: c[4].parse().unwrap_or(5).min(5),
                published,
            },
        });
    });
    all
}

/// Combinations of tags, each kept once.
#[derive(Default)]
struct Sets {
    all: Vec<Vec<i32>>,
    places: HashMap<String, u16>,
}

impl Sets {
    /// Its place, and how many tags are in it.
    fn place(&mut self, cell: &str) -> (u16, usize) {
        let place = match self.places.get(cell) {
            Some(p) => *p,
            None => {
                let tags = cell.split(' ').filter_map(|t| t.parse().ok()).collect();
                // More combinations than fit don't happen on a field
                let place = self.all.len().min(65535) as u16;
                if place < u16::MAX {
                    self.all.push(tags);
                }
                let place = place.min(65534);
                self.places.insert(cell.into(), place);
                place
            }
        };
        (place, self.all[usize::from(place)].len())
    }
}

impl Playback {
    /// Reads the `.tar` of a recording. Files that a viewer doesn't need may be missing.
    pub fn read(from: impl Read + Seek) -> Result<Self> {
        let damaged = |e| format!("This isn't a recording, or part of it is missing ({e}).");
        let mut archive = tar::Archive::new(from);
        let (mut meta, mut events) = (Value::Null, Vec::new());
        let mut parts = Vec::new();
        let (mut robot, mut system) = (Vec::new(), Vec::new());
        for entry in archive.entries_with_seek().map_err(damaged)? {
            let mut entry = entry.map_err(damaged)?;
            let path = entry.path().map_err(damaged)?.into_owned();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let tables = ["frames", "robot", "system"];
            let table_name = tables.into_iter().find(|t| is_part(&name, t));
            if table_name.is_none() && name != "meta.json" && name != "events.jsonl" {
                continue;
            }
            let mut file = Vec::new();
            entry.read_to_end(&mut file).map_err(damaged)?;
            match table_name {
                Some("frames") => parts.push(file),
                Some("robot") => table(&file[..], ["t", "server_t", "x", "y", "th"], |c| {
                    if let [Some(t), Some(at), Some(x), Some(y), Some(theta)] = c.map(number) {
                        robot.push((t, at, [x, y, theta]));
                    }
                }),
                Some(_) => table(&file[..], ["t", "temp_c", "mode", "match"], |c| {
                    if let Some(t) = number(c[0]) {
                        system.push((t, number(c[1]), c[2].to_string(), c[3].to_string()));
                    }
                }),
                None if name == "meta.json" => {
                    meta = serde_json::from_slice(&file).unwrap_or_default();
                }
                None => events_in(&file[..], |e| events.push(e)),
            }
        }
        let origin = Origin::of(&meta);
        let (mut rows, sets) = read_parts(&parts, origin);
        drop(parts);
        // Parts can come in any order
        rows.retain(|part| !part.is_empty());
        rows.sort_by(|a, b| a[0].t.total_cmp(&b[0].t));
        let Some(start) = rows.first().map(|part| part[0].t) else {
            return Err("There are no frames in this recording.".into());
        };
        let ticks = |t: f64| {
            ((t - start) * TICKS)
                .round()
                .clamp(0.0, f64::from(u32::MAX)) as u32
        };

        let mut robot: Vec<_> = robot
            .into_iter()
            .map(|(t, at, pose)| RobotPose {
                t: ticks(t),
                at,
                pose: origin.center(pose),
            })
            .collect();
        robot.sort_by(|a, b| a.at.total_cmp(&b.at));

        // Each part goes away once it's in here, so there's never twice as much
        let mut frames = Vec::with_capacity(rows.iter().map(Vec::len).sum());
        for part in rows {
            for row in part {
                let mut f = row.frame;
                f.t = ticks(row.t);
                if f.published
                    && let Some([x, y, theta]) = robot_at(&robot, row.capture)
                {
                    f.off = (f.x - x).hypot(f.y - y);
                    f.turned = wrap(f64::from(f.theta - theta)) as f32;
                }
                frames.push(f);
            }
        }
        frames.sort_by_key(|f| f.t);
        robot.sort_by_key(|r| r.t);
        let mut system: Vec<_> = system
            .into_iter()
            .map(|(t, temperature, mode, in_match)| Second {
                t: ticks(t),
                temperature: temperature.map(|v| v as f32),
                mode,
                in_match,
            })
            .collect();
        system.sort_by_key(|s| s.t);
        Ok(Self {
            meta,
            frames,
            robot,
            system,
            tag_sets: sets.all,
            events,
            start,
        })
    }

    /// The field layout it used, if Lodestar doesn't have that one.
    pub fn missing_layout(&self) -> Option<&str> {
        let name = self.meta["layout"].as_str()?;
        (self.meta["bench"] != true && shipped_layout(name).is_none()).then_some(name)
    }

    /// `layout` is the text of the one from `missing_layout`.
    pub fn overview(&self, layout: Option<&str>) -> Overview {
        let bench = self.meta["bench"] == true;
        let name = self.meta["layout"].as_str().unwrap_or_default();
        let text = shipped_layout(name).or(layout);
        let found = text.and_then(|t| parse_layout(name, t).ok());
        let tags = match (&found, bench) {
            // In bench mode, any tag counts as one in the middle of the field
            (_, true) => self
                .numbers_of_tags(&self.frames)
                .into_iter()
                .map(|(id, _)| Tag {
                    id,
                    x: 0.0,
                    y: 0.0,
                    yaw: 0.0,
                })
                .collect(),
            (Some((layout, _)), _) => tags_of(layout),
            _ => Vec::new(),
        };
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(Into::into);
        Overview {
            id: text(&self.meta["id"]),
            camera: text(&self.meta["settings"]["device_name"]),
            seconds: self.seconds(),
            started: self.meta["started_wall"].as_f64(),
            version: text(&self.meta["version"]),
            bench,
            has_robot: !self.robot.is_empty(),
            period_ms: self.meta["frame_period_s"].as_f64().map(|s| s * 1e3),
            field: [FIELD_LENGTH_M, FIELD_WIDTH_M],
            tags,
            no_layout: (!bench && found.is_none()).then(|| name.to_string()),
            matches: self.matches(),
            moments: self.moments(),
            pictures: self.pictures(),
        }
    }

    fn seconds(&self) -> f64 {
        self.frames.last().map_or(0.0, |f| f64::from(f.t) / TICKS)
    }

    fn matches(&self) -> Vec<MatchTime> {
        let mut all: Vec<MatchTime> = Vec::new();
        for s in self.system.iter().filter(|s| !s.in_match.is_empty()) {
            let t = f64::from(s.t) / TICKS;
            match all.iter_mut().find(|m| m.name == s.in_match) {
                Some(m) => m.to = t,
                None => all.push(MatchTime {
                    name: s.in_match.clone(),
                    from: (t - 1.0).max(0.0),
                    to: t,
                }),
            }
        }
        all
    }

    fn since_start(&self, event: &Value) -> Option<f64> {
        let t = event["t"].as_f64()? - self.start;
        (t <= self.seconds() + 5.0).then(|| t.clamp(0.0, self.seconds()))
    }

    fn pictures(&self) -> Vec<Picture> {
        let of = |e: &Value| {
            let file = e["file"].as_str().filter(|_| e["kind"] == "snapshot")?;
            Some(Picture {
                t: self.since_start(e)?,
                file: file.into(),
            })
        };
        self.events.iter().filter_map(of).collect()
    }

    /// Times without a pose: from, to, and frames with a tag in between.
    fn gaps(&self) -> Vec<(u32, u32, usize)> {
        let shortest = (GAP_S * TICKS) as u32;
        let (mut all, mut from, mut with_tag) = (Vec::new(), 0, 0);
        let end = self.frames.last().map(|f| f.t);
        for f in &self.frames {
            if f.published || Some(f.t) == end {
                if f.t - from >= shortest {
                    all.push((from, f.t, with_tag));
                }
                (from, with_tag) = (f.t, 0);
            } else if !self.tags(f).is_empty() {
                with_tag += 1;
            }
        }
        all
    }

    /// What's worth a look, in order.
    fn moments(&self) -> Vec<Moment> {
        let mut all = Vec::new();
        let mut gaps = self.gaps();
        gaps.sort_by_key(|(from, to, _)| std::cmp::Reverse(to - from));
        for (from, to, with_tag) in gaps.into_iter().take(MOST_GAPS) {
            let inside = self.between(from, to);
            let seconds = f64::from(to - from) / TICKS;
            let why = match reasons(inside).first() {
                Some((reason, _)) if with_tag * 2 > inside.len() => *reason,
                // A few frames at its ends don't count
                Some(_) if with_tag * 20 > inside.len() => "Mostly no tag in view",
                _ => REASONS[1],
            };
            all.push(Moment {
                t: f64::from(from) / TICKS,
                kind: "gap",
                text: format!("No pose for {}. {why}.", lasted(seconds)),
                seconds: Some(seconds),
            });
        }
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for e in &self.events {
            let Some((kind, text)) = say(e) else { continue };
            let Some(t) = self.since_start(e) else {
                continue;
            };
            let count = counts.entry(kind).or_default();
            *count += 1;
            if *count <= MOST_EVENTS {
                all.push(Moment {
                    t,
                    kind,
                    text,
                    seconds: None,
                });
            }
        }
        all.sort_by(|a, b| a.t.total_cmp(&b.t));
        all
    }

    fn tags(&self, f: &Frame) -> &[i32] {
        &self.tag_sets[usize::from(f.tags)]
    }

    fn between(&self, from: u32, to: u32) -> &[Frame] {
        let a = self.frames.partition_point(|f| f.t < from);
        let b = self.frames.partition_point(|f| f.t < to);
        &self.frames[a..b.max(a)]
    }

    fn numbers_of_tags(&self, frames: &[Frame]) -> Vec<(i32, usize)> {
        let mut sets = vec![0usize; self.tag_sets.len()];
        for f in frames {
            sets[usize::from(f.tags)] += 1;
        }
        let mut tags: BTreeMap<i32, usize> = BTreeMap::new();
        for (set, n) in self.tag_sets.iter().zip(sets).filter(|(_, n)| *n > 0) {
            for tag in set {
                *tags.entry(*tag).or_default() += n;
            }
        }
        let mut tags: Vec<_> = tags.into_iter().collect();
        tags.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        tags
    }

    /// From and to are in s since the start.
    pub fn part(&self, from: f64, to: f64, slices: usize) -> Part {
        let slices = slices.clamp(1, 4000);
        let from = from.max(0.0);
        let width = ((to - from) / slices as f64).max(1.0 / TICKS);
        let ticks = |t: f64| (t * TICKS).round() as u32;
        let mut part = Part::default();
        for i in 0..slices {
            let a = ticks(from + width * i as f64);
            let inside = self.between(a, ticks(from + width * (i + 1) as f64));
            let count = |wanted: &dyn Fn(&Frame) -> bool| {
                inside.iter().filter(|f| wanted(f)).count() as u32
            };
            part.frames.push(inside.len() as u32);
            part.with_tag.push(count(&|f| !self.tags(f).is_empty()));
            part.with_pose.push(count(&|f| f.published));
            let work = inside.iter().map(|f| f.work).filter(|w| *w != NONE).max();
            part.work.push(work.map(|w| f32::from(w) / 100.0));
            let off = inside.iter().map(|f| f.off).filter(|v| !v.is_nan());
            part.off.push(off.reduce(f32::max));
            let last = inside.iter().rfind(|f| f.published);
            part.path.push(last.map(|f| [f.x, f.y]));
        }
        // The very last frame belongs to the end too
        part.numbers = self.numbers(ticks(from), ticks(to).saturating_add(1));
        part
    }

    fn numbers(&self, from: u32, to: u32) -> Numbers {
        let frames = self.between(from, to);
        let [Some(first), Some(last)] = [frames.first(), frames.last()] else {
            return Numbers::default();
        };
        let took = f64::from(last.t - first.t) / TICKS;
        let mut longest = 0;
        let mut since = first.t;
        for f in frames.iter().filter(|f| f.published) {
            longest = longest.max(f.t - since);
            since = f.t;
        }
        longest = longest.max(last.t - since);
        let seconds = self.system.iter().filter(|s| (from..to).contains(&s.t));
        Numbers {
            frames: frames.len(),
            fps: (took > 0.0).then(|| (frames.len() - 1) as f64 / took),
            skipped: frames.iter().map(|f| usize::from(f.skipped)).sum(),
            with_tag: frames.iter().filter(|f| !self.tags(f).is_empty()).count(),
            with_pose: frames.iter().filter(|f| f.published).count(),
            longest_gap_s: f64::from(longest) / TICKS,
            work_ms: middle_and_high(frames.iter().map(|f| f.work), 100.0),
            latency_ms: middle_and_high(frames.iter().map(|f| f.latency), 100.0),
            std_m: middle_and_high(frames.iter().map(|f| f.std), 1000.0),
            off_m: middle_and_high(
                frames.iter().map(|f| match f.off.is_nan() {
                    true => NONE,
                    false => (f.off * 1000.0).min(65534.0) as u16,
                }),
                1000.0,
            ),
            hottest: seconds.filter_map(|s| s.temperature).reduce(f32::max),
            reasons: reasons(frames),
            tags: self.numbers_of_tags(frames),
        }
    }

    /// The frame at that time, or `step` frames from it.
    pub fn now(&self, t: f64, step: i32) -> Now {
        let ticks = (t.max(0.0) * TICKS).round() as u32;
        let after = self.frames.partition_point(|f| f.t <= ticks);
        let last = self.frames.len() - 1;
        let i = after.saturating_sub(1);
        let i = i.saturating_add_signed(step as isize).min(last);
        let f = &self.frames[i];
        let since = |s: f64| f.t.saturating_sub((s * TICKS) as u32);

        let held = self.frames[..=i].iter().rev();
        let held = held.take_while(|p| p.t >= since(HOLD_S));
        let pose = held.into_iter().find(|p| p.published);
        let robot_end = self.robot.partition_point(|r| r.t <= f.t);
        let robot = self.robot[..robot_end].last();
        let robot = robot.filter(|r| r.t >= since(ROBOT_HOLD_S));
        let second = self.system.partition_point(|s| s.t <= f.t);
        let second = self.system.get(second.min(self.system.len().max(1) - 1));

        let start = since(TRAIL_S);
        let step = ((f.t - start) as usize / TRAIL_POINTS).max(1) as u32;
        let trail = (0..TRAIL_POINTS as u32).filter_map(|n| {
            let a = start + n * step;
            let inside = self.between(a, a + step);
            let last = inside.iter().rfind(|p| p.published);
            (!inside.is_empty()).then(|| last.map(|p| [p.x, p.y]))
        });
        let robot_start = self.robot.partition_point(|r| r.t < start);
        let robot_part = &self.robot[robot_start.min(robot_end)..robot_end];
        let every = (robot_part.len() / TRAIL_POINTS).max(1);

        let known = |v: f32| (!v.is_nan()).then_some(v);
        Now {
            t: f64::from(f.t) / TICKS,
            tags: self.tags(f).to_vec(),
            published: f.published,
            why: REASONS[usize::from(f.why)],
            state: STATES[usize::from(f.state)],
            pose: pose.map(|p| [p.x, p.y, p.theta]),
            robot: robot.map(|r| r.pose),
            off_m: known(f.off),
            turned: known(f.turned),
            distance_m: large(f.distance, 100.0),
            std_m: large(f.std, 1000.0),
            work_ms: large(f.work, 100.0),
            latency_ms: large(f.latency, 100.0),
            temperature: second.and_then(|s| s.temperature),
            mode: second.map_or(String::new(), |s| s.mode.clone()),
            in_match: second.map_or(String::new(), |s| s.in_match.clone()),
            trail: trail.collect(),
            robot_trail: robot_part
                .iter()
                .step_by(every)
                .map(|r| [r.pose[0], r.pose[1]])
                .collect(),
        }
    }
}

fn tags_of(layout: &Layout) -> Vec<Tag> {
    let each = |t: &lodestone_common::field::Tag| {
        let (at, face) = (t.position(), t.normal());
        Tag {
            id: t.id,
            x: at.x,
            y: at.y,
            yaw: face.y.atan2(face.x),
        }
    };
    layout.tags().iter().map(each).collect()
}

/// Where the robot was at a time on its clock, if it said so just before and after.
fn robot_at(robot: &[RobotPose], at: f64) -> Option<[f32; 3]> {
    if at.is_nan() {
        return None;
    }
    let i = robot.partition_point(|r| r.at < at);
    let (a, b) = (robot.get(i.checked_sub(1)?)?, robot.get(i)?);
    if b.at - a.at > 0.1 {
        return None;
    }
    let part = ((at - a.at) / (b.at - a.at)) as f32;
    let turn = wrap(f64::from(b.pose[2] - a.pose[2])) as f32;
    Some([
        a.pose[0] + part * (b.pose[0] - a.pose[0]),
        a.pose[1] + part * (b.pose[1] - a.pose[1]),
        a.pose[2] + part * turn,
    ])
}

/// Why frames with a tag have no pose, most often first.
fn reasons(frames: &[Frame]) -> Vec<(&'static str, usize)> {
    let mut counts = [0; REASONS.len()];
    for f in frames {
        counts[usize::from(f.why)] += 1;
    }
    // Neither a pose nor an empty view needs a reason
    let all = REASONS.into_iter().zip(counts).skip(2);
    let mut all: Vec<_> = all.filter(|(_, n)| *n > 0).collect();
    all.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    all
}

/// The middle one, and one that only 1 in 100 are above.
fn middle_and_high(values: impl Iterator<Item = u16>, steps: f64) -> Option<[f64; 2]> {
    let mut counts = vec![0usize; usize::from(NONE)];
    let mut n = 0;
    for v in values.filter(|v| *v != NONE) {
        counts[usize::from(v)] += 1;
        n += 1;
    }
    let at = |part: f64| {
        let mut left = ((n as f64 * part) as usize).min(n.max(1) - 1);
        let mut found = 0;
        for (v, count) in counts.iter().enumerate() {
            if left < *count {
                found = v;
                break;
            }
            left -= count;
        }
        found as f64 / steps
    };
    (n > 0).then(|| [at(0.5), at(0.99)])
}

fn lasted(seconds: f64) -> String {
    match seconds {
        s if s < 9.95 => format!("{s:.1} s"),
        s if s < 90.0 => format!("{s:.0} s"),
        s if s < 3600.0 => format!("{} min {:.0} s", (s / 60.0).floor(), (s % 60.0).floor()),
        s => format!("{:.1} h", s / 3600.0),
    }
}

/// Puts an event into words, if it's worth pointing out.
fn say(e: &Value) -> Option<(&'static str, String)> {
    let text = |k: &str| e[k].as_str().unwrap_or("?");
    let number = |k: &str| e[k].as_f64().unwrap_or(0.0);
    Some(match e["kind"].as_str()? {
        "gate_reset" => (
            "jump",
            format!(
                "The pose jumped {:.2} m and turned {:.0}°.",
                number("jump_m"),
                number("dhdg_deg").abs()
            ),
        ),
        "skip_burst" => (
            "trouble",
            format!("{:.0} frames were dropped.", number("n")),
        ),
        "slow_frame" => ("trouble", "Work on a frame took too long.".into()),
        "error" => ("trouble", format!("Lodestone stopped: {}", text("error"))),
        "disk" => ("trouble", "The camera's storage was nearly full.".into()),
        "settings" => {
            let names = e["changed"].as_object()?.keys().cloned();
            let names: Vec<_> = names.collect();
            ("change", format!("Settings changed: {}.", names.join(", ")))
        }
        "bench" => ("change", "Bench mode ended.".into()),
        "nt" => match e["connected"].as_bool()? {
            true => ("robot", "Connected to the robot.".into()),
            false if text("server").is_empty() => return None, // it never was
            false => ("robot", "Lost the connection to the robot.".into()),
        },
        "fms" => {
            let mode = match text("mode") {
                "auto" => "Autonomous",
                "teleop" => "Teleop",
                "test" => "Test mode",
                "estop" => "Emergency stop",
                _ => "Disabled",
            };
            let name = e["match"].as_str().filter(|m| !m.is_empty());
            let name = name.map_or(String::new(), |m| format!(" in {m}"));
            ("robot", format!("{mode}{name}."))
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
