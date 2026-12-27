//! `lodestone run`: the camera's main loop.
//!
//! For each frame: work out which strip it shows, find tags, solve, publish at once, then
//! choose the next strip and move there if needed.
use crate::camera::{SENSOR_W, STRIP_Y_MAX};
use crate::pipeline::{Counts, FrameTimes, Pipeline};
use crate::record::{self, Recorder};
use crate::serve::History;
use crate::strip_camera::{StripCamera, StripFrame};
use crate::system::{self, mono};
use crate::vision::Solution;
use crate::web_link::{PreviewWriter, StatusSender};
use lodestone_common::Pose2d;
use lodestone_common::config::Config;
use lodestone_common::field::{Layout, load_layout, resolve_layout};
use lodestone_common::settings::{Settings, SettingsStore};
use lodestone_common::tracker::TrackerState;
use lodestone_nt::{Link, Measurement, RobotMode};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

const STATUS_PERIOD_S: f64 = 0.1;
const PREVIEW_PERIOD_S: f64 = 1.0 / 15.0;
const SETTINGS_POLL_S: f64 = 0.5;
/// How long bench mode lasts after Lodestar was last heard from.
const LEASE: Duration = Duration::from_secs(20);
const REAL_TIME_PRIORITY: i32 = 50;

pub const HELP: &str = "\
lodestone run: find tags and send poses until stopped

Uses the saved settings. For one run only:
  --server HOST|TEAM   NetworkTables server (the robot), or team number
  --name NAME          camera name in NetworkTables
  --udp-port PORT      also send poses over UDP (0 = off)
  --layout FILE        field layout
  --min-tag-px N       smallest tag to look for
  --cpu N              CPU core to run on
  --seconds N          stop after this long
  --bench              for a loose tag, not a robot: follow any tag, measure from one tag
                       at a time, and skip the field, floor and outlier checks. Ends as
                       soon as the robot is connected to a match system (FMS)
  --bench-lease FILE   also end bench mode when nothing has touched FILE for 20 s
  --no-record          don't save a recording of this run
  --no-web             don't send status and pictures to the camera's web page
  --replay FILE        play back recorded strips instead of using the camera
";

pub struct Options {
    pub(crate) settings: Settings,
    store: SettingsStore,
    layout: Option<PathBuf>,
    pub(crate) replay: Option<PathBuf>,
    seconds: Option<f64>,
    bench: bool,
    lease: Option<PathBuf>,
    record: bool,
    web: bool,
}

impl Options {
    /// The saved settings, with this run's options on top.
    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let store = SettingsStore::from_env();
        let mut o = Self {
            settings: store.load(),
            store,
            layout: None,
            replay: None,
            seconds: None,
            bench: false,
            lease: None,
            record: true,
            web: true,
        };
        while let Some(option) = args.next() {
            let mut value = || args.next().ok_or(format!("{option} needs a value"));
            let setting = match option.as_str() {
                "--bench" => {
                    o.bench = true;
                    continue;
                }
                "--no-record" => {
                    o.record = false;
                    continue;
                }
                "--no-web" => {
                    o.web = false;
                    continue;
                }
                "--bench-lease" => {
                    o.lease = Some(value()?.into());
                    continue;
                }
                "--layout" => {
                    o.layout = Some(value()?.into());
                    continue;
                }
                "--replay" => {
                    o.replay = Some(value()?.into());
                    continue;
                }
                "--seconds" => {
                    let v = value()?;
                    let seconds = v
                        .parse()
                        .map_err(|_| format!("--seconds: '{v}' is not a number"));
                    o.seconds = Some(seconds?);
                    continue;
                }
                "--server" => "team",
                "--name" => "device_name",
                "--udp-port" => "udp_port",
                "--min-tag-px" => "min_tag_px",
                "--cpu" => "cpu_core",
                _ => return Err(format!("unknown option '{option}'")),
            };
            o.store
                .set(&mut o.settings, setting, &value()?.into())
                .map_err(|e| format!("{option}: {e}"))?;
        }
        if o.bench && o.layout.is_some() {
            return Err("--bench doesn't use a field layout".into());
        }
        Ok(o)
    }
}

/// Someone at the bench, shown by a file that they keep touching. The Pi has no clock of its
/// own when it boots, so once running this only watches for the file's time to change.
struct Lease {
    path: PathBuf,
    touched: Option<SystemTime>,
    seen: Option<Instant>,
}

impl Lease {
    fn new(path: PathBuf) -> Self {
        let touched = path.metadata().and_then(|m| m.modified()).ok();
        let fresh = |t: SystemTime| t.elapsed().is_ok_and(|age| age < LEASE);
        let seen = touched.filter(|&t| fresh(t)).map(|_| Instant::now());
        Self {
            path,
            touched,
            seen,
        }
    }

    fn holds(&mut self) -> bool {
        let touched = self.path.metadata().and_then(|m| m.modified()).ok();
        if touched.is_some() && touched != self.touched {
            (self.touched, self.seen) = (touched, Some(Instant::now()));
        }
        self.seen.is_some_and(|s| s.elapsed() < LEASE)
    }
}

/// Bench mode, and what's needed to leave it.
struct Bench {
    lease: Option<Lease>,
    /// For the pipeline to run after it.
    layout: Layout,
}

/// Totals once a second, for rates over the last minute.
struct Second {
    at: f64,
    counts: Counts,
    held: u64,
}

/// Rates and timings for the status.
struct Stats {
    start: f64,
    mark: f64,
    mark_counts: Counts,
    fps: f64,
    pps: f64,
    /// Processing time of recent frames, in ms.
    work: VecDeque<f64>,
    /// Exposure to sent, in ms, this second.
    latency: Vec<f64>,
    latency_p50_p99: Option<(f64, f64)>,
    history: VecDeque<Second>,
    last_pose: Option<(f64, Solution)>,
}

impl Stats {
    fn new(now: f64) -> Self {
        Self {
            start: now,
            mark: now,
            mark_counts: Counts::default(),
            fps: 0.0,
            pps: 0.0,
            work: VecDeque::with_capacity(400),
            latency: Vec::with_capacity(512),
            latency_p50_p99: None,
            history: VecDeque::with_capacity(70),
            last_pose: None,
        }
    }

    fn add_work(&mut self, ms: f64) {
        if self.work.len() == 400 {
            self.work.pop_front();
        }
        self.work.push_back(ms);
    }

    fn end_second(&mut self, now: f64, counts: Counts, held: u64) {
        let dt = now - self.mark;
        self.fps = (counts.frames - self.mark_counts.frames) as f64 / dt;
        self.pps = (counts.published - self.mark_counts.published) as f64 / dt;
        self.latency_p50_p99 = (!self.latency.is_empty()).then(|| p50_p99(&mut self.latency));
        self.latency.clear();
        (self.mark, self.mark_counts) = (now, counts);
        if self.history.len() == 70 {
            self.history.pop_front();
        }
        self.history.push_back(Second {
            at: now,
            counts,
            held,
        });
    }

    fn work_p50_p99(&self) -> (f64, f64) {
        p50_p99(&mut self.work.iter().copied().collect::<Vec<_>>())
    }
}

fn p50_p99(v: &mut [f64]) -> (f64, f64) {
    if v.is_empty() {
        return (0.0, 0.0);
    }
    v.sort_unstable_by(f64::total_cmp);
    let at = |q: f64| v[((q * v.len() as f64) as usize).min(v.len() - 1)];
    (at(0.5), at(0.99))
}

struct Runner {
    pipeline: Pipeline,
    camera: StripCamera,
    link: Link,
    /// Live settings in use now.
    live: Settings,
    restart_hash: String,
    bench: Option<Bench>,
    /// Why bench mode ended, if it did: "match" or "alone".
    bench_ended: Option<&'static str>,
    /// Added to the camera's timestamp to get the start of readout.
    ts_offset_s: f64,
    stats: Stats,
    status: Option<StatusSender>,
    preview: Option<PreviewWriter>,
    next_preview: f64,
    recorder: Option<Recorder>,
}

pub fn run(o: Options) -> Result<(), Box<dyn std::error::Error>> {
    let s = o.settings;
    let cfg = Config::from_settings(&s);
    let (layout, _) = match &o.layout {
        Some(path) => load_layout(path)?,
        None => resolve_layout(&s.field_layout, o.store.layout_dirs())
            .ok_or_else(|| format!("field layout '{}' not found", s.field_layout))?
            .load()?,
    };
    let mut lease = o.lease.map(Lease::new);
    let alone = o.bench && lease.as_mut().is_some_and(|l| !l.holds());
    let bench = o.bench && !alone;
    if alone {
        eprintln!("lodestone: nobody is at the bench, so not starting in bench mode");
    }
    if bench {
        eprintln!("lodestone: bench mode: poses are measured from one tag, not the field");
    }
    if s.team.is_empty() {
        eprintln!("lodestone: no team number set, so poses go nowhere");
    }
    let pipeline = Pipeline::new(cfg, &layout, s.min_tag_px, bench)?;
    // Before pinning: its threads would inherit the pipeline's core
    let link = Link::new(&lodestone_nt::Options {
        server: s.team.clone(),
        name: s.device_name.clone(),
        udp_port: u16::try_from(s.udp_port)?,
    })?;
    let core = usize::try_from(s.cpu_core).ok();
    // Also before pinning
    let recorder = if o.record && s.telemetry {
        let about = about_run(&s, &pipeline.cfg, &o.store, bench, o.replay.is_some());
        let tag = if o.replay.is_some() { "-replay" } else { "" };
        Recorder::new(&s, core, tag, about)
            .inspect(|r| println!("lodestone: recording to {}", r.folder.display()))
            .inspect_err(|e| eprintln!("lodestone: not recording: {e}"))
            .ok()
    } else {
        None
    };
    if let Some(core) = core {
        match system::pin_to(core) {
            Ok(()) => system::move_others_off(core),
            Err(e) => eprintln!("lodestone: can't run on CPU core {core} only: {e}"),
        }
    }
    if system::go_real_time(REAL_TIME_PRIORITY).is_err() {
        eprintln!("lodestone: running without real-time priority (not permitted)");
    }
    let y = pipeline.tracker.y;
    let camera = match &o.replay {
        Some(path) => StripCamera::replay(&pipeline.cfg, path, s.hold_mode, y)?,
        None => {
            let offset = Some(s.latch_offset_us * 1e-6).filter(|&o| o != 0.0);
            let (exposure, gain) = (s.exposure_lines, s.analog_gain);
            StripCamera::live(&pipeline.cfg, exposure, gain, s.hold_mode, offset, y)?
        }
    };
    let preview = o.web.then(PreviewWriter::new).transpose();
    let preview = preview.unwrap_or_else(|e| {
        eprintln!("lodestone: no preview for the web page: {e}");
        None
    });
    let status = if o.web {
        Some(StatusSender::new()?)
    } else {
        None
    };
    system::catch_stop_signals();
    let mut runner = Runner {
        pipeline,
        camera,
        link,
        restart_hash: s.restart_hash(),
        bench: bench.then_some(Bench { lease, layout }),
        bench_ended: alone.then_some("alone"),
        ts_offset_s: s.ts_offset_us * 1e-6,
        live: s,
        stats: Stats::new(mono()),
        status,
        preview,
        next_preview: 0.0,
        recorder,
    };
    let ended = runner.main_loop(&o.store, o.seconds, core);
    if let Some(web) = &runner.status {
        web.send(&json!({"type": "stopped"}));
    }
    runner.print_summary();
    if let Some(mut r) = runner.recorder.take() {
        let why = match &ended {
            Ok(()) => system::stop_signal().unwrap_or("seconds"),
            Err(e) => {
                r.event("error", json!({"error": e.to_string()}));
                "crash"
            }
        };
        r.end(why, &runner.pipeline);
    }
    Ok(ended?)
}

/// What a recording should say about how it was made.
fn about_run(
    s: &Settings,
    cfg: &Config,
    store: &SettingsStore,
    bench: bool,
    replay: bool,
) -> Value {
    let version = History::new(store.clone()).head();
    let changed = s.changed_keys(&Settings::default()).into_iter();
    let changed: Map<_, _> = changed
        .filter_map(|k| Some((k.into(), s.get(k)?)))
        .collect();
    let row = |m: &[f64]| m.to_vec();
    let k: Vec<_> = (0..3)
        .map(|i| row(&[0, 1, 2].map(|j| cfg.camera_matrix[(i, j)])))
        .collect();
    let mount = |i| row(&[0, 1, 2, 3].map(|j| cfg.robot_to_camera[(i, j)]));
    json!({
        "args": {"camera": if replay { "replay" } else { "v4l2" }}, "bench": bench, "settings": s,
        "settings_changed": changed, "settings_commit": version.as_ref().map(|v| &v.0),
        "settings_uncommitted": version.as_ref().map(|v| v.1), "layout": s.field_layout, "field_origin": "center",
        "camera_matrix": k, "distortion": cfg.distortion,
        "robot_to_camera": (0..4).map(mount).collect::<Vec<_>>(), "tag_size_m": cfg.tag_size_m,
        "exposure_s": cfg.exposure_s, "frame_period_s": cfg.frame_period_s,
    })
}

impl Runner {
    fn main_loop(
        &mut self,
        store: &SettingsStore,
        seconds: Option<f64>,
        core: Option<usize>,
    ) -> std::io::Result<()> {
        let modified = || -> Option<SystemTime> { store.path().metadata().ok()?.modified().ok() };
        let mut settings_modified = modified();
        let start = self.stats.start;
        let (mut next_status, mut next_settings) = (start, start + SETTINGS_POLL_S);
        let mut robot_poses = Vec::new();
        while system::stop_signal().is_none() && seconds.is_none_or(|s| mono() - start <= s) {
            robot_poses.clear();
            self.link.robot_poses(&mut robot_poses);
            for &(t, x, y, theta) in &robot_poses {
                self.pipeline
                    .predictor
                    .add_robot_pose(t, Pose2d::new(x, y, theta));
                if let Some(r) = &mut self.recorder {
                    r.robot_pose(mono(), (t, x, y, theta));
                }
            }
            let waiting = mono();
            let frame = self.camera.next(Duration::from_millis(50))?;
            let now = mono();
            if let Some(frame) = frame {
                self.on_frame(frame, now, now - waiting)?;
            }
            if let Some(r) = &mut self.recorder {
                r.tick(now, &self.pipeline);
            }
            if now - self.stats.mark >= 1.0 {
                let held = self.pipeline.gate.rejected;
                self.stats.end_second(now, self.pipeline.counts, held);
                if let Some(core) = core {
                    system::move_others_off(core); // threads started since
                }
                self.check_bench()?;
                self.record_second(now);
            }
            if now >= next_settings {
                next_settings = now + SETTINGS_POLL_S;
                let m = modified();
                if m != settings_modified {
                    settings_modified = m;
                    self.apply_settings(store.load())?;
                }
            }
            if now >= next_status {
                next_status = now + STATUS_PERIOD_S;
                self.send_status(now, frame.is_some());
            }
        }
        Ok(())
    }

    /// Bench mode is unsafe on a robot, so it ends by itself in a match, or when whoever turned
    /// it on has gone.
    fn check_bench(&mut self) -> std::io::Result<()> {
        let Some(bench) = &mut self.bench else {
            return Ok(());
        };
        let fms = self.link.fms();
        let why = if fms.fms || !fms.match_label.is_empty() {
            "match"
        } else if bench.lease.as_mut().is_some_and(|l| !l.holds()) {
            "alone"
        } else {
            return Ok(());
        };
        eprintln!("lodestone: leaving bench mode ({why})");
        if let Some(r) = &mut self.recorder {
            r.event("bench", json!({"why": why}));
        }
        let old = &self.pipeline;
        let cfg = old.cfg.clone();
        let (counts, y) = (old.counts, old.tracker.y);
        let mut normal = Pipeline::new(cfg, &bench.layout, self.live.min_tag_px, false)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        (normal.counts, normal.tracker.y) = (counts, y);
        self.pipeline = normal;
        (self.bench, self.bench_ended) = (None, Some(why));
        Ok(())
    }

    /// Middle of the exposure of a frame with camera timestamp `ts`.
    fn capture_time(&self, ts: f64) -> f64 {
        ts + self.ts_offset_s - self.pipeline.cfg.exposure_s / 2.0
    }

    fn server_s(&mut self, t: f64) -> f64 {
        self.link.mono_to_server_us(t) * 1e-6
    }

    fn record_second(&mut self, now: f64) {
        if self.recorder.is_none() {
            return;
        }
        let synced = self.link.server_offset_us().is_some();
        let robot = self.pipeline.predictor.last_robot_pose().filter(|_| synced);
        let robot_age_ms = robot.map(|(t, _)| (self.server_s(now) - t) * 1e3);
        let second = record::Second {
            pipeline: &self.pipeline,
            live: &self.live,
            fps: self.stats.fps,
            pps: self.stats.pps,
            latency_p50_p99: self.stats.latency_p50_p99,
            connected: self.link.connected(),
            synced,
            robot_age_ms,
            fms: self.link.fms(),
        };
        if let Some(r) = &mut self.recorder {
            r.second(now, &second);
        }
    }

    /// `waited` is how long the pipeline had nothing to do before it.
    fn on_frame(&mut self, frame: StripFrame, now: f64, waited: f64) -> std::io::Result<()> {
        let capture = self.capture_time(frame.ts);
        let times = FrameTimes {
            ts: frame.ts,
            capture,
            capture_server: self.server_s(capture),
        };
        self.pipeline.counts.frames += 1;
        self.pipeline.counts.skipped += u64::from(frame.skipped);
        let track = self.pipeline.gate.last_accepted().map(|(_, pose)| pose);
        let (mut detected, mut solved) = (now, now);
        let (mut found, mut sent_ms) = (None, None);
        if let Some(strip_y) = frame.strip_y {
            self.pipeline
                .detect(self.camera.image(), SENSOR_W as usize, strip_y)
                .map_err(std::io::Error::other)?;
            detected = mono();
            found = self.pipeline.solve_detections(times);
            solved = mono();
            if let Some(s) = &found {
                let sent = self.link.publish_measurement(
                    capture,
                    &Measurement {
                        x: s.pose.x,
                        y: s.pose.y,
                        theta: s.pose.theta,
                        std_devs: s.std_devs,
                        tag_count: s.tag_ids.len() as u32,
                        frames: 1,
                    },
                );
                self.pipeline.counts.published += 1;
                self.pipeline.counts.sent += u64::from(sent);
                let ms = (mono() - capture) * 1e3;
                self.stats.latency.push(ms);
                sent_ms = Some(ms);
            }
            self.pipeline.finish(strip_y, times, found.as_ref());
        } else {
            self.pipeline.counts.ambiguous += 1;
        }

        // By now the next frame is waiting
        let age = now - frame.ts - self.ts_offset_s;
        self.pipeline.tracker.behind = age > 1.5 * self.camera.period();
        let t = self.camera.next_applicable_ts();
        let t_server = self.server_s(self.capture_time(t));
        let (mut y, source) = self.pipeline.next_strip(t, t_server);
        if self.live.strip_pin {
            y = (self.live.strip_pin_y as i32).clamp(0, STRIP_Y_MAX);
            self.pipeline.tracker.y = y;
        }
        let decided = mono();
        if y != self.camera.requested_y() {
            self.camera.set_strip(y)?;
        }
        let moved = mono();
        self.stats.add_work((moved - now) * 1e3);
        if let Some(r) = &mut self.recorder {
            r.frame(&record::Frame {
                frame,
                image: self.camera.image(),
                pipeline: &self.pipeline,
                solution: found.as_ref(),
                track,
                capture_us: times.capture_server * 1e6,
                sent_ms,
                next_y: y,
                source,
                waited,
                received: now,
                detected,
                solved,
                decided,
                moved,
            });
        }
        if let Some(s) = found {
            self.stats.last_pose = Some((now, s));
        }
        if let Some(strip_y) = frame.strip_y
            && now >= self.next_preview
        {
            self.next_preview = now + PREVIEW_PERIOD_S;
            self.send_preview(strip_y, frame.seq);
        }
        Ok(())
    }

    fn send_preview(&mut self, strip_y: i32, seq: u64) {
        let (Some(preview), Some(web)) = (&mut self.preview, &self.status) else {
            return;
        };
        if preview
            .write(self.camera.image(), SENSOR_W, strip_y, seq)
            .is_err()
        {
            return;
        }
        let round = |v: f64| (v * 10.0).round() / 10.0;
        let tags: Vec<_> = self
            .pipeline
            .detections
            .iter()
            .map(|d| json!({"id": d.id, "c": d.corners.map(|c| c.map(round))}))
            .collect();
        web.send(&json!({"type": "frame", "seq": seq, "strip_y": strip_y, "dets": tags}));
    }

    /// Take over the settings that may change while running.
    fn apply_settings(&mut self, new: Settings) -> std::io::Result<()> {
        self.pipeline.cfg.apply_live(&new);
        if new.exposure_lines != self.live.exposure_lines {
            self.camera.set_exposure(new.exposure_lines)?;
            self.pipeline.cfg.set_exposure_lines(new.exposure_lines);
        }
        if new.analog_gain != self.live.analog_gain {
            self.camera.set_gain(new.analog_gain)?;
        }
        if let Some(r) = &mut self.recorder {
            let keys = new.changed_keys(&self.live);
            let change = |k: &&str| ((*k).into(), json!([self.live.get(k), new.get(k)]));
            let changed: Map<_, _> = keys.iter().map(change).collect();
            if !changed.is_empty() {
                r.event("settings", json!({"changed": changed}));
            }
        }
        // The others stay as they are in the web page until a restart, by restart_hash
        self.live = new;
        Ok(())
    }

    fn send_status(&mut self, now: f64, got_frame: bool) {
        let now_server = self.server_s(now);
        let p = &self.pipeline;
        let stats = &self.stats;
        let state = if got_frame || stats.fps > 0.0 {
            p.tracker.state()
        } else {
            TrackerState::Idle
        };
        let temperature = system::cpu_temp();
        self.link
            .publish_status(state as i32, stats.fps, p.tracker.y, temperature);
        let Some(web) = &self.status else { return };

        let (work_p50, work_p99) = stats.work_p50_p99();
        // Rates over about the last minute
        let window = stats.history.front().zip(stats.history.back());
        let per_frame = |f: fn(&Counts) -> u64| {
            window.map_or(0.0, |(a, b)| {
                let frames = b.counts.frames - a.counts.frames;
                100.0 * (f(&b.counts) - f(&a.counts)) as f64 / frames.max(1) as f64
            })
        };
        let mut rejects = serde_json::Map::new();
        let mut published_rate = 0.0;
        if let Some((a, b)) = window.filter(|(a, b)| b.at > a.at) {
            let (from, to) = (&a.counts, &b.counts);
            for (name, n) in [
                ("no_tag_pose", to.no_tag_pose - from.no_tag_pose),
                ("far_multi", to.far_multi - from.far_multi),
                ("uncertain", to.uncertain - from.uncertain),
                ("multi_fallback_used", to.multi_used - from.multi_used),
            ] {
                if n > 0 {
                    rejects.insert(name.into(), n.into());
                }
            }
            rejects.insert("gate".into(), (b.held - a.held).into());
            rejects.insert("_window_s".into(), ((b.at - a.at).round() as i64).into());
            published_rate = (to.published - from.published) as f64 / (b.at - a.at);
        }
        let pose = stats.last_pose.as_ref().map(|(t, s)| {
            json!({"x": s.pose.x, "y": s.pose.y, "theta": s.pose.theta,
                   "sx": s.std_devs[0], "sy": s.std_devs[1], "st": s.std_devs[2],
                   "tags": s.tag_ids, "dist": s.distance, "age_ms": (now - t) * 1e3})
        });
        let robot = p.predictor.last_robot_pose().map(|(t, r)| {
            json!({"x": r.x, "y": r.y, "theta": r.theta,
                   "age_ms": (now_server - t) * 1e3})
        });
        let (udp_sent, udp_errors, udp_to) = self.link.udp_stats();
        let udp = (self.live.udp_port > 0).then(|| {
            json!({"port": self.live.udp_port, "to": udp_to.map(|a| a.to_string()),
                   "sent": udp_sent, "errors": udp_errors})
        });
        let unix_time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        web.send(&json!({
            "type": "status",
            "t": unix_time.map_or(0.0, |d| d.as_secs_f64()),
            "uptime": now - stats.start,
            "pid": std::process::id(),
            "state": state as i32,
            "state_name": state.as_str(),
            "pps": stats.pps,
            "fps": stats.fps,
            "pose_lat_p50": stats.latency_p50_p99.map(|l| l.0),
            "pose_lat_p99": stats.latency_p50_p99.map(|l| l.1),
            "strip_y": p.tracker.y,
            "temp_c": temperature,
            "proc_p50": work_p50,
            "proc_p99": work_p99,
            "published_rate": published_rate,
            "skipped_pct": per_frame(|c| c.skipped),
            "ambiguous_pct": per_frame(|c| c.ambiguous),
            "mismatch": 0,
            "rejects": rejects,
            "gate_resets": p.gate.resets,
            "pose": pose,
            "robot": robot,
            "nt": {
                "connected": self.link.connected(),
                "server": self.live.team,
                "udp": udp,
                "offset_ms": self.link.server_offset_us().map(|o| o as f64 * 1e-3),
            },
            "camera": {"backend": "v4l2", "device": self.live.video_device,
                       "skipped": p.counts.skipped, "frames": p.counts.frames},
            "exposure_lines": self.live.exposure_lines,
            "analog_gain": self.live.analog_gain,
            "strip_pinned": self.live.strip_pin,
            "exposure_us": p.cfg.exposure_s * 1e6,
            "latch_offset_us": self.camera.latch_offset() * 1e6,
            "auto_latch": self.live.latch_offset_us == 0.0,
            "restart_hash": self.restart_hash,
            "bench": self.bench.is_some(),
            "bench_ended": self.bench_ended,
            "in_match": self.link.connected().then(|| {
                let fms = self.link.fms();
                let on = !matches!(fms.mode, RobotMode::Disabled | RobotMode::Estop);
                on || fms.fms || !fms.match_label.is_empty()
            }),
        }));
    }

    fn print_summary(&self) {
        let c = &self.pipeline.counts;
        let gate = &self.pipeline.gate;
        let seconds = mono() - self.stats.start;
        let (p50, p99) = self.stats.work_p50_p99();
        let (sent, errors, to) = self.link.udp_stats();
        println!(
            "lodestone: {} frames in {seconds:.1} s ({:.1} fps), {} skipped, {} ambiguous, \
             {} with tags, {} poses, {} sent to a robot",
            c.frames,
            c.frames as f64 / seconds.max(1e-9),
            c.skipped,
            c.ambiguous,
            c.with_tags,
            c.published,
            c.sent
        );
        println!(
            "  not used: {} no clear pose, {} too far, {} too uncertain, {} held by the outlier \
             gate ({} track resets)",
            c.no_tag_pose, c.far_multi, c.uncertain, gate.rejected, gate.resets
        );
        println!("  work per frame, last 400: p50 {p50:.2} ms, p99 {p99:.2} ms");
        if let Some(to) = to {
            println!("  UDP to {to}: {sent} sent, {errors} errors");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_needs_a_recent_touch() {
        let path = std::env::temp_dir().join(format!("lodestone-lease-{}", std::process::id()));
        assert!(!Lease::new(path.clone()).holds());
        let file = std::fs::File::create(&path).unwrap();
        assert!(Lease::new(path.clone()).holds());
        let now = SystemTime::now();
        // Old, or from a clock that was ahead: nobody is known to be there until it changes.
        for t in [now - 2 * LEASE, now + 100 * LEASE] {
            file.set_modified(t).unwrap();
            let mut lease = Lease::new(path.clone());
            assert!(!lease.holds());
            file.set_modified(now).unwrap();
            assert!(lease.holds());
        }
        let mut lease = Lease::new(path.clone());
        lease.seen = Instant::now().checked_sub(LEASE);
        assert!(!lease.holds());
        std::fs::remove_file(path).unwrap();
    }
}
