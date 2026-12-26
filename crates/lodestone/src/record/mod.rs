//! Records what the pipeline does, in the data folder: every frame, tag and robot pose, the
//! computer's load, events, and pictures of frames worth a look.
//!
//! The pipeline's thread only formats text, after the frame's pose is sent and the strip is on
//! its way. `files` does the rest on its own thread.
mod files;
mod format;
mod read;
pub mod report;

use crate::camera::SENSOR_W;
use crate::pipeline::{Counts, Pipeline};
use crate::strip_camera::StripFrame;
use crate::system::mono;
use crate::vision::{Path as Solve, Solution, TagOutcome, tag_rows};
pub(crate) use files::size;
use files::{Item, Picture, Writer, wall, write_whole};
use lodestone_common::Pose2d;
use lodestone_common::gate::GateDecision;
use lodestone_common::geometry::wrap;
use lodestone_common::settings::{Settings, expand_user};
use lodestone_common::tracker::{PoseSource, TrackerState};
use lodestone_napa::Detection;
use lodestone_nt::Fms;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::{fs, io};

const HAND_OVER_S: f64 = 0.5;
const SUMMARY_S: f64 = 10.0;
/// Without a pose for this long, the track is lost.
const LOST_S: f64 = 0.25;

/// One frame, and when each step of it was done.
pub struct Frame<'a> {
    pub frame: StripFrame,
    pub image: &'a [u8],
    pub pipeline: &'a Pipeline,
    pub solution: Option<&'a Solution>,
    /// Where the track was before this frame.
    pub track: Option<Pose2d>,
    /// Middle of the exposure on the robot's clock.
    pub capture_us: f64,
    /// Exposure to sent, if there was a pose.
    pub sent_ms: Option<f64>,
    pub next_y: i32,
    pub source: Option<PoseSource>,
    /// How long the pipeline had waited for it.
    pub waited: f64,
    pub received: f64,
    pub detected: f64,
    pub solved: f64,
    pub decided: f64,
    pub moved: f64,
}

/// Once a second.
pub struct Second<'a> {
    pub pipeline: &'a Pipeline,
    pub live: &'a Settings,
    pub fps: f64,
    pub pps: f64,
    pub latency_p50_p99: Option<(f64, f64)>,
    pub connected: bool,
    pub synced: bool,
    pub robot_age_ms: Option<f64>,
    pub fms: Fms,
}

pub struct Recorder {
    pub id: String,
    pub folder: PathBuf,
    code: String,
    start: f64,
    to: Sender<Item>,
    writer: Option<JoinHandle<()>>,

    frames: String,
    detections: String,
    robot: String,
    events: Vec<Value>,
    next_hand_over: f64,
    next_summary: f64,

    event_counts: BTreeMap<&'static str, u64>,
    /// When a repeating event was last written, and how many were left out since.
    repeats: HashMap<&'static str, (f64, u64)>,
    pictures: i64,
    picture_limit: i64,
    last_picture: HashMap<&'static str, f64>,

    state: TrackerState,
    states: [u64; 5],
    /// The strip of the last frame, and whether a tag there gave a pose.
    last_frame: Option<(i32, bool)>,
    last_pose: Option<(f64, Vec<i32>)>,
    /// Since when poses have been coming.
    tracking_since: Option<f64>,
    outages: u64,
    robot_poses: u64,
    last_robot_pose: Option<f64>,
    robot_active: bool,
    /// Connected, and clock agreed.
    nt: Option<(bool, bool)>,
    fms: Option<Fms>,
    matches: BTreeSet<String>,
    work: Vec<f64>,
    delivery: Vec<f64>,
}

/// What to add to an event so that it can be placed in time.
fn stamp(mut event: Value) -> Value {
    event["t"] = round(mono(), 6);
    event["wall"] = round(wall(), 3);
    event
}

fn round(v: f64, digits: i32) -> Value {
    let k = 10f64.powi(digits);
    ((v * k).round() / k).into()
}

/// Empty if there's nothing.
fn or_empty(v: Option<impl std::fmt::Display>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

fn at(sorted: &[f64], q: f64) -> Option<f64> {
    let i = (q * sorted.len() as f64) as usize;
    sorted.get(i.min(sorted.len().saturating_sub(1))).copied()
}

impl Recorder {
    /// `meta` describes the run. `tag` is added to its name.
    pub fn new(s: &Settings, core: Option<usize>, tag: &str, meta: Value) -> io::Result<Self> {
        let root = expand_user(Path::new(&s.data_dir));
        let (id, folder) = new_folder(&root, tag)?;
        fs::create_dir(folder.join("snapshots"))?;
        fs::write(root.join("README.md"), format::readme())?;
        let code = lodestone_common::sha1::hex(&fs::read(std::env::current_exe()?)?);
        let code = code[..12].to_string();
        let mut about = json!({
            "id": id, "format": 1, "code_hash": code, "version": env!("CARGO_PKG_VERSION"),
            "started": crate::serve::local_time(), "started_wall": wall(),
            "host": trimmed("/proc/sys/kernel/hostname"),
            "kernel": trimmed("/proc/sys/kernel/osrelease"),
            "boot_id": trimmed("/proc/sys/kernel/random/boot_id"),
            "pid": std::process::id(), "argv": std::env::args().collect::<Vec<_>>(),
        });
        if let (Value::Object(about), Value::Object(meta)) = (&mut about, meta) {
            about.extend(meta);
        }
        write_whole(&folder.join("meta.json"), &about)?;
        // SAFETY: no arguments, can't fail.
        let writer = Writer::new(
            &root,
            &folder,
            s.data_max_gb,
            unsafe { libc::gettid() },
            core,
        )?;
        let (to, items) = channel();
        let thread = std::thread::Builder::new().name("recorder".into());
        let writer = thread.spawn(move || writer.run(&items))?;
        let now = mono();
        let mut r = Self {
            start: now,
            to,
            writer: Some(writer),
            frames: String::new(),
            detections: String::new(),
            robot: String::new(),
            events: Vec::new(),
            next_hand_over: now + HAND_OVER_S,
            next_summary: now + SUMMARY_S,
            event_counts: BTreeMap::new(),
            repeats: HashMap::new(),
            pictures: 0,
            picture_limit: if s.snapshots { s.snapshot_limit } else { 0 },
            last_picture: HashMap::new(),
            state: TrackerState::Idle,
            states: [0; 5],
            last_frame: None,
            last_pose: None,
            tracking_since: None,
            outages: 0,
            robot_poses: 0,
            last_robot_pose: None,
            robot_active: false,
            nt: None,
            fms: None,
            matches: BTreeSet::new(),
            work: Vec::with_capacity(512),
            delivery: Vec::with_capacity(512),
            id,
            folder,
            code,
        };
        let start = json!({"id": r.id, "code_hash": r.code, "bench": about["bench"]});
        r.event("session_start", start);
        Ok(r)
    }

    pub fn event(&mut self, kind: &'static str, mut about: Value) {
        about["kind"] = kind.into();
        self.events.push(stamp(about));
        *self.event_counts.entry(kind).or_default() += 1;
    }

    /// At most one a second. The next one says how many were left out.
    fn repeating(&mut self, kind: &'static str, mut about: Value) {
        let now = mono();
        let (last, left_out) = self.repeats.entry(kind).or_insert((f64::NEG_INFINITY, 0));
        if now - *last < 1.0 {
            *left_out += 1;
            return;
        }
        if *left_out > 0 {
            about["suppressed"] = (*left_out).into();
        }
        (*last, *left_out) = (now, 0);
        self.event(kind, about);
    }

    /// Time on the robot's clock, and the pose.
    pub fn robot_pose(&mut self, now: f64, (t, x, y, theta): (f64, f64, f64, f64)) {
        let _ = writeln!(self.robot, "{now:.6},{t:.6},{x:.4},{y:.4},{theta:.5}");
        self.robot_poses += 1;
        self.last_robot_pose = Some(now);
    }

    pub fn frame(&mut self, f: &Frame) {
        let p = f.pipeline;
        // Nothing was looked for in a frame whose strip isn't known: the rest is from before
        let known = f.frame.strip_y.is_some();
        let tags: &[Detection] = if known { &p.detections } else { &[] };
        let path = p.path.filter(|_| known);
        let gate = p.decision.filter(|_| known);
        let state = p.tracker.state();
        self.rows(f, tags, path, gate, state);

        let work = (f.moved - f.received) * 1e3;
        self.work.push(work);
        self.delivery.push((f.received - f.frame.ts) * 1e3);
        self.states[state as usize] += 1;
        let seq = f.frame.seq;
        if gate == Some(GateDecision::Reset)
            && let (Some(old), Some(new)) = (f.track, f.solution)
        {
            let (a, b) = (old, new.pose);
            let jump = round((a.x - b.x).hypot(a.y - b.y), 3);
            let turn = round(wrap(b.theta - a.theta).abs().to_degrees(), 2);
            let about = json!({"jump_m": jump, "dhdg_deg": turn, "tags": new.tag_ids, "seq": seq});
            self.event("gate_reset", about);
        }
        if let Some(s) = f.solution {
            if self.tracking_since.is_none() {
                let gap = self
                    .last_pose
                    .as_ref()
                    .map(|l| round((f.received - l.0) * 1e3, 0));
                self.event("track_start", json!({"gap_ms": gap, "tags": s.tag_ids}));
                self.tracking_since = Some(f.received);
            }
            self.last_pose = Some((f.received, s.tag_ids.clone()));
        }
        if work > 2e3 * p.cfg.frame_period_s {
            let ms = |a: f64, b: f64| round((b - a) * 1e3, 2);
            let about = json!({
                "seq": seq, "ndet": tags.len(), "proc_ms": round(work, 2),
                "det_ms": ms(f.received, f.detected), "solve_ms": ms(f.detected, f.solved),
                "trk_ms": ms(f.solved, f.decided), "move_ms": ms(f.decided, f.moved),
            });
            self.repeating("slow_frame", about);
        }
        if f.frame.skipped >= 3 {
            self.repeating("skip_burst", json!({"n": f.frame.skipped, "seq": seq}));
        }
        if state != self.state {
            let (from, to) = (self.state.as_str(), state.as_str());
            self.event(
                "state",
                json!({"frm": from, "to": to, "y": f.next_y, "seq": seq}),
            );
            self.state = state;
        }
        if let Some(y) = f.frame.strip_y {
            self.maybe_picture(f, y, tags, path, gate);
            self.last_frame = Some((y, f.solution.is_some()));
        } else {
            self.last_frame = None;
        }
    }

    fn rows(
        &mut self,
        f: &Frame,
        tags: &[Detection],
        path: Option<Solve>,
        gate: Option<GateDecision>,
        state: TrackerState,
    ) {
        let p = f.pipeline;
        let ms = |a: f64, b: f64| (b - a) * 1e3;
        let known = f.frame.strip_y.is_some();
        let (clipped, unknown) = if known {
            (p.vision.clipped, p.vision.unknown)
        } else {
            (0, 0)
        };
        let ids: Vec<_> = tags.iter().map(|d| d.id.to_string()).collect();
        let pose = f.solution.map_or("0,,,,,,,,".into(), |s| {
            let (at, [sx, sy, st]) = (s.pose, s.std_devs);
            format!(
                "1,{:.4},{:.4},{:.5},{sx:.4},{sy:.4},{st:.5},{:.2},{}",
                at.x,
                at.y,
                at.theta,
                s.distance,
                s.tag_ids.len()
            )
        });
        let with_heading = p.with_heading.as_ref().filter(|_| known);
        let with_heading = with_heading.map_or(",,,".into(), |s| {
            let at = s.pose;
            format!("{:.4},{:.4},{:.5},{:.2}", at.x, at.y, at.theta, s.distance)
        });
        // Writing to a string can't fail
        let _ = writeln!(
            self.frames,
            "{:.6},{:.6},{},{:.3},{:.3},{},{},,{},{},{},{},{},{clipped},{unknown},{},{},{pose},\
             {:.3},{:.3},{:.3},{:.3},{:.3},{:.0},{},{with_heading}",
            f.received,
            f.frame.ts,
            f.frame.seq,
            ms(f.frame.ts, f.received),
            f.waited * 1e3,
            f.frame.skipped,
            or_empty(f.frame.strip_y),
            state as i32,
            f.next_y,
            f.source.map_or("", PoseSource::as_str),
            ids.len(),
            ids.join(" "),
            path.map_or("", Solve::as_str),
            gate.map_or("", GateDecision::as_str),
            ms(f.received, f.detected),
            ms(f.detected, f.solved),
            ms(f.solved, f.decided),
            ms(f.decided, f.moved),
            ms(f.received, f.moved),
            f.capture_us,
            or_empty(f.sent_ms.map(|v| format!("{v:.3}"))),
        );
        for d in tags {
            let corners: Vec<_> = d
                .corners
                .iter()
                .flatten()
                .map(|v| format!("{v:.1}"))
                .collect();
            let result = p.vision.outcomes.iter().find(|o| o.tag_id == d.id);
            let _ = writeln!(
                self.detections,
                "{},{},{:.1},{:.1},{},{},{}",
                f.frame.seq,
                d.id,
                tag_rows(d).side_px,
                d.decision_margin,
                d.hamming,
                corners.join(" "),
                result.map_or(",,,0,,,,".into(), outcome_columns),
            );
        }
    }

    /// Save frames that show what went wrong, and one now and then.
    fn maybe_picture(
        &mut self,
        f: &Frame,
        strip_y: i32,
        tags: &[Detection],
        path: Option<Solve>,
        gate: Option<GateDecision>,
    ) {
        let solved = matches!(path, None | Some(Solve::PerTag | Solve::Multi));
        let (reason, gap) = if !tags.is_empty() && !solved {
            ("no_pose", 10.0)
        } else if gate == Some(GateDecision::RejPending) {
            ("gate_reject", 10.0)
        } else if tags.is_empty() && self.last_frame == Some((strip_y, true)) {
            ("tag_lost", 10.0)
        } else if !tags.is_empty() {
            ("periodic", 30.0)
        } else {
            return;
        };
        let recent = self
            .last_picture
            .get(reason)
            .is_some_and(|t| f.received - t < gap);
        if recent || self.pictures >= self.picture_limit {
            return;
        }
        self.last_picture.insert(reason, f.received);
        self.pictures += 1;
        let tag = |d: &Detection| {
            json!({"id": d.id, "corners": d.corners, "margin": d.decision_margin,
                   "hamming": d.hamming})
        };
        let name = format!("{}_{reason}", f.frame.seq);
        self.send(Item::Picture(Picture {
            name: name.clone(),
            width: SENSOR_W,
            pixels: f.image.to_vec(),
            about: json!({
                "seq": f.frame.seq, "t": f.received, "strip_y": strip_y, "reason": reason,
                "state": f.pipeline.tracker.state().as_str(),
                "path": path.map(Solve::as_str), "gate": gate.map(GateDecision::as_str),
                "dets": tags.iter().map(tag).collect::<Vec<_>>(),
                "pose": f.solution.map(|s| [s.pose.x, s.pose.y, s.pose.theta]),
            }),
        }));
        let about = json!({"file": format!("snapshots/{name}.png"), "reason": reason,
                           "seq": f.frame.seq});
        self.event("snapshot", about);
    }

    /// After every frame, or without one.
    pub fn tick(&mut self, now: f64, p: &Pipeline) {
        if let Some((last, tags)) = &self.last_pose
            && let Some(since) = self.tracking_since
            && now - last > LOST_S
        {
            let about = json!({"had_ms": round((last - since) * 1e3, 0), "tags": tags});
            self.tracking_since = None;
            self.outages += 1;
            self.event("track_lost", about);
        }
        if now >= self.next_hand_over {
            self.next_hand_over = now + HAND_OVER_S;
            self.hand_over();
        }
        if now >= self.next_summary {
            self.next_summary = now + SUMMARY_S;
            let summary = self.summary(now, p);
            self.send(Item::Summary(summary));
        }
    }

    fn send(&self, item: Item) {
        let _ = self.to.send(item); // the writer only goes away if it crashed
    }

    fn hand_over(&mut self) {
        // As big as the last one, so that adding to it doesn't have to move it
        let take = |s: &mut String| {
            let next = String::with_capacity(s.len() + s.len() / 4);
            std::mem::replace(s, next)
        };
        let item = Item::Lines {
            frames: take(&mut self.frames),
            detections: take(&mut self.detections),
            robot: take(&mut self.robot),
            events: std::mem::take(&mut self.events),
        };
        self.send(item);
    }

    pub fn second(&mut self, now: f64, s: &Second) {
        self.changes(now, s);
        let (c, gate) = (&s.pipeline.counts, &s.pipeline.gate);
        self.work.sort_unstable_by(f64::total_cmp);
        self.delivery.sort_unstable_by(f64::total_cmp);
        let ms = |v: Option<f64>| or_empty(v.map(|v| format!("{v:.3}")));
        let columns = [
            format!("{:.1},{:.3}", s.pps, s.fps),
            format!("{},{},{},{}", c.frames, c.skipped, c.ambiguous, c.with_tags),
            format!("{},0,{},{}", c.published, gate.rejected, gate.resets),
            format!(
                "{},{},{},{}",
                c.no_tag_pose, c.far_multi, c.uncertain, c.multi_used
            ),
            ms(at(&self.work, 0.5)),
            ms(at(&self.work, 0.99)),
            ms(self.work.last().copied()),
            ms(at(&self.delivery, 0.5)),
            ms(at(&self.delivery, 0.99)),
            ms(s.latency_p50_p99.map(|l| l.0)),
            ms(s.latency_p50_p99.map(|l| l.1)),
            format!(
                "{},{}",
                s.pipeline.tracker.state() as i32,
                s.pipeline.tracker.y
            ),
            format!("{},{}", u8::from(s.connected), u8::from(s.synced)),
            format!("{},{}", self.robot_poses, ms(s.robot_age_ms)),
            format!(
                "{},{}",
                s.fms.mode.as_str(),
                s.fms.match_label.replace(',', " ")
            ),
            format!("{},{}", s.live.exposure_lines, s.live.analog_gain),
        ];
        self.send(Item::System(now, columns.join(",")));
        self.work.clear();
        self.delivery.clear();
        self.robot_poses = 0;
    }

    /// Events for what changed since the last second.
    fn changes(&mut self, now: f64, s: &Second) {
        let (connected, synced) = (s.connected, s.synced);
        if self.nt.map(|n| n.0) != Some(connected) {
            self.event("nt", json!({"connected": connected, "server": s.live.team}));
        }
        if self.nt.map(|n| n.1) != Some(synced) {
            self.event("nt", json!({"time_synced": synced}));
        }
        self.nt = Some((connected, synced));
        let active = self.last_robot_pose.is_some_and(|t| now - t < 0.5);
        if active != self.robot_active {
            self.robot_active = active;
            self.event("robot_stream", json!({"active": active}));
        }
        if self.fms.as_ref() != Some(&s.fms) {
            let of = |f: &Fms| {
                json!({"mode": f.mode.as_str(), "match": f.match_label, "event": f.event,
                       "red": f.red, "station": f.station, "fms": f.fms, "ds": f.ds})
            };
            let old = self.fms.as_ref().map_or(Value::Null, of);
            let mut new = of(&s.fms);
            if let Some(new) = new.as_object_mut() {
                new.retain(|k, v| old[k.as_str()] != *v);
            }
            self.event("fms", new);
            self.fms = Some(s.fms.clone());
        }
        if !s.fms.match_label.is_empty() {
            self.matches.insert(s.fms.match_label.clone());
        }
    }

    fn summary(&self, now: f64, p: &Pipeline) -> Value {
        let c: &Counts = &p.counts;
        let took = (now - self.start).max(1e-9);
        let frames = self.states.iter().sum::<u64>().max(1) as f64;
        let states = [
            TrackerState::Idle,
            TrackerState::Tracking,
            TrackerState::Coasting,
            TrackerState::Reacquire,
            TrackerState::Sweep,
        ];
        let states: Map<_, _> = states
            .iter()
            .map(|s| {
                (
                    s.as_str().into(),
                    100.0 * self.states[*s as usize] as f64 / frames,
                )
            })
            .map(|(k, v)| (k, round(v, 1)))
            .collect();
        json!({
            "id": self.id, "code_hash": self.code, "duration_s": round(took, 1),
            "frames": c.frames, "skipped": c.skipped, "ambiguous": c.ambiguous,
            "with_tags": c.with_tags, "published": c.published, "sent": c.sent,
            "fps_avg": round(c.frames as f64 / took, 1),
            "pub_rate": round(c.published as f64 / took, 1),
            "pub_of_tag_frames": round(c.published as f64 / c.with_tags.max(1) as f64, 3),
            "rejects": {"no_tag_pose": c.no_tag_pose, "far_multi": c.far_multi,
                        "uncertain": c.uncertain, "multi_fallback_used": c.multi_used},
            "gate_rejected": p.gate.rejected, "gate_resets": p.gate.resets,
            "state_pct": states, "outages": self.outages, "matches": self.matches,
            "events": self.event_counts, "snapshots": self.pictures,
        })
    }

    /// Finish the files.
    pub fn end(mut self, reason: &str, p: &Pipeline) {
        self.event("session_end", json!({"reason": reason}));
        self.hand_over();
        let mut summary = self.summary(mono(), p);
        summary["end_reason"] = reason.into();
        self.send(Item::End(summary));
        if self.writer.take().is_some_and(|w| w.join().is_err()) {
            eprintln!("lodestone: the recorder crashed, so the recording is incomplete");
        }
    }
}

fn outcome_columns(o: &TagOutcome) -> String {
    let pose = o.pose.map_or(",,".into(), |p| {
        format!("{:.4},{:.4},{:.5}", p.x, p.y, p.theta)
    });
    let number = |v: Option<f64>, digits| or_empty(v.map(|v| format!("{v:.digits$}")));
    format!(
        "{},{},{},{},{},{pose}",
        number(o.distance, 3),
        number(o.error, 4),
        number(o.other_error, 4),
        o.candidates,
        o.outcome
    )
}

fn trimmed(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().into()
}

/// Named after the time, like "20261224-180359".
fn new_folder(root: &Path, tag: &str) -> io::Result<(String, PathBuf)> {
    let all = root.join("sessions");
    fs::create_dir_all(&all)?;
    let mut time = crate::serve::local_time().replace(' ', "-");
    time.retain(|c| c.is_ascii_digit() || c == '-');
    let (date, clock) = time.rsplit_once('-').unwrap_or((&time, ""));
    let base = format!("{}-{clock}{tag}", date.replace('-', ""));
    for n in 1.. {
        let id = if n == 1 {
            base.clone()
        } else {
            format!("{base}.{n}")
        };
        match fs::create_dir(all.join(&id)) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
            Ok(()) => return Ok((id.clone(), all.join(id))),
        }
    }
    unreachable!("a free name comes up")
}
