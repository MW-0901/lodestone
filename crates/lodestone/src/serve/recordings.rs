//! Recorded runs in the data folder: `sessions/<id>/`, with a `meta.json` and `summary.json`.
use crate::record::{report, size};
use serde_json::{Value, json};
use std::fs;
use std::io;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Session {
    pub id: String,
    pub folder: PathBuf,
    meta: Value,
    summary: Value,
}

impl Session {
    fn open(folder: PathBuf) -> Option<Self> {
        let id = folder.file_name()?.to_str()?.to_string();
        let read = |name: &str| {
            let text = fs::read(folder.join(name)).ok()?;
            serde_json::from_slice(&text).ok()
        };
        Some(Self {
            id,
            meta: read("meta.json").unwrap_or_default(),
            summary: read("summary.json").unwrap_or_default(),
            folder,
        })
    }

    /// Still being recorded.
    pub fn live(&self) -> bool {
        let pid = self.meta["pid"].as_u64();
        self.summary["end_reason"].is_null()
            && pid.is_some_and(|p| Path::new(&format!("/proc/{p}")).exists())
    }

    pub fn info(&self) -> Value {
        let (m, s) = (&self.meta, &self.summary);
        let or = |v: &Value, instead: Value| if v.is_null() { instead } else { v.clone() };
        json!({
            "id": self.id, "bytes": size(&self.folder), "live": self.live(),
            "started": m["started_wall"], "code": m["code_hash"], "camera": m["args"]["camera"],
            "duration_s": s["duration_s"], "frames": s["frames"], "published": s["published"],
            "matches": or(&s["matches"], json!([])), "end": s["end_reason"],
            "errors": or(&s["events"]["error"], json!(0)),
        })
    }

    /// Takes a while for a long run, and memory, so there's only one at a time.
    pub fn report(&self) -> Result<String, String> {
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        report::report(&self.folder, &report::Window::default())
    }

    pub fn write_tar(&self, to: &mut TcpStream) -> io::Result<()> {
        let mut tar = tar::Builder::new(io::BufWriter::new(to));
        tar.follow_symlinks(false);
        tar.append_dir_all(&self.id, &self.folder)?;
        tar.into_inner()?.into_inner()?;
        Ok(())
    }
}

/// Newest first.
pub fn all(data: &Path) -> Vec<Session> {
    let folders = fs::read_dir(data.join("sessions")).into_iter().flatten();
    let mut all: Vec<_> = folders
        .flatten()
        .filter(|f| f.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|f| Session::open(f.path()))
        .collect();
    all.sort_unstable_by(|a, b| b.id.cmp(&a.id));
    all
}

pub fn find(data: &Path, id: &str) -> Option<Session> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    if id.is_empty() || id.starts_with('.') || !id.bytes().all(plain) {
        return None;
    }
    let folder = data.join("sessions").join(id);
    // A link would lead out of the data folder
    let real = folder.symlink_metadata().is_ok_and(|m| m.is_dir());
    real.then(|| Session::open(folder))?
}
