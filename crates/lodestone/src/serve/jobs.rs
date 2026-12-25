//! Tools started from the page, one at a time. They are other commands of this program; those
//! that need the camera pause the pipeline while they run.
//!
//! A tool prints its log, `PROGRESS {json}` lines, and its result as one line of JSON.
use super::logs::Logs;
use super::supervisor::{Supervisor, exit_code, read_lines, shown, signal, spawn};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::process::Child;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

const LOG_LINES: usize = 400;

struct Job {
    name: &'static str,
    command: String,
    state: &'static str,
    log: VecDeque<String>,
    progress: Value,
    result: Value,
    started: f64,
    finished: Option<f64>,
    child: Option<Child>,
    canceled: bool,
}

impl Job {
    fn say(&mut self, line: &str) {
        if self.log.len() == LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line.into());
    }

    fn heard(&mut self, line: &str) {
        let json = |text: &str| serde_json::from_str::<Value>(text).ok();
        if let Some(p) = line.strip_prefix("PROGRESS ").and_then(json) {
            self.progress = p;
        } else if let Some(r) = json(line).filter(Value::is_object) {
            self.result = r;
        } else {
            self.say(line);
        }
    }
}

pub struct Jobs {
    supervisor: Arc<Supervisor>,
    logs: Arc<Logs>,
    job: Mutex<Option<Job>>,
}

fn unix_time() -> f64 {
    let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    t.map_or(0.0, |d| d.as_secs_f64())
}

impl Jobs {
    pub fn new(supervisor: Arc<Supervisor>, logs: Arc<Logs>) -> Self {
        Self {
            supervisor,
            logs,
            job: Mutex::new(None),
        }
    }

    fn job(&self) -> MutexGuard<'_, Option<Job>> {
        self.job.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn busy(&self) -> bool {
        self.job().as_ref().is_some_and(|j| j.state == "running")
    }

    /// The tool that runs now, or ran last.
    pub fn info(&self) -> Value {
        self.job().as_ref().map_or(Value::Null, |j| {
            json!({
                "name": j.name, "cmd": j.command, "state": j.state, "log": j.log,
                "progress": j.progress, "result": j.result,
                "started": j.started, "finished": j.finished,
            })
        })
    }

    /// Starts a tool that needs the camera.
    pub fn start(
        self: &Arc<Self>,
        name: &'static str,
        command: Vec<OsString>,
    ) -> Result<(), String> {
        if !self.supervisor.enabled {
            return Err(
                "the pipeline isn't run by this page (--attach); stop it and run the \
                        tool from a shell"
                    .into(),
            );
        }
        {
            let mut job = self.job();
            if job.as_ref().is_some_and(|j| j.state == "running") {
                return Err("another tool is running".into());
            }
            *job = Some(Job {
                name,
                command: shown(&command),
                state: "running",
                log: VecDeque::new(),
                progress: Value::Null,
                result: Value::Null,
                started: unix_time(),
                finished: None,
                child: None,
                canceled: false,
            });
        }
        self.logs.note(&format!("tool {name} started"));
        let jobs = self.clone();
        std::thread::spawn(move || jobs.run(name, &command));
        Ok(())
    }

    fn with(&self, f: impl FnOnce(&mut Job)) {
        if let Some(job) = &mut *self.job() {
            f(job);
        }
    }

    fn run(&self, name: &str, command: &[OsString]) {
        self.with(|j| j.say("--- stopping the pipeline"));
        let resume = self.supervisor.pause();
        let mut code = None;
        match spawn(command, false) {
            Ok((child, output)) => {
                self.with(|j| j.child = Some(child));
                read_lines(output, |line| self.with(|j| j.heard(line)));
                // Its output has ended, so it's about to
                while code.is_none() {
                    self.with(|j| {
                        let ended = j.child.as_mut().map(Child::try_wait);
                        code = match ended {
                            Some(Ok(status)) => status.map(exit_code),
                            _ => Some(-1),
                        };
                        if code.is_some() {
                            j.child = None; // its id may now go to another program
                        }
                    });
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            Err(e) => self.with(|j| j.say(&format!("error: {e}"))),
        }
        if resume {
            self.with(|j| j.say("--- restarting the pipeline"));
            self.supervisor.resume();
        }
        self.with(|j| {
            j.finished = Some(unix_time());
            j.state = match code {
                _ if j.canceled => "cancelled",
                Some(0) if !j.result.is_null() => "done",
                _ => "failed",
            };
            let (state, result) = (j.state, &j.result);
            self.logs.note(&format!("tool {name} {state}: {result}"));
        });
    }

    /// Ends the running tool: with SIGINT to work out the result now, with SIGTERM for none.
    pub fn end(&self, how: libc::c_int) -> bool {
        let mut job = self.job();
        let Some(j) = job.as_mut().filter(|j| j.state == "running") else {
            return false;
        };
        let Some(child) = &j.child else { return false };
        signal(child, how);
        j.canceled = how == libc::SIGTERM;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lodestone_common::settings::SettingsStore;
    use std::time::{Duration, Instant};

    fn wait(jobs: &Jobs, done: impl Fn(&Value) -> bool) -> Value {
        let begun = Instant::now();
        while !done(&jobs.info()) {
            assert!(begun.elapsed() < Duration::from_secs(10), "{}", jobs.info());
            std::thread::sleep(Duration::from_millis(5));
        }
        jobs.info()
    }

    #[test]
    fn runs_tools_in_place_of_the_pipeline() {
        let dir = std::env::temp_dir().join(format!("lodestone-jobs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        std::fs::write(&settings, json!({"data_dir": dir}).to_string()).unwrap();
        let logs = Arc::new(Logs::new(SettingsStore::new(settings)));
        let sh = |script: &str| ["sh", "-c", script].map(OsString::from).to_vec();
        let pipeline = sh("exec sleep 60");
        let s = Arc::new(Supervisor::new(pipeline, true, false, None, logs.clone()));
        s.check();
        let jobs = Arc::new(Jobs::new(s.clone(), logs));
        assert_eq!(jobs.info(), Value::Null);
        assert!(!jobs.end(libc::SIGTERM));

        let script = "echo hi; echo 'PROGRESS {\"n\":1}'; sleep 0.3; echo '{\"ok\":true}'";
        jobs.start("latch", sh(script)).unwrap();
        assert!(jobs.start("latch", sh("")).is_err(), "one at a time");
        let j = wait(&jobs, |j| j["progress"]["n"] == 1);
        assert_eq!(
            (&j["state"], &j["finished"]),
            (&json!("running"), &Value::Null)
        );
        assert_eq!(s.info()["running"], false, "the camera is free");
        let j = wait(&jobs, |j| j["state"] != "running");
        assert_eq!(
            (&j["state"], &j["result"]),
            (&json!("done"), &json!({"ok": true}))
        );
        assert_eq!(j["log"][1], "hi");
        assert_eq!(s.info()["running"], true, "and the pipeline is back");

        s.stop();
        jobs.start("latch", sh("echo no camera; exit 1")).unwrap();
        assert_eq!(wait(&jobs, |j| j["state"] != "running")["state"], "failed");
        assert_eq!(
            s.info()["running"],
            false,
            "stopped before, so still stopped"
        );

        jobs.start("latch", sh("echo ready; exec sleep 60"))
            .unwrap();
        wait(&jobs, |j| j["log"].to_string().contains("ready"));
        assert!(jobs.end(libc::SIGTERM));
        assert_eq!(
            wait(&jobs, |j| j["state"] != "running")["state"],
            "cancelled"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
