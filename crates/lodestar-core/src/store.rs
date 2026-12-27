//! What Lodestar remembers on this computer: its key, the devices, and bench results.
use crate::Result;
use crate::bench::Run;
use crate::config::Copy;
use crate::device::Device;
use lodestone_common::config_folder::check_camera_name;
use russh::keys::ssh_key::{LineEnding, private::Ed25519Keypair};
use russh::keys::{PrivateKey, load_secret_key};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

pub struct Store {
    dir: PathBuf,
    /// Held while the device list changes: cameras are asked for their names at the same time.
    changing: Mutex<()>,
}

/// How Lodestar updates itself.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Updates {
    pub automatic: bool,
    /// What went wrong when it closed last time.
    pub failed: Option<String>,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            automatic: true,
            failed: None,
        }
    }
}

fn io<T>(what: &str, r: std::io::Result<T>) -> Result<T> {
    r.map_err(|e| format!("Can't {what}: {e}"))
}

impl Store {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        io("create Lodestar's folder", fs::create_dir_all(&dir))?;
        Ok(Self {
            dir,
            changing: Mutex::new(()),
        })
    }

    /// Where images for flashing are kept.
    pub fn images(&self) -> PathBuf {
        self.dir.join("images")
    }

    /// Where 3D models of fields are kept.
    pub fn fields(&self) -> PathBuf {
        self.dir.join("fields")
    }

    /// Lodestar's own key, made the first time it's needed.
    pub fn key(&self) -> Result<PrivateKey> {
        let path = self.dir.join("id_ed25519");
        if path.exists() {
            return load_key(&path);
        }
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("Can't make a key: {e}"))?;
        let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
        key.set_comment("lodestar");
        let pem = key.to_openssh(LineEnding::LF);
        let pem = pem.map_err(|e| format!("Can't make a key: {e}"))?;
        let mut o = fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        io(
            "save the key",
            o.open(&path).and_then(|mut f| f.write_all(pem.as_bytes())),
        )?;
        Ok(key)
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        match fs::read(self.dir.join("devices.json")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("Can't read the device list: {e}")),
            Ok(b) => serde_json::from_slice(&b)
                .map_err(|e| format!("The device list is damaged ({e}): {}", self.dir.display())),
        }
    }

    pub fn device(&self, name: &str) -> Result<Device> {
        let found = self.devices()?.into_iter().find(|d| d.name == name);
        found.ok_or_else(|| format!("There's no device called {name}."))
    }

    fn save_devices(&self, all: &[Device]) -> Result<()> {
        let text = serde_json::to_vec_pretty(all).map_err(|e| e.to_string())?;
        let tmp = self.dir.join("devices.json.new");
        io("save the device list", fs::write(&tmp, text))?;
        io(
            "save the device list",
            fs::rename(tmp, self.dir.join("devices.json")),
        )
    }

    fn change(&self) -> MutexGuard<'_, ()> {
        self.changing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers what a camera calls itself, for when it isn't connected.
    pub fn set_camera(&self, name: &str, camera: Option<&str>) -> Result<()> {
        let _changing = self.change();
        let mut all = self.devices()?;
        match all.iter_mut().find(|d| d.name == name) {
            Some(d) if d.camera.as_deref() != camera => d.camera = camera.map(Into::into),
            _ => return Ok(()),
        }
        self.save_devices(&all)
    }

    pub fn add_device(&self, d: Device) -> Result<()> {
        let _changing = self.change();
        let mut all = self.devices()?;
        if all.iter().any(|x| x.name == d.name) {
            return Err(format!("You already added {}.", d.name));
        }
        all.push(d);
        self.save_devices(&all)
    }

    /// Forgets the device. Nothing on the device itself changes.
    pub fn remove_device(&self, name: &str) -> Result<()> {
        let _changing = self.change();
        let mut all = self.devices()?;
        all.retain(|d| d.name != name);
        self.save_devices(&all)
    }

    pub fn updates(&self) -> Updates {
        let text = fs::read(self.dir.join("updates.json")).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    pub fn set_updates(&self, updates: &Updates) -> Result<()> {
        let text = serde_json::to_vec_pretty(updates).map_err(|e| e.to_string())?;
        let new = self.dir.join("updates.json.new");
        let done =
            fs::write(&new, text).and_then(|()| fs::rename(new, self.dir.join("updates.json")));
        io("save how Lodestar updates", done)
    }

    /// The repository that has the settings of all cameras.
    pub fn repository(&self) -> Result<Option<PathBuf>> {
        match fs::read_to_string(self.dir.join("repository")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            path => Ok(Some(io("read which repository to use", path)?.into())),
        }
    }

    pub fn set_repository(&self, path: Option<&Path>) -> Result<()> {
        let file = self.dir.join("repository");
        let done = match path {
            Some(path) => {
                let path = path.to_str().ok_or("That folder's name can't be saved.")?;
                fs::write(file, path)
            }
            None if !file.exists() => Ok(()),
            None => fs::remove_file(file),
        };
        io("save which repository to use", done)
    }

    fn copy_path(&self, camera: &str) -> Result<PathBuf> {
        check_camera_name(camera).map_err(|e| format!("Can't keep a copy: {e}."))?;
        Ok(self.dir.join("copies").join(format!("{camera}.json")))
    }

    /// Keeps what a camera on a branch has, in case the camera breaks.
    pub fn keep_copy(&self, copy: &Copy) -> Result<()> {
        let path = self.copy_path(&copy.report.name)?;
        if self.copy(&copy.report.name)?.is_some_and(|c| c.same(copy)) {
            return Ok(());
        }
        let text = serde_json::to_vec_pretty(copy).map_err(|e| e.to_string())?;
        let write = || {
            fs::create_dir_all(self.dir.join("copies"))?;
            let new = path.with_extension("new");
            fs::write(&new, text)?;
            fs::rename(new, &path)
        };
        io("keep a copy of a camera's settings", write())
    }

    /// Every copy there is, by the name of its camera.
    pub fn copies(&self) -> Result<Vec<Copy>> {
        let files = match fs::read_dir(self.dir.join("copies")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            files => io("read the copies of cameras' settings", files)?,
        };
        let mut paths: Vec<_> = files.flatten().map(|f| f.path()).collect();
        paths.sort();
        let json = paths
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == "json"));
        let texts = json.filter_map(|p| fs::read(p).ok());
        let mut copies: Vec<Copy> = texts
            .filter_map(|t| serde_json::from_slice(&t).ok())
            .collect();
        copies.iter_mut().for_each(|c| c.report.upgrade());
        Ok(copies)
    }

    pub fn copy(&self, camera: &str) -> Result<Option<Copy>> {
        let text = fs::read(self.copy_path(camera)?).ok();
        let mut copy: Option<Copy> = text.and_then(|t| serde_json::from_slice(&t).ok());
        if let Some(copy) = &mut copy {
            copy.report.upgrade();
        }
        Ok(copy)
    }

    pub fn add_run(&self, run: &Run) -> Result<()> {
        let mut line = serde_json::to_vec(run).map_err(|e| e.to_string())?;
        line.push(b'\n');
        let path = self.dir.join("results.jsonl");
        let f = fs::OpenOptions::new().append(true).create(true).open(path);
        io("save the result", f.and_then(|mut f| f.write_all(&line)))
    }

    /// Every saved run, newest first. A half-written line is skipped.
    pub fn runs(&self) -> Result<Vec<Run>> {
        let text = match fs::read_to_string(self.dir.join("results.jsonl")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            r => io("read the results", r)?,
        };
        let runs = text.lines().filter_map(|l| serde_json::from_str(l).ok());
        let mut runs: Vec<Run> = runs.collect();
        runs.reverse();
        Ok(runs)
    }
}

pub fn load_key(path: &Path) -> Result<PrivateKey> {
    if !path.exists() {
        return Err(format!("There's no key file at {}.", path.display()));
    }
    load_secret_key(path, None).map_err(|e| format!("Can't use the key {}: {e}.", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> Store {
        let d = std::env::temp_dir().join(format!("lodestar-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        Store::open(d).unwrap()
    }

    #[test]
    fn key_is_made_once_and_private() {
        let s = temp("key");
        let a = s.key().unwrap();
        assert_eq!(a.public_key(), s.key().unwrap().public_key());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = fs::metadata(s.dir.join("id_ed25519"))
                .unwrap()
                .permissions();
            assert_eq!(m.mode() & 0o777, 0o600);
        }
        fs::remove_dir_all(&s.dir).unwrap();
    }

    #[test]
    fn updates_by_itself_unless_told_not_to() {
        let s = temp("updates");
        assert!(s.updates().automatic);
        let off = Updates {
            automatic: false,
            failed: Some("x".into()),
        };
        s.set_updates(&off).unwrap();
        assert_eq!(s.updates(), off);
        fs::write(s.dir.join("updates.json"), "{\"auto").unwrap();
        assert_eq!(s.updates(), Updates::default());
        fs::remove_dir_all(&s.dir).unwrap();
    }

    #[test]
    fn devices_and_runs_round_trip() {
        let s = temp("dev");
        assert!(s.devices().unwrap().is_empty() && s.runs().unwrap().is_empty());
        let d = |n: &str| Device {
            name: n.into(),
            camera: None,
            host: "h".into(),
            port: 22,
            user: "u".into(),
            host_key: "k".into(),
            key_path: None,
        };
        s.add_device(d("a")).unwrap();
        s.add_device(d("b")).unwrap();
        assert!(s.add_device(d("a")).is_err());
        s.set_camera("b", Some("front")).unwrap();
        s.set_camera("gone", Some("front")).unwrap();
        assert_eq!(s.device("b").unwrap().title(), "front");
        assert_eq!(s.device("a").unwrap().title(), "h");
        s.remove_device("a").unwrap();
        assert_eq!(s.devices().unwrap().len(), 1);
        for t in ["health", "capture"] {
            let run = Run {
                test: t.into(),
                ..Default::default()
            };
            s.add_run(&run).unwrap();
        }
        let f = fs::OpenOptions::new()
            .append(true)
            .open(s.dir.join("results.jsonl"));
        f.unwrap().write_all(b"{\"test\":\"cut o").unwrap();
        assert_eq!(s.runs().unwrap().len(), 2);
        assert_eq!(s.runs().unwrap()[0].test, "capture");
        fs::remove_dir_all(&s.dir).unwrap();
    }
}
