//! The recorder's thread: compresses and writes, so that the pipeline never waits for the disk.
use super::format::{DETECTIONS, FRAMES, ROBOT, SYSTEM_OS, SYSTEM_PIPELINE, header};
use crate::system::{mono, to_disk};
use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, SystemTime};

/// On the disk this often: robots are switched off, not shut down.
const SYNC_S: f64 = 2.0;
/// New files this often.
const PART_S: f64 = 600.0;
const TIDY_S: f64 = 60.0;
/// Recording pauses below this much free space.
const MIN_FREE: u64 = 1_000_000_000;

pub(super) struct Picture {
    pub name: String,
    pub width: u32,
    pub pixels: Vec<u8>,
    pub about: Value,
}

pub(super) enum Item {
    Lines {
        frames: String,
        detections: String,
        robot: String,
        events: Vec<Value>,
    },
    /// Once a second: the time, and the pipeline's columns.
    System(f64, String),
    Picture(Picture),
    Summary(Value),
    /// The last one.
    End(Value),
}

struct Stream {
    folder: PathBuf,
    name: &'static str,
    header: String,
    part: u32,
    since: f64,
    to: GzEncoder<File>,
}

impl Stream {
    fn new(folder: &Path, name: &'static str, header: String) -> io::Result<Self> {
        Ok(Self {
            to: Self::open(folder, name, &header, 0)?,
            folder: folder.into(),
            name,
            header,
            part: 0,
            since: mono(),
        })
    }

    fn open(folder: &Path, name: &str, header: &str, part: u32) -> io::Result<GzEncoder<File>> {
        let file = File::create(folder.join(format!("{name}-{part:03}.csv.gz")))?;
        let mut to = GzEncoder::new(file, Compression::new(3));
        writeln!(to, "{header}")?;
        Ok(to)
    }

    fn write(&mut self, lines: &str) -> io::Result<()> {
        if mono() - self.since > PART_S {
            let next = Self::open(&self.folder, self.name, &self.header, self.part + 1)?;
            std::mem::replace(&mut self.to, next).finish()?;
            (self.part, self.since) = (self.part + 1, mono());
        }
        self.to.write_all(lines.as_bytes())
    }
}

pub(super) struct Writer {
    root: PathBuf,
    folder: PathBuf,
    max_bytes: u64,
    streams: [Stream; 3],
    system: GzEncoder<File>,
    events: File,
    os: OsStats,
    start: f64,
    /// Not enough space.
    paused: bool,
}

impl Writer {
    /// `main` is the pipeline's thread, and `core` where it runs.
    pub fn new(
        root: &Path,
        folder: &Path,
        max_gb: f64,
        main: i32,
        core: Option<usize>,
    ) -> io::Result<Self> {
        let file = File::create(folder.join("system.csv.gz"))?;
        let mut system = GzEncoder::new(file, Compression::default());
        let columns = [header(SYSTEM_PIPELINE), header(SYSTEM_OS)].join(",");
        writeln!(system, "t,wall,uptime,{columns}")?;
        Ok(Self {
            streams: [
                Stream::new(folder, "frames", header(FRAMES))?,
                Stream::new(folder, "dets", header(DETECTIONS))?,
                Stream::new(folder, "robot", header(ROBOT))?,
            ],
            system,
            events: File::create(folder.join("events.jsonl"))?,
            os: OsStats::new(main, core.unwrap_or(0)),
            root: root.into(),
            folder: folder.into(),
            max_bytes: (max_gb * 1e9) as u64,
            start: mono(),
            paused: false,
        })
    }

    pub fn run(mut self, items: &Receiver<Item>) {
        // SAFETY: no pointers; applies to this thread only.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
        let (mut next_sync, mut next_tidy) = (self.start + SYNC_S, self.start);
        let mut failed = false;
        loop {
            let item = match items.recv_timeout(Duration::from_millis(500)) {
                Ok(Item::End(summary)) => {
                    if let Err(e) = self.end(summary) {
                        eprintln!("lodestone: the recording may be incomplete: {e}");
                    }
                    return;
                }
                Ok(item) => Some(item),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let now = mono();
            let work = || -> io::Result<()> {
                if let Some(item) = item {
                    self.write(item)?;
                }
                if now >= next_sync {
                    next_sync = now + SYNC_S;
                    self.streams.iter_mut().try_for_each(|s| s.to.flush())?;
                    self.system.flush()?;
                    to_disk(&self.folder)?;
                }
                if now >= next_tidy {
                    next_tidy = now + TIDY_S;
                    self.tidy()?;
                }
                Ok(())
            };
            // Recording must never stop the pipeline
            if let Err(e) = work()
                && !failed
            {
                failed = true;
                eprintln!("lodestone: can't record everything: {e}");
            }
        }
    }

    fn event(&mut self, event: &Value) -> io::Result<()> {
        writeln!(self.events, "{event}")
    }

    fn write(&mut self, item: Item) -> io::Result<()> {
        match item {
            Item::Lines {
                frames,
                detections,
                robot,
                events,
            } => {
                events.iter().try_for_each(|e| self.event(e))?;
                for (stream, lines) in self.streams.iter_mut().zip([frames, detections, robot]) {
                    if !lines.is_empty() && !self.paused {
                        stream.write(&lines)?;
                    }
                }
            }
            Item::System(t, columns) => {
                let up = t - self.start;
                let os = self.os.sample();
                writeln!(self.system, "{t:.3},{:.3},{up:.1},{columns},{os}", wall())?;
            }
            Item::Picture(p) if !self.paused => self.picture(&p)?,
            Item::Picture(_) => {}
            Item::Summary(s) | Item::End(s) => {
                self.summary(s)?;
            }
        }
        Ok(())
    }

    fn picture(&self, p: &Picture) -> io::Result<()> {
        let base = self.folder.join("snapshots").join(&p.name);
        let file = BufWriter::new(File::create(base.with_extension("png"))?);
        let mut png = png::Encoder::new(file, p.width, p.pixels.len() as u32 / p.width);
        png.set_color(png::ColorType::Grayscale);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()?.write_image_data(&p.pixels)?;
        fs::write(base.with_extension("json"), p.about.to_string())
    }

    fn summary(&self, mut s: Value) -> io::Result<Value> {
        s["bytes"] = size(&self.folder).into();
        write_whole(&self.folder.join("summary.json"), &s)?;
        Ok(s)
    }

    fn end(mut self, summary: Value) -> io::Result<()> {
        for s in &mut self.streams {
            s.to.try_finish()?;
        }
        self.system.try_finish()?;
        let mut entry = self.summary(summary)?;
        let id = self.folder.file_name().unwrap_or_default();
        entry["dir"] = format!("sessions/{}", id.to_string_lossy()).into();
        let index = self.root.join("index.jsonl");
        let mut index = File::options().create(true).append(true).open(index)?;
        writeln!(index, "{entry}")?;
        to_disk(&self.folder)
    }

    /// Keep the data folder within its limit, and the disk from filling up.
    fn tidy(&mut self) -> io::Result<()> {
        let mut old: Vec<PathBuf> = fs::read_dir(self.root.join("sessions"))?
            .flatten()
            .filter(|f| f.file_type().is_ok_and(|t| t.is_dir()))
            .map(|f| f.path())
            .filter(|p| *p != self.folder)
            .collect();
        old.sort_unstable();
        let mut total = size(&self.folder) + old.iter().map(|s| size(s)).sum::<u64>();
        let mut removed = Vec::new();
        for s in old {
            if total <= self.max_bytes && free(&self.root) >= MIN_FREE {
                break;
            }
            let bytes = size(&s);
            fs::remove_dir_all(&s)?;
            total -= bytes;
            removed.push(
                s.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        if !removed.is_empty() {
            self.event(&disk(json!({"action": "pruned", "sessions": removed})))?;
        }
        if total > self.max_bytes {
            self.drop_oldest_parts()?;
        }
        let free = free(&self.root);
        let gb = (free as f64 / 1e7).round() / 100.0;
        if !self.paused && free < MIN_FREE {
            self.paused = true;
            self.event(&disk(json!({"action": "paused", "free_gb": gb})))?;
        } else if self.paused && free > MIN_FREE / 2 * 3 {
            self.paused = false;
            self.event(&disk(json!({"action": "resumed", "free_gb": gb})))?;
        }
        Ok(())
    }

    /// This run alone is over the limit.
    fn drop_oldest_parts(&mut self) -> io::Result<()> {
        for i in 0..2 {
            let s = &self.streams[i];
            let parts = (0..s.part).map(|n| format!("{}-{n:03}.csv.gz", s.name));
            let oldest = parts.into_iter().find(|p| self.folder.join(p).exists());
            if let Some(name) = oldest {
                fs::remove_file(self.folder.join(&name))?;
                self.event(&disk(json!({"action": "dropped_chunk", "file": name})))?;
            }
        }
        Ok(())
    }
}

fn disk(mut event: Value) -> Value {
    event["kind"] = "disk".into();
    super::stamp(event)
}

pub(super) fn wall() -> f64 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    now.map_or(0.0, |d| d.as_secs_f64())
}

/// Never leaves half a file.
pub(super) fn write_whole(path: &Path, v: &Value) -> io::Result<()> {
    let new = path.with_extension("tmp");
    fs::write(&new, format!("{v:#}\n"))?;
    fs::rename(new, path)
}

pub(crate) fn size(folder: &Path) -> u64 {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .map(|f| match f.metadata() {
            Ok(m) if m.is_dir() => size(&f.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

fn free(path: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return u64::MAX;
    };
    // SAFETY: a valid path, and a zeroed struct for the call to fill in.
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        match libc::statvfs(path.as_ptr(), &mut s) {
            0 => s.f_bavail as u64 * s.f_frsize as u64,
            _ => u64::MAX,
        }
    }
}

/// The computer: load, temperature and memory.
struct OsStats {
    main: i32,
    core: usize,
    cores: Vec<(u64, u64)>,
    thread: Option<(u64, u64)>,
    at: f64,
    /// Raspberry Pi's tool, which knows about throttling.
    vcgencmd: bool,
}

impl OsStats {
    fn new(main: i32, core: usize) -> Self {
        Self {
            main,
            core,
            cores: cores(),
            thread: thread(main),
            at: mono(),
            vcgencmd: true,
        }
    }

    fn throttled(&mut self) -> String {
        if !self.vcgencmd {
            return String::new();
        }
        let out = Command::new("vcgencmd").arg("get_throttled").output();
        let out = out.ok().filter(|o| o.status.success());
        let text = out.and_then(|o| String::from_utf8(o.stdout).ok());
        let bits = text.and_then(|t| Some(t.trim().split_once('=')?.1.to_string()));
        self.vcgencmd = bits.is_some();
        bits.unwrap_or_default()
    }

    fn sample(&mut self) -> String {
        let read = |path: &str| fs::read_to_string(path).unwrap_or_default();
        let now = mono();
        let dt = now - self.at;
        let (mut busy, mut thread_busy, mut preempted) = (Vec::new(), String::new(), String::new());
        // The counters are too coarse for less
        if dt > 0.2 {
            let cores = cores();
            for (new, old) in cores.iter().zip(&self.cores) {
                let total = new.0.saturating_sub(old.0).max(1) as f64;
                let idle = new.1.saturating_sub(old.1) as f64;
                busy.push(format!("{:.0}", 100.0 * (1.0 - idle / total)));
            }
            let new = thread(self.main);
            if let (Some(new), Some(old)) = (new, self.thread) {
                // SAFETY: no pointers.
                let per_s = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
                thread_busy = format!("{:.0}", 100.0 * (new.0 - old.0) as f64 / per_s / dt);
                preempted = (new.1 - old.1).to_string();
            }
            (self.cores, self.thread, self.at) = (cores, new, now);
        }
        let throttled = self.throttled();
        let clock = format!(
            "/sys/devices/system/cpu/cpu{}/cpufreq/scaling_cur_freq",
            self.core
        );
        let clock = read(&clock).trim().parse::<u64>().unwrap_or(0) / 1000;
        let memory = read("/proc/meminfo");
        let memory = memory.lines().find(|l| l.starts_with("MemAvailable"));
        let memory = memory.and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok());
        let load = read("/proc/loadavg");
        let pages = read("/proc/self/statm");
        let pages = pages.split(' ').nth(1).and_then(|p| p.parse::<f64>().ok());
        // SAFETY: no pointers.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as f64;
        [
            format!("{:.1}", crate::system::cpu_temp()),
            throttled,
            busy.join(" "),
            clock.to_string(),
            (memory.unwrap_or(0) / 1024).to_string(),
            load.split(' ').next().unwrap_or("").to_string(),
            format!("{:.0}", pages.unwrap_or(0.0) * page / 1e6),
            thread_busy,
            preempted,
        ]
        .join(",")
    }
}

/// Total and idle time of each CPU core.
fn cores() -> Vec<(u64, u64)> {
    let text = fs::read_to_string("/proc/stat").unwrap_or_default();
    let core = |l: &&str| l.starts_with("cpu") && !l.starts_with("cpu ");
    let times = |l: &str| {
        let v: Vec<u64> = l.split_whitespace().skip(1).flat_map(str::parse).collect();
        Some((v.iter().sum(), v.get(3)? + v.get(4)?))
    };
    text.lines().filter(core).filter_map(times).collect()
}

/// CPU time of a thread, and how often it had to make way for another.
fn thread(tid: i32) -> Option<(u64, u64)> {
    let read = |file| fs::read_to_string(format!("/proc/self/task/{tid}/{file}")).ok();
    let stat = read("stat")?;
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace().skip(11);
    let user: u64 = fields.next()?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    let status = read("status")?;
    let line = status.lines().find(|l| l.starts_with("nonvoluntary"))?;
    Some((user + system, line.split_whitespace().nth(1)?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_runs_make_way() {
        let root = std::env::temp_dir().join(format!("lodestone-tidy-{}", std::process::id()));
        for (id, bytes) in [("1", 3000), ("2", 3000), ("3", 3000), ("now", 0)] {
            let folder = root.join("sessions").join(id);
            fs::create_dir_all(folder.join("snapshots")).unwrap();
            fs::write(folder.join("snapshots/a.png"), vec![0; bytes]).unwrap();
        }
        fs::write(root.join("sessions/note.txt"), "not a run").unwrap();
        let now = root.join("sessions/now");
        let mut w = Writer::new(&root, &now, 7e-6, 0, None).unwrap();
        w.tidy().unwrap();
        let left = |id: &str| root.join("sessions").join(id).exists();
        assert_eq!(
            ["1", "2", "3", "now", "note.txt"].map(left),
            [false, true, true, true, true]
        );
        let events = fs::read_to_string(now.join("events.jsonl")).unwrap();
        assert!(
            events.contains(r#""action":"pruned""#) && events.contains(r#"["1"]"#),
            "{events}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_computer_has_every_column() {
        // SAFETY: no arguments, can't fail.
        let mut os = OsStats::new(unsafe { libc::gettid() }, 0);
        assert_eq!(os.sample().split(',').count(), SYSTEM_OS.len());
        std::thread::sleep(Duration::from_millis(250));
        let row = os.sample();
        let v: Vec<&str> = row.split(',').collect();
        assert!(!v[2].is_empty() && !v[7].is_empty(), "{row}");
        assert!(
            v[4].parse::<u64>().unwrap() > 0 && v[6].parse::<u64>().unwrap() > 0,
            "{row}"
        );
    }
}
