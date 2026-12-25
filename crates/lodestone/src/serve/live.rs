//! What the pipeline says and sees, and how busy the device is.
use crate::web_link::{PreviewReader, StatusReceiver};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Ten seconds of status messages.
const TIMELINE: usize = 100;
/// Without status for this long, the pipeline isn't running.
const FRESH: Duration = Duration::from_millis(1500);

#[derive(Default)]
struct Latest {
    status: Option<(Value, Instant)>,
    frame: Option<Value>,
    timeline: VecDeque<Value>,
}

#[derive(Clone, Default)]
pub struct Live(Arc<Mutex<Latest>>);

pub struct Snapshot {
    pub status: Option<Value>,
    pub frame: Option<Value>,
    pub timeline: Vec<Value>,
}

impl Live {
    /// Listens to the pipeline in the background.
    pub fn listen(on_status: impl Fn(&Value) + Send + 'static) -> io::Result<Self> {
        let receiver = StatusReceiver::new()?;
        let live = Self::default();
        let to = live.clone();
        std::thread::spawn(move || {
            loop {
                match receiver.receive() {
                    Ok(message) => {
                        if message["type"] == "status" {
                            on_status(&message);
                        }
                        to.add(message);
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        });
        Ok(live)
    }

    fn latest(&self) -> MutexGuard<'_, Latest> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add(&self, message: Value) {
        let mut l = self.latest();
        match message["type"].as_str() {
            Some("status") => {
                if l.timeline.len() == TIMELINE {
                    l.timeline.pop_front();
                }
                l.timeline.push_back(message["state"].clone());
                l.status = Some((message, Instant::now()));
            }
            Some("frame") => l.frame = Some(message),
            Some("stopped") => l.status = None,
            _ => {}
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let l = self.latest();
        let fresh = l.status.as_ref().filter(|(_, at)| at.elapsed() < FRESH);
        Snapshot {
            status: fresh.map(|(s, _)| s.clone()),
            frame: fresh.and(l.frame.clone()),
            timeline: l.timeline.iter().cloned().collect(),
        }
    }

    /// The newest strip as a JPEG with its tags outlined, and its counter. None if it's still
    /// the one with counter `last`, or there is none.
    pub fn picture(&self, last: Option<u64>) -> Option<(u64, i32, Vec<u8>)> {
        let p = PreviewReader::read(last)?;
        let mut picture = Picture::new(&p.pixels, p.width as usize);
        let frame = self.latest().frame.clone().unwrap_or_default();
        if frame["seq"].as_u64().map(|s| s as u32) == Some(p.seq) {
            for tag in frame["dets"].as_array().into_iter().flatten() {
                picture.outline(tag, f64::from(p.strip_y));
            }
        }
        Some((p.counter, p.strip_y, picture.jpeg()?))
    }
}

const COLOR: [u8; 3] = [242, 197, 74];
const LINE_WIDTH: f64 = 2.0;
/// "0" to "9", then "#": 5 x 7 dots, a row per byte.
#[rustfmt::skip]
const FONT: [[u8; 7]; 11] = [
    [14, 17, 19, 21, 25, 17, 14], [4, 12, 4, 4, 4, 4, 14], [14, 17, 1, 2, 4, 8, 31],
    [31, 2, 4, 2, 1, 17, 14], [2, 6, 10, 18, 31, 2, 2], [31, 16, 30, 1, 1, 17, 14],
    [6, 8, 16, 30, 17, 17, 14], [31, 1, 2, 4, 8, 8, 8], [14, 17, 17, 14, 17, 17, 14],
    [14, 17, 17, 15, 1, 2, 12], [10, 10, 31, 10, 31, 10, 10],
];
const DOT: i64 = 2;

struct Picture {
    rgb: Vec<u8>,
    width: usize,
    height: usize,
}

impl Picture {
    fn new(gray: &[u8], width: usize) -> Self {
        Self {
            rgb: gray.iter().flat_map(|&p| [p; 3]).collect(),
            width,
            height: gray.len() / width,
        }
    }

    fn blend(&mut self, x: i64, y: i64, how_much: f64) {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return;
        }
        let at = (y as usize * self.width + x as usize) * 3;
        for (p, c) in self.rgb[at..at + 3].iter_mut().zip(COLOR) {
            *p = (f64::from(*p) + how_much * (f64::from(c) - f64::from(*p))) as u8;
        }
    }

    fn line(&mut self, a: [f64; 2], b: [f64; 2]) {
        let [dx, dy] = [b[0] - a[0], b[1] - a[1]];
        let length2 = (dx * dx + dy * dy).max(1e-9);
        let reach = LINE_WIDTH / 2.0 + 0.5;
        let span = |i: usize, end: usize| {
            let from = (a[i].min(b[i]) - reach).clamp(0.0, end as f64);
            let to = (a[i].max(b[i]) + reach).clamp(0.0, end as f64);
            from as i64..=to as i64
        };
        for y in span(1, self.height) {
            for x in span(0, self.width) {
                let (px, py) = (x as f64 - a[0], y as f64 - a[1]);
                let t = ((px * dx + py * dy) / length2).clamp(0.0, 1.0);
                let off = (px - t * dx).hypot(py - t * dy);
                self.blend(x, y, (reach - off).clamp(0.0, 1.0));
            }
        }
    }

    fn label(&mut self, text: &str, x: i64, y: i64) {
        for (i, c) in text.chars().enumerate() {
            let glyph = FONT[c.to_digit(10).unwrap_or(10) as usize];
            let left = x + i as i64 * 6 * DOT;
            for dot in 0..35 * DOT * DOT {
                let (col, row) = (dot % (5 * DOT), dot / (5 * DOT));
                if glyph[(row / DOT) as usize] >> (4 - col / DOT) & 1 == 1 {
                    self.blend(left + col, y + row, 1.0);
                }
            }
        }
    }

    /// Draws a tag from a `frame` message, whose corners are in the whole sensor's pixels.
    fn outline(&mut self, tag: &Value, strip_y: f64) {
        let corner = |i: usize| {
            let c = &tag["c"][i];
            Some([c[0].as_f64()?, c[1].as_f64()? - strip_y])
        };
        let Some(c) = [corner(0), corner(1), corner(2), corner(3)]
            .into_iter()
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        for i in 0..4 {
            self.line(c[i], c[(i + 1) % 4]);
        }
        let least = |i: usize| c.iter().map(|c| c[i]).fold(f64::INFINITY, f64::min) as i64;
        let above = least(1) - 7 * DOT - 6;
        self.label(&format!("#{}", tag["id"]), least(0), above.max(2));
    }

    fn jpeg(&self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let (w, h) = (self.width as u16, self.height as u16);
        jpeg_encoder::Encoder::new(&mut out, 75)
            .encode(&self.rgb, w, h, jpeg_encoder::ColorType::Rgb)
            .ok()?;
        Some(out)
    }
}

/// How busy each CPU core was over the last second, in percent.
#[derive(Clone, Default)]
pub struct Cpu(Arc<Mutex<Vec<f64>>>);

impl Cpu {
    pub fn watch() -> Self {
        let cpu = Self::default();
        let to = cpu.clone();
        std::thread::spawn(move || {
            let read = || std::fs::read_to_string("/proc/stat").unwrap_or_default();
            let mut before = core_times(&read());
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = core_times(&read());
                let busy = now.iter().zip(&before).map(|(n, b)| {
                    let share = (n.1 - b.1) / (n.0 - b.0).max(1.0);
                    (1000.0 * (1.0 - share)).round() / 10.0
                });
                *to.0.lock().unwrap_or_else(|e| e.into_inner()) = busy.collect();
                before = now;
            }
        });
        cpu
    }

    pub fn cores(&self) -> Vec<f64> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Total and idle time of each core.
fn core_times(stat: &str) -> Vec<(f64, f64)> {
    let core = |line: &str| {
        let rest = line.strip_prefix("cpu")?;
        rest.starts_with(|c: char| c.is_ascii_digit())
            .then_some(())?;
        let times: Vec<f64> = rest
            .split_whitespace()
            .skip(1)
            .filter_map(|v| v.parse().ok())
            .collect();
        Some((times.iter().sum(), times.get(3)? + times.get(4)?))
    };
    stat.lines().filter_map(core).collect()
}

/// Memory and disk, in bytes.
pub fn capacity() -> Value {
    let memory = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let amount = |name: &str| {
        let line = memory.lines().find_map(|l| l.strip_prefix(name))?;
        let kb: u64 = line.split_whitespace().next()?.parse().ok()?;
        Some(kb * 1024)
    };
    let home = std::env::home_dir().unwrap_or_else(|| "/".into());
    let path = std::ffi::CString::new(home.into_os_string().into_encoded_bytes());
    let disk = path.ok().and_then(|p| {
        // SAFETY: `p` is a C string, and statvfs fills in `v`, which is only used if it did.
        unsafe {
            let mut v: libc::statvfs = std::mem::zeroed();
            (libc::statvfs(p.as_ptr(), &mut v) == 0).then_some(v)
        }
    });
    #[allow(clippy::unnecessary_cast)] // the types differ between systems
    let bytes =
        |blocks: fn(&libc::statvfs) -> u64| disk.as_ref().map(|v| blocks(v) * v.f_frsize as u64);
    json!({
        "mem_total": amount("MemTotal:"), "mem_available": amount("MemAvailable:"),
        "disk_free": bytes(|v| v.f_bavail), "disk_total": bytes(|v| v.f_blocks),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_what_the_pipeline_said() {
        let live = Live::default();
        assert!(live.snapshot().status.is_none());
        live.add(json!({"type": "frame", "seq": 7}));
        for state in 0..TIMELINE + 5 {
            live.add(json!({"type": "status", "state": state}));
        }
        let s = live.snapshot();
        assert_eq!(s.status.unwrap()["state"], TIMELINE + 4);
        assert_eq!(s.frame.unwrap()["seq"], 7);
        assert_eq!((s.timeline.len(), &s.timeline[0]), (TIMELINE, &json!(5)));
        live.add(json!({"type": "stopped"}));
        let s = live.snapshot();
        assert!(s.status.is_none() && s.frame.is_none());
    }

    #[test]
    fn draws_tags() {
        let mut p = Picture::new(&[10; 100 * 60], 100);
        let tag = json!({"id": 12, "c": [[20, 130], [60, 130], [60, 150], [20, 150]]});
        p.outline(&tag, 100.0);
        let at = |x: usize, y: usize| p.rgb[(y * 100 + x) * 3..][..3].to_vec();
        assert_eq!(at(40, 30), COLOR);
        assert_eq!(at(60, 40), COLOR);
        assert_eq!(at(40, 40), [10; 3], "inside stays as it was");
        assert!((20..60).any(|x| at(x, 15) == COLOR), "the label above it");
        let jpeg = p.jpeg().unwrap();
        assert_eq!(
            (&jpeg[..2], &jpeg[jpeg.len() - 2..]),
            (&[0xff, 0xd8][..], &[0xff, 0xd9][..])
        );
        // Partly or wholly outside, or not a tag at all
        p.outline(
            &json!({"id": 5, "c": [[-50, 0], [500, 90], [1e9, 1e9], [-9, 900]]}),
            0.0,
        );
        p.outline(&json!({"id": 5, "c": [[1, 2]]}), 0.0);
    }

    #[test]
    fn core_use() {
        let stat = "cpu  9 9 9 9 9\ncpu0 10 0 10 70 10 0 0\ncpu1 1 1 1 1 1 0 0\nintr 5\n";
        assert_eq!(core_times(stat), [(100.0, 80.0), (5.0, 2.0)]);
        assert!(capacity()["disk_total"].as_u64() > Some(0));
        assert!(capacity()["mem_total"].as_u64() > Some(0));
    }
}
