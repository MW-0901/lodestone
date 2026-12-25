//! `web.log` (what was changed, and by whom) and `pipeline.log`, in the data folder.
use lodestone_common::settings::{SettingsStore, expand_user};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

const MAX_BYTES: u64 = 5_000_000;
const KEEP: usize = 3;

pub struct Logs {
    store: SettingsStore,
    writing: Mutex<()>,
}

impl Logs {
    pub fn new(store: SettingsStore) -> Self {
        Self {
            store,
            writing: Mutex::new(()),
        }
    }

    pub fn folder(&self) -> PathBuf {
        expand_user(Path::new(&self.store.load().data_dir))
    }

    /// One line in `web.log`.
    pub fn note(&self, what: &str) {
        self.add("web.log", &format!("{} {what}", local_time()));
    }

    /// One line in a log. Logging is never worth failing for.
    pub fn add(&self, file: &str, line: &str) {
        let _one = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let _ = append(&self.folder().join(file), line);
    }
}

fn append(path: &Path, line: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    if path.metadata().is_ok_and(|m| m.len() > MAX_BYTES) {
        let old = |n: usize| {
            let mut name = path.as_os_str().to_owned();
            name.push(format!(".{n}"));
            PathBuf::from(name)
        };
        for n in (1..KEEP).rev() {
            let _ = fs::rename(old(n), old(n + 1));
        }
        fs::rename(path, old(1))?;
    }
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    file.write_all(format!("{line}\n").as_bytes())
}

/// Like "2026-12-24 18:03:59".
pub fn local_time() -> String {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.map_or(0, |d| d.as_secs()) as libc::time_t;
    // SAFETY: both point to valid values, and localtime_r only writes to `t`.
    let t = unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut t);
        t
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_logs_are_put_aside() {
        let dir = std::env::temp_dir().join(format!("lodestone-logs-{}", std::process::id()));
        let path = dir.join("sub/web.log");
        append(&path, "first").unwrap();
        append(&path, "second").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "first\nsecond\n");
        for _ in 0..5 {
            fs::write(&path, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
            append(&path, "new").unwrap();
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(
            fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1 + KEEP
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
