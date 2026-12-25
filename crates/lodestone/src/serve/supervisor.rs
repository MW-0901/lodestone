//! Runs the pipeline as a separate program, and starts it again if it crashes.
use super::logs::{Logs, local_time};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const LOG_LINES: usize = 300;
/// How long the pipeline gets to stop by itself.
const PATIENCE: Duration = Duration::from_secs(5);
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(10);

struct Running {
    child: Child,
    since: Instant,
}

struct State {
    /// The pipeline should be running.
    wanted: bool,
    /// For a loose tag on the bench, never on a robot.
    bench: bool,
    /// Why bench mode ended by itself.
    bench_ended: Option<String>,
    running: Option<Running>,
    /// Not before this, after a crash.
    next_start: Instant,
    wait: Duration,
    restarts: u32,
    last_exit: Option<i32>,
}

pub struct Supervisor {
    command: Vec<OsString>,
    /// Bench mode ends when nobody touches this file any more.
    lease: Option<OsString>,
    /// Off: the pipeline is started elsewhere, and this only shows it.
    pub enabled: bool,
    state: Mutex<State>,
    /// Held for a whole start or stop, so that they don't mix.
    orders: Mutex<()>,
    said: Arc<Mutex<VecDeque<String>>>,
    logs: Arc<Logs>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Like a shell shows it, but negative for a signal.
pub fn exit_code(status: ExitStatus) -> i32 {
    let signal = status.signal().unwrap_or_default();
    status.code().unwrap_or(-signal)
}

/// Passes on what a program prints, line by line, until it ends.
pub fn read_lines(from: io::PipeReader, mut each: impl FnMut(&str)) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    while from.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        each(String::from_utf8_lossy(&line).trim_end());
        line.clear();
    }
}

/// Starts a program whose output, of both kinds, can be read from the pipe.
pub fn spawn(command: &[OsString], own_group: bool) -> io::Result<(Child, io::PipeReader)> {
    let (reader, writer) = io::pipe()?;
    let mut c = Command::new(&command[0]);
    c.args(&command[1..]).stdin(std::process::Stdio::null());
    c.stdout(writer.try_clone()?).stderr(writer);
    if own_group {
        c.process_group(0); // Ctrl-C reaches it through us
    }
    Ok((c.spawn()?, reader))
}

pub fn shown(command: &[OsString]) -> String {
    let parts: Vec<_> = command.iter().map(|c| c.to_string_lossy()).collect();
    parts.join(" ")
}

pub fn signal(child: &Child, signal: libc::c_int) {
    // SAFETY: the child hasn't been waited for, so its id is still its own.
    unsafe { libc::kill(child.id() as libc::pid_t, signal) };
}

impl Supervisor {
    pub fn new(
        command: Vec<OsString>,
        enabled: bool,
        bench: bool,
        lease: Option<OsString>,
        logs: Arc<Logs>,
    ) -> Self {
        Self {
            command,
            lease,
            enabled,
            state: Mutex::new(State {
                wanted: enabled,
                bench,
                bench_ended: None,
                running: None,
                next_start: Instant::now(),
                wait: FIRST_WAIT,
                restarts: 0,
                last_exit: None,
            }),
            orders: Mutex::new(()),
            said: Arc::default(),
            logs,
        }
    }

    /// Starts the pipeline if it should run and doesn't. To be called a few times a second.
    pub fn check(&self) {
        let mut s = lock(&self.state);
        if !s.wanted {
            return;
        }
        if let Some(r) = &mut s.running {
            let Ok(Some(status)) = r.child.try_wait() else {
                return;
            };
            if r.since.elapsed() > Duration::from_secs(30) {
                s.wait = FIRST_WAIT;
            }
            let code = exit_code(status);
            self.say(&format!("--- pipeline exited with code {code}"));
            s.running = None;
            s.last_exit = Some(code);
            s.restarts += 1;
            s.next_start = Instant::now() + s.wait;
            s.wait = (s.wait * 2).min(LONGEST_WAIT);
        }
        if Instant::now() >= s.next_start
            && let Err(e) = self.launch(&mut s)
        {
            self.say(&format!("--- can't start pipeline: {e}"));
            s.next_start = Instant::now() + Duration::from_secs(5);
        }
    }

    fn launch(&self, s: &mut State) -> io::Result<()> {
        let mut command = self.command.clone();
        if s.bench {
            command.push("--bench".into());
            if let Some(lease) = &self.lease {
                command.extend(["--bench-lease".into(), lease.clone()]);
            }
        }
        s.bench_ended = None;
        self.say(&format!("--- starting: {}", shown(&command)));
        let (child, output) = spawn(&command, true)?;
        s.running = Some(Running {
            child,
            since: Instant::now(),
        });
        let (said, logs) = (self.said.clone(), self.logs.clone());
        std::thread::spawn(move || {
            read_lines(output, |line| {
                remember(&said, line);
                logs.add("pipeline.log", line);
            });
        });
        Ok(())
    }

    /// Adds a line of our own to what the pipeline says.
    fn say(&self, line: &str) {
        remember(&self.said, line);
        let line = line.trim_start_matches("--- ");
        self.logs
            .add("pipeline.log", &format!("--- {} {line}", local_time()));
    }

    fn halt(&self) {
        lock(&self.state).wanted = false;
        let mut give_up = Instant::now() + PATIENCE;
        let mut ask = libc::SIGTERM;
        loop {
            {
                let mut s = lock(&self.state);
                let Some(r) = &mut s.running else { return };
                if !matches!(r.child.try_wait(), Ok(None)) {
                    s.running = None;
                    return;
                }
                if Instant::now() >= give_up {
                    ask = libc::SIGKILL;
                }
                if ask != 0 {
                    signal(&r.child, ask);
                    if ask == libc::SIGKILL {
                        give_up += PATIENCE;
                    }
                    ask = 0;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn go(&self) {
        let mut s = lock(&self.state);
        s.wanted = true;
        s.next_start = Instant::now();
        drop(s);
        self.check();
    }

    pub fn start(&self, bench: bool) {
        let _one = lock(&self.orders);
        if bench != lock(&self.state).bench {
            self.halt();
            lock(&self.state).bench = bench;
        }
        self.go();
    }

    /// Stops the pipeline. Bench mode ends with it.
    pub fn stop(&self) {
        let _one = lock(&self.orders);
        self.halt();
        lock(&self.state).bench = false;
    }

    pub fn restart(&self) {
        let _one = lock(&self.orders);
        self.halt();
        self.go();
    }

    /// Frees the camera. Returns whether to [`resume`](Self::resume) after.
    pub fn pause(&self) -> bool {
        let _one = lock(&self.orders);
        let was = lock(&self.state).wanted;
        self.halt();
        was
    }

    pub fn resume(&self) {
        let _one = lock(&self.orders);
        self.go();
    }

    /// The pipeline left bench mode by itself: don't go back to it after a crash.
    pub fn heard(&self, status: &Value) {
        let mut s = lock(&self.state);
        let ours = s.running.as_ref().map(|r| r.child.id().into());
        if s.bench && status["bench"] == false && ours.is_some() && status["pid"].as_u64() == ours {
            s.bench = false;
            s.bench_ended = status["bench_ended"].as_str().map(str::to_string);
            let why = s.bench_ended.as_deref().unwrap_or("no reason given");
            self.logs.note(&format!("bench mode ended ({why})"));
        }
    }

    pub fn info(&self) -> Value {
        let mut s = lock(&self.state);
        let alive = |r: &mut Running| matches!(r.child.try_wait(), Ok(None));
        let running = s.running.as_mut().is_some_and(alive);
        json!({
            "supervised": self.enabled, "running": running, "bench": s.bench,
            "bench_ended": s.bench_ended, "wanted": s.wanted,
            "pid": s.running.as_ref().map(|r| r.child.id()),
            "restarts": s.restarts, "last_exit": s.last_exit,
        })
    }

    /// The last lines it said, with ours between them.
    pub fn log(&self) -> Vec<String> {
        lock(&self.said).iter().cloned().collect()
    }
}

fn remember(said: &Mutex<VecDeque<String>>, line: &str) {
    let mut said = lock(said);
    if said.len() == LOG_LINES {
        said.pop_front();
    }
    said.push_back(line.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use lodestone_common::settings::SettingsStore;

    fn supervisor(script: &str, name: &str) -> (Supervisor, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("lodestone-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        std::fs::write(&settings, json!({"data_dir": dir}).to_string()).unwrap();
        let logs = Arc::new(Logs::new(SettingsStore::new(settings)));
        let command = ["sh", "-c", script, "pipeline"]
            .map(OsString::from)
            .to_vec();
        (Supervisor::new(command, true, false, None, logs), dir)
    }

    fn until(s: &Supervisor, done: impl Fn(&Value, &[String]) -> bool) {
        let begun = Instant::now();
        while !done(&s.info(), &s.log()) {
            assert!(
                begun.elapsed() < Duration::from_secs(10),
                "{} {:?}",
                s.info(),
                s.log()
            );
            s.check();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn restarts_after_a_crash() {
        let (s, dir) = supervisor("echo hello; exit 3", "crash");
        until(&s, |i, log| {
            i["restarts"].as_u64() >= Some(2) && log.iter().filter(|l| *l == "hello").count() >= 2
        });
        assert_eq!(s.info()["last_exit"], 3);
        assert!(
            s.log()[0].starts_with("--- starting: sh -c"),
            "{:?}",
            s.log()
        );
        assert!(s.log().contains(&"--- pipeline exited with code 3".into()));
        s.stop();
        let before = s.log().len();
        std::thread::sleep(Duration::from_millis(50));
        s.check();
        assert_eq!(s.log().len(), before, "stopped means stopped");
        let saved = std::fs::read_to_string(dir.join("pipeline.log")).unwrap();
        assert!(
            saved.contains("hello\n") && saved.contains(" starting: sh"),
            "{saved}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stops_starts_and_changes_to_bench_mode() {
        // Prints its arguments, and says goodbye when told to stop
        let script = "trap 'echo bye; exit 0' TERM; echo \"args $*\"; while :; do sleep 0.02; done";
        let (s, dir) = supervisor(script, "stop");
        let said = |what: &str| s.log().iter().any(|l| l == what);
        until(&s, |_, log| log.iter().any(|l| l == "args"));
        let pid = s.info()["pid"].clone();
        s.start(false);
        assert_eq!(s.info()["pid"], pid, "already running: nothing to do");
        s.start(true);
        until(&s, |_, log| log.iter().any(|l| l == "args --bench"));
        assert!(said("bye"));
        let info = s.info();
        assert!(info["running"] == true && info["bench"] == true && info["pid"] != pid);

        // Another program's status changes nothing; ours ends bench mode.
        s.heard(&json!({"pid": 1, "bench": false}));
        assert_eq!(s.info()["bench"], true);
        s.heard(&json!({"pid": info["pid"], "bench": false, "bench_ended": "match"}));
        let after = s.info();
        assert_eq!(
            (&after["bench"], &after["bench_ended"]),
            (&json!(false), &json!("match"))
        );

        assert!(s.pause());
        assert_eq!(s.info()["running"], false);
        s.resume();
        assert_eq!(s.info()["running"], true);
        s.stop();
        assert!(!s.pause(), "it was stopped before");
        assert_eq!(s.info()["pid"], Value::Null);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
