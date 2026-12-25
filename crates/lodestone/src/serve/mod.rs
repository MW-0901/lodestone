//! `lodestone serve`: the camera's web page, and the pipeline behind it.
//!
//! | Request | |
//! |---|---|
//! | `GET /api/events` | server-sent events, 10 a second: status, tags, pipeline state |
//! | `GET /api/preview.mjpg` | the current strip with tags outlined, 15 pictures a second |
//! | `GET /api/settings`, `POST` | schema and values; change with `{"changes", "message"?}` |
//! | `GET /api/settings/export`, `POST .../import` | all settings as a file |
//! | `GET /api/config`, `/api/config/diff?sha=` | saved versions, and what one changed |
//! | `POST /api/config/commit`, `restore`, `branch`, `discard` | see [`history`] |
//! | `GET /api/sync`, `/api/sync/layout`, `POST /api/sync`, `/api/sync/saved` | see [`sync`] |
//! | `POST /api/layouts` | import a field layout: `{"name", "content"}` |
//! | `GET /api/field` | tags, camera mount and robot size, for the field views |
//! | `GET /api/pipeline`, `POST` | its state and log; `{"action": "start", "bench"?}`, `stop`, `restart` |
//! | `GET /api/jobs`, `POST /api/jobs/latch`, `lens`, `mount`, `finish`, `cancel` | tools, see [`jobs`] |
//! | `GET /api/charuco.png` | the board for the lens calibration, to print |
//! | `GET /api/lens/frame.jpg` | what the lens calibration sees |
//! | `GET /api/rig` | the tags of the last mount calibration, or an example |
//! | `GET /api/telemetry`, `/api/telemetry/<id>.tar`, `<id>/report`, `DELETE` | recorded runs |
//! | `GET /api/system` | version, processor, memory, disk |

mod history;
mod http;
mod jobs;
mod live;
mod logs;
mod page;
pub(crate) mod recordings;
mod supervisor;
mod sync;

use crate::charuco::Board;
use crate::lens_calibration;
use crate::mount_calibration::{EXAMPLE_RIG, Rig};
use crate::system::{self, write_whole};
pub(crate) use history::History;
use http::{Reply, Request};
use jobs::Jobs;
use live::{Cpu, Live};
use lodestone_common::config::{
    Config, FIELD_LENGTH_M, FIELD_WIDTH_M, SENSOR_H, SENSOR_W, STRIP_H,
};
use lodestone_common::field::{layout_info, resolve_layout};
use lodestone_common::settings::{Apply, Scope, Settings, SettingsStore, setting, upgrade};
use logs::Logs;
pub(crate) use logs::local_time;
use nalgebra::Matrix4;
use serde_json::{Map, Value, json};
use std::error::Error;
use std::ffi::OsString;
use std::io::Write;
use std::net::{IpAddr, TcpListener};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use supervisor::Supervisor;

const PORT: u16 = 5800;

pub const HELP: &str = "\
lodestone serve: the camera's web page, which also runs the pipeline

  --port PORT          port of the page (5800)
  --host ADDRESS       address to listen on (0.0.0.0, which is every network)
  --attach             only show a pipeline that was started elsewhere
  --bench              start the pipeline in bench mode; see lodestone run --help
  --bench-lease FILE   end bench mode when nothing has touched FILE for 20 s
  -- OPTIONS           options for lodestone run
";

struct Options {
    port: u16,
    host: String,
    attach: bool,
    bench: bool,
    lease: Option<OsString>,
    pipeline: Vec<OsString>,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut o = Self {
            port: PORT,
            host: "0.0.0.0".into(),
            attach: false,
            bench: false,
            lease: None,
            pipeline: Vec::new(),
        };
        while let Some(option) = args.next() {
            let mut value = || args.next().ok_or(format!("{option} needs a value"));
            match option.as_str() {
                "--port" => {
                    let v = value()?;
                    o.port = v
                        .parse()
                        .map_err(|_| format!("--port: '{v}' is not a port"))?;
                }
                "--host" => o.host = value()?,
                "--attach" => o.attach = true,
                "--bench" => o.bench = true,
                "--bench-lease" => o.lease = Some(value()?.into()),
                "--" => o.pipeline = args.by_ref().map(Into::into).collect(),
                _ => return Err(format!("unknown option '{option}'")),
            }
        }
        Ok(o)
    }
}

/// Runs until it's told to stop; the pipeline stops with it.
pub fn run(args: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let o = Options::parse(args)?;
    // Before anything else, so that a second page can't disturb the first
    let listener = TcpListener::bind((o.host.as_str(), o.port))
        .map_err(|e| format!("can't use port {}: {e}", o.port))?;
    let port = listener.local_addr()?.port(); // --port 0 picks a free one
    let store = SettingsStore::from_env();
    if let Ok(core) = usize::try_from(store.load().cpu_core) {
        system::stay_off(core);
    }
    system::catch_stop_signals();
    // Taken now, because an update can replace the file later
    let program = std::env::current_exe()?.into_os_string();
    let app = Arc::new(App::new(store, program, &o)?);
    let what = if o.attach { "showing" } else { "running" };
    app.logs.note(&format!(
        "page started (v{}, {what} the pipeline)",
        env!("CARGO_PKG_VERSION")
    ));
    let answering = app.clone();
    http::serve(listener, move |request, from| {
        answering.answer(&request, from)
    });
    println!("lodestone: the page is on port {port}, {what} the pipeline");
    while system::stop_signal().is_none() {
        app.supervisor.check();
        std::thread::sleep(Duration::from_millis(200));
    }
    app.jobs.end(libc::SIGTERM);
    app.supervisor.stop();
    Ok(())
}

struct App {
    store: SettingsStore,
    logs: Arc<Logs>,
    supervisor: Arc<Supervisor>,
    jobs: Arc<Jobs>,
    history: History,
    live: Live,
    cpu: Cpu,
    program: OsString,
    /// Held while the settings are read, changed and saved.
    changing: Mutex<()>,
}

type Answer = Result<Reply, Reply>;

fn refuse(status: u16) -> impl Fn(String) -> Reply {
    move |why| Reply::error(status, why)
}

fn locked() -> Reply {
    Reply::error(423, "Competition lock is on")
}

fn merge(into: &mut Value, from: Value) {
    if let (Some(into), Value::Object(from)) = (into.as_object_mut(), from) {
        into.extend(from);
    }
}

/// By rows, rounded to a micrometer.
fn by_rows(m: &Matrix4<f64>) -> Vec<f64> {
    let t = m.transpose();
    t.iter().map(|v| (v * 1e6).round() / 1e6).collect()
}

impl App {
    fn new(store: SettingsStore, program: OsString, o: &Options) -> std::io::Result<Self> {
        let logs = Arc::new(Logs::new(store.clone()));
        let mut command = vec![program.clone(), "run".into()];
        command.extend(o.pipeline.iter().cloned());
        let (enabled, lease) = (!o.attach, o.lease.clone());
        let supervisor = Supervisor::new(command, enabled, o.bench, lease, logs.clone());
        let supervisor = Arc::new(supervisor);
        let hears = supervisor.clone();
        let history = History::new(store.clone());
        if let Err(e) = history.recover() {
            logs.note(&format!("the settings' history may be damaged: {e}"));
        }
        Ok(Self {
            history,
            jobs: Arc::new(Jobs::new(supervisor.clone(), logs.clone())),
            live: Live::listen(move |status| hears.heard(status))?,
            cpu: Cpu::watch(),
            changing: Mutex::new(()),
            store,
            logs,
            supervisor,
            program,
        })
    }

    fn answer(self: &Arc<Self>, r: &Request, from: IpAddr) -> Reply {
        let answer = match r.method.as_str() {
            "GET" => self.get(r),
            _ if r.is_foreign() => Err(Reply::error(403, "that came from another site")),
            "POST" => self.post(r, from),
            "DELETE" => self.delete(r, from),
            _ => Err(Reply::error(405, "method not allowed")),
        };
        answer.unwrap_or_else(|e| e)
    }

    fn get(self: &Arc<Self>, r: &Request) -> Answer {
        Ok(match r.path.as_str() {
            "/api/events" => self.events(),
            "/api/preview.mjpg" => self.preview(),
            "/api/settings" => Reply::json(&self.store.payload()),
            "/api/settings/export" => {
                let mut text = serde_json::to_string_pretty(&self.store.load()).unwrap_or_default();
                text.push('\n');
                let name = "attachment; filename=\"lodestone-settings.json\"";
                Reply::bytes("application/json", text.into_bytes())
                    .header("Content-Disposition", name)
            }
            "/api/field" => Reply::json(&self.field().map_err(refuse(500))?),
            "/api/config" => Reply::json(&self.history.status().map_err(refuse(409))?),
            "/api/config/diff" => {
                let text = self.history.show(r.param("sha").as_deref());
                Reply::json(&json!({"text": text.map_err(refuse(409))?}))
            }
            "/api/sync" => Reply::json(&self.report()),
            "/api/sync/layout" => Reply::json(&json!({"text": self.layout_text()})),
            "/api/jobs" => Reply::json(&json!({"job": self.jobs.info()})),
            "/api/rig" => Reply::json(&self.rig()),
            "/api/charuco.png" => self.board()?,
            "/api/lens/frame.jpg" => {
                let picture = std::fs::read(lens_calibration::picture_path());
                let picture = picture.map_err(|_| Reply::error(404, "no picture yet"))?;
                Reply::bytes("image/jpeg", picture).header("Cache-Control", "no-store")
            }
            "/api/system" => Reply::json(&self.system()),
            "/api/pipeline" => {
                let mut info = self.supervisor.info();
                merge(&mut info, json!({"log": self.supervisor.log()}));
                Reply::json(&info)
            }
            "/api/telemetry" => {
                let folder = self.logs.folder();
                let sessions = recordings::all(&folder);
                let sessions: Vec<_> = sessions.iter().map(|s| s.info()).collect();
                Reply::json(&json!({"dir": folder, "sessions": sessions}))
            }
            path if path.ends_with("/report") => {
                let id = path.trim_start_matches("/api/telemetry/");
                let id = id.trim_end_matches("/report");
                let session = recordings::find(&self.logs.folder(), id);
                let session = session.ok_or_else(|| Reply::error(404, "not found"))?;
                Reply::json(&json!({"text": session.report().map_err(refuse(500))?}))
            }
            path => {
                let id = path
                    .strip_prefix("/api/telemetry/")
                    .and_then(|p| p.strip_suffix(".tar"));
                let session = id.and_then(|id| recordings::find(&self.logs.folder(), id));
                match session {
                    Some(s) => {
                        let name = format!("attachment; filename=\"lodestone-{}.tar\"", s.id);
                        Reply::stream("application/x-tar", move |to| s.write_tar(to))
                            .header("Content-Disposition", name)
                    }
                    None => page::file(path).ok_or_else(|| Reply::error(404, "not found"))?,
                }
            }
        })
    }

    fn post(self: &Arc<Self>, r: &Request, from: IpAddr) -> Answer {
        let body = r.json().map_err(refuse(400))?;
        let text = |key: &str| body[key].as_str().unwrap_or_default().trim().to_string();
        match r.path.as_str() {
            "/api/settings" => {
                let message = body["message"].as_str();
                return self.change_settings(&body["changes"], false, message, from);
            }
            "/api/settings/import" => {
                let mut values = body.get("values").unwrap_or(&body).clone();
                if let Value::Object(values) = &mut values {
                    upgrade(values, &serde_json::Map::new());
                }
                return self.change_settings(&values, true, None, from);
            }
            // Changes no settings, so it's allowed when they're locked
            "/api/config/commit" => {
                let saved = self.history.commit(&text("message")).map_err(refuse(409))?;
                self.logs.note(&format!("version saved, from {from}"));
                let mut out = json!({"commit": saved});
                merge(&mut out, self.history.status().map_err(refuse(409))?);
                return Ok(Reply::json(&out));
            }
            _ => {}
        }
        if self.store.load().competition_lock {
            return Err(locked());
        }
        if let "/api/layouts" | "/api/config/restore" = r.path.as_str()
            && let Some(why) = self.read_only()
        {
            return Err(Reply::error(423, why));
        }
        match r.path.as_str() {
            "/api/sync" => self.sync(&body, from),
            "/api/sync/saved" => self.saved(&body, from),
            "/api/layouts" => self.import_layout(&body, from),
            "/api/config/restore" => {
                let sha = text("sha");
                self.change_version(&format!("restored {sha}"), from, |h| {
                    Ok(json!({"commit": h.restore(&sha)?}))
                })
            }
            "/api/config/branch" => {
                let (name, create) = (text("name"), body["create"] == true);
                let what = if create { "created" } else { "switched to" };
                self.change_version(&format!("{what} branch {name}"), from, |h| {
                    h.switch(&name, create).map(|()| json!({}))
                })
            }
            "/api/config/discard" => self.change_version("discarded changes", from, |h| {
                h.discard().map(|()| json!({}))
            }),
            "/api/pipeline" => self.order(&body, from),
            "/api/jobs/latch" => self.start_tool("latch", &["strip-timing", "--json"]),
            "/api/jobs/lens" => {
                if !self.jobs.busy() {
                    // The last calibration's
                    let _ = std::fs::remove_file(lens_calibration::picture_path());
                }
                let views = body["views"].as_u64().unwrap_or(40).to_string();
                let mut args = vec!["calibrate-lens", "--json", "--views", &views];
                if body["detect"] == false {
                    args.push("--settings-board");
                }
                self.start_tool("lens", &args)
            }
            "/api/jobs/mount" => self.calibrate_mount(&body),
            path @ ("/api/jobs/cancel" | "/api/jobs/finish") => {
                let cancel = path.ends_with("cancel");
                if !self
                    .jobs
                    .end(if cancel { libc::SIGTERM } else { libc::SIGINT })
                {
                    return Err(Reply::error(409, "no tool is running"));
                }
                Ok(Reply::json(&json!({"job": self.jobs.info()})))
            }
            _ => Err(Reply::error(404, "not found")),
        }
    }

    fn delete(&self, r: &Request, from: IpAddr) -> Answer {
        if self.store.load().competition_lock {
            return Err(locked());
        }
        let id = r.path.strip_prefix("/api/telemetry/").unwrap_or_default();
        let session = recordings::find(&self.logs.folder(), id);
        let session = session.ok_or_else(|| Reply::error(404, "not found"))?;
        if session.live() {
            return Err(Reply::error(409, "that session is being recorded"));
        }
        std::fs::remove_dir_all(&session.folder).map_err(|e| Reply::error(500, e))?;
        self.logs
            .note(&format!("recording {id} deleted from {from}"));
        Ok(Reply::json(&json!({"ok": true})))
    }

    fn start_tool(&self, name: &'static str, args: &[&str]) -> Answer {
        let mut command = vec![self.program.clone()];
        command.extend(args.iter().map(Into::into));
        self.jobs.start(name, command).map_err(refuse(409))?;
        Ok(Reply::json(&json!({"job": self.jobs.info()})))
    }

    fn board(&self) -> Answer {
        let s = self.store.load();
        let board = Board::from_settings(&s).map_err(refuse(400))?;
        let name = format!(
            "inline; filename=\"charuco-{}x{}-{}mm-{}.png\"",
            s.charuco_cols, s.charuco_rows, s.charuco_square_mm, s.charuco_dict
        );
        let png = board.png().map_err(|e| Reply::error(500, e))?;
        Ok(Reply::bytes("image/png", png).header("Content-Disposition", name))
    }

    /// The measured tags of the last mount calibration, next to the settings.
    fn rig_path(&self) -> PathBuf {
        self.store.path().with_file_name("mount_rig.json")
    }

    fn rig(&self) -> Value {
        let saved = std::fs::read(self.rig_path()).unwrap_or_default();
        let saved = serde_json::from_slice(&saved);
        saved.unwrap_or_else(|_| serde_json::from_str(EXAMPLE_RIG).unwrap_or_default())
    }

    fn calibrate_mount(&self, body: &Value) -> Answer {
        let rig = &body["rig"];
        Rig::parse(rig).map_err(refuse(400))?;
        if self.jobs.busy() {
            return Err(Reply::error(409, "another tool is running"));
        }
        let path = self.rig_path();
        let text = serde_json::to_string_pretty(rig).unwrap_or_default();
        write_whole(&path, (text + "\n").as_bytes()).map_err(|e| Reply::error(500, e))?;
        let frames = body["frames"].as_u64().unwrap_or(150).to_string();
        let path = path.to_string_lossy();
        let args = ["calibrate-mount", &path, "--json", "--frames", &frames];
        self.start_tool("mount", &args)
    }

    fn order(&self, body: &Value, from: IpAddr) -> Answer {
        if !self.supervisor.enabled {
            let why = "the pipeline isn't run by this page (--attach)";
            return Err(Reply::error(400, why));
        }
        if self.jobs.busy() {
            return Err(Reply::error(400, "a tool is running"));
        }
        let action = body["action"].as_str().unwrap_or_default();
        match action {
            "start" => self.supervisor.start(body["bench"] == true),
            "stop" => self.supervisor.stop(),
            "restart" => self.supervisor.restart(),
            _ => {
                return Err(Reply::error(
                    400,
                    "the action must be start, stop or restart",
                ));
            }
        }
        self.logs.note(&format!("pipeline {action} from {from}"));
        Ok(Reply::json(&self.supervisor.info()))
    }

    // ---- settings

    fn payload(&self) -> Value {
        serde_json::to_value(self.store.payload()).unwrap_or_default()
    }

    /// `replace` starts from the defaults. A `message`, even an empty one, also saves a version.
    fn change_settings(
        &self,
        changes: &Value,
        replace: bool,
        message: Option<&str>,
        from: IpAddr,
    ) -> Answer {
        let nothing = Map::new();
        let changes = match changes {
            Value::Object(m) => m,
            Value::Null => &nothing,
            _ => return Err(Reply::error(400, "the settings must be a JSON object")),
        };
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let old = self.store.load();
        let unlocks = changes.len() == 1 && changes.get("competition_lock") == Some(&false.into());
        if old.competition_lock && (replace || !unlocks) {
            return Err(locked());
        }
        let mut new = if replace {
            Settings::default()
        } else {
            old.clone()
        };
        let mut errors = Map::new();
        for (key, value) in changes {
            if let Err(e) = self.store.set(&mut new, key, value) {
                errors.insert(key.clone(), e.to_string().into());
            }
        }
        if !errors.is_empty() {
            return Err(Reply::json(&json!({"errors": errors})).status(400));
        }
        let ours = |k: &&str| setting(k).is_some_and(|s| s.scope == Scope::Device);
        if !new.changed_keys(&old).iter().all(ours)
            && let Some(why) = self.read_only()
        {
            return Err(Reply::error(423, why));
        }
        self.store.save(&new).map_err(|e| {
            let path = self.store.path().display();
            Reply::error(500, format!("can't save {path}: {e}"))
        })?;
        let changed = new.changed_keys(&old);
        if !changed.is_empty() {
            let from_to = |k: &&str| (k.to_string(), json!([old.get(k), new.get(k)]));
            let list: Map<_, _> = changed.iter().map(from_to).collect();
            let list = Value::Object(list);
            self.logs.note(&format!("settings from {from}: {list}"));
        }
        let saved = message.and_then(|m| {
            let saved = self.history.commit(m);
            saved.unwrap_or_else(|e| {
                self.logs.note(&format!("couldn't save a version: {e}"));
                None
            })
        });
        let restart = |k: &&&str| setting(k).is_some_and(|s| s.apply == Apply::Restart);
        let restart: Vec<_> = changed.iter().filter(restart).collect();
        let mut out = self.payload();
        merge(&mut out, json!({"restart_keys": restart, "commit": saved}));
        Ok(Reply::json(&out))
    }

    fn change_version(
        &self,
        what: &str,
        from: IpAddr,
        change: impl FnOnce(&History) -> Result<Value, String>,
    ) -> Answer {
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = change(&self.history).map_err(refuse(409))?;
        self.logs.note(&format!("{what}, from {from}"));
        merge(&mut out, self.history.status().map_err(refuse(409))?);
        merge(&mut out, self.payload());
        Ok(Reply::json(&out))
    }

    fn import_layout(&self, body: &Value, from: IpAddr) -> Answer {
        let bad = |why: &str| Reply::error(400, why);
        let name = body["name"].as_str().unwrap_or_default();
        let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
        let plain = |c: char| c.is_ascii_alphanumeric() || "._ -".contains(c);
        if name.is_empty() || name.len() > 100 || name.starts_with('.') || !name.chars().all(plain)
        {
            return Err(bad(
                "use letters, digits, '.', '_', '-' and spaces in the name",
            ));
        }
        let name = match name.rsplit_once('.') {
            Some((stem, ext)) => format!("{stem}.{}", ext.to_ascii_lowercase()),
            None => return Err(bad("name must end in .fmap, .json or .csv")),
        };
        let Some(content) = body["content"].as_str() else {
            return Err(bad("content must be the file's text"));
        };
        let info = layout_info(&name, content)
            .map_err(|e| Reply::error(400, format!("not a usable layout: {e}")))?;
        let save = || {
            let dir = &self.store.layout_dirs()[0];
            std::fs::create_dir_all(dir)?;
            // Whole or not at all: the pipeline may be reading it
            write_whole(&dir.join(&name), content.as_bytes())
        };
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        save().map_err(|e: std::io::Error| Reply::error(500, e))?;
        let (format, tags) = (info.format, info.tags);
        self.logs.note(&format!(
            "layout {name} imported ({format}, {tags} tags) from {from}"
        ));
        Ok(Reply::json(
            &json!({"ok": true, "name": name, "info": info}),
        ))
    }

    // ---- what the page shows

    /// The field's tags, and what the views need to draw the robot and camera.
    fn field(&self) -> Result<Value, String> {
        let s = self.store.load();
        let name = &s.field_layout;
        let (layout, _) = resolve_layout(name, self.store.layout_dirs())
            .ok_or_else(|| format!("field layout '{name}' not found"))?
            .load()
            .map_err(|e| e.to_string())?;
        let mut tags: Vec<_> = layout.tags().iter().collect();
        tags.sort_unstable_by_key(|t| t.id);
        let tag = |t: &&lodestone_common::field::Tag| {
            let m = &t.field_to_tag;
            json!({
                "id": t.id, "x": m[(0, 3)], "y": m[(1, 3)], "z": m[(2, 3)],
                "yaw": m[(1, 0)].atan2(m[(0, 0)]).to_degrees(), "m": by_rows(m),
            })
        };
        Ok(json!({
            "length": FIELD_LENGTH_M, "width": FIELD_WIDTH_M, "layout": name,
            "tags": tags.iter().map(tag).collect::<Vec<_>>(),
            "tag_size": s.tag_size_m,
            "robot_to_camera": by_rows(&Config::from_settings(&s).robot_to_camera),
            "intrinsics": {"fx": s.fx, "fy": s.fy, "cx": s.cx, "cy": s.cy,
                           "w": SENSOR_W, "h": SENSOR_H, "strip_h": STRIP_H},
            "robot": {
                "robot_length_m": s.robot_length_m, "robot_width_m": s.robot_width_m,
                "bumper_thickness_m": s.bumper_thickness_m,
                "bumper_height_m": s.bumper_height_m, "robot_height_m": s.robot_height_m,
            },
        }))
    }

    fn event(&self) -> Value {
        let now = self.live.snapshot();
        let s = self.store.load();
        let status = now.status.as_ref();
        let pending = status.map(|st| st["restart_hash"] != s.restart_hash().as_str());
        let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        json!({
            "status": now.status, "frame": now.frame, "timeline": now.timeline,
            "pipeline": self.supervisor.info(), "restart_pending": pending,
            "locked": s.competition_lock, "link": self.link_info(),
            "job": if self.jobs.busy() { self.jobs.info() } else { Value::Null },
            "cpu": self.cpu.cores(), "t": t.map_or(0.0, |d| d.as_secs_f64()),
        })
    }

    fn events(self: &Arc<Self>) -> Reply {
        let app = self.clone();
        Reply::stream("text/event-stream", move |to| {
            loop {
                to.write_all(format!("data: {}\n\n", app.event()).as_bytes())?;
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    }

    fn preview(self: &Arc<Self>) -> Reply {
        let app = self.clone();
        Reply::stream("multipart/x-mixed-replace; boundary=frame", move |to| {
            let mut last = None;
            loop {
                let Some((counter, strip_y, jpeg)) = app.live.picture(last) else {
                    std::thread::sleep(Duration::from_millis(30));
                    continue;
                };
                last = Some(counter);
                let head = format!(
                    "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\
                     X-Strip-Y: {strip_y}\r\n\r\n",
                    jpeg.len()
                );
                to.write_all(&[head.as_bytes(), &jpeg, b"\r\n"].concat())?;
                std::thread::sleep(Duration::from_millis(1000 / 15));
            }
        })
    }

    fn system(&self) -> Value {
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        let mut out = json!({
            "version": env!("CARGO_PKG_VERSION"), "hostname": host.trim(),
            "cpu": self.cpu.cores(), "settings_path": self.store.path(),
            "pipeline": self.supervisor.info(),
        });
        merge(&mut out, live::capacity());
        out
    }
}
