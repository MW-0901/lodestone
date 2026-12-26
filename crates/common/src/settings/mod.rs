//! Persistent settings: the schema, and loading, checking and saving values.
//!
//! Saved values live in a JSON file holding only the settings that differ from
//! default: `$LODESTONE_SETTINGS`, else `~/.config/lodestone/settings.json`. The
//! camera program re-applies live settings when the file changes; restart settings
//! take effect the next time it starts.

mod schema;

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

use crate::field;
use crate::pycompat::{float_repr, is_space, json_dumps, repr, to_float, to_int, to_str};
use crate::sha1;

pub use schema::{Apply, Kind, Scope, Setting, Settings, schema, setting};

const DEFAULT_PATH: &str = "~/.config/lodestone/settings.json";
const DEFAULT_LAYOUT_DIR: &str = "~/.config/lodestone/layouts";
const MAX_STR_CHARS: usize = 200;

/// Why a value was refused; displays as the message the web UI shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingError {
    Unknown,
    Invalid(String),
}

impl fmt::Display for SettingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => f.write_str("unknown setting"),
            Self::Invalid(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SettingError {}

impl Settings {
    /// Fingerprint of the restart-only settings. The pipeline reports the one it
    /// started with, so the UI can tell when a restart is needed. The Python and Rust
    /// programs compare theirs with each other, so they must agree.
    pub fn restart_hash(&self) -> String {
        let restart: Map<String, Value> = schema()
            .iter()
            .filter(|s| s.apply == Apply::Restart)
            .filter_map(|s| Some((s.key.to_string(), self.get(s.key)?)))
            .collect();
        let mut hash = sha1::hex(json_dumps(&Value::Object(restart), false).as_bytes());
        hash.truncate(12);
        hash
    }

    /// The settings that differ between `self` and `other`, in schema order.
    pub fn changed_keys(&self, other: &Settings) -> Vec<&'static str> {
        schema()
            .iter()
            .map(|s| s.key)
            .filter(|k| self.get(k) != other.get(k))
            .collect()
    }

    fn non_default(&self) -> Value {
        let defaults = Settings::default();
        let changed = self.changed_keys(&defaults).into_iter();
        Value::Object(
            changed
                .filter_map(|k| Some((k.to_string(), self.get(k)?)))
                .collect(),
        )
    }
}

/// As a JSON object with every setting, in schema order.
impl Serialize for Settings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(schema().len()))?;
        for s in schema() {
            map.serialize_entry(s.key, &self.get(s.key))?;
        }
        map.end()
    }
}

/// The body of `GET /api/settings`.
#[derive(Clone, Debug, Serialize)]
pub struct SettingsPayload {
    pub schema: Vec<Setting>,
    pub values: Settings,
    pub defaults: Settings,
    pub path: String,
    pub restart_hash: String,
}

/// The settings file, and the folders of imported field layouts that go with it.
#[derive(Clone, Debug)]
pub struct SettingsStore {
    path: PathBuf,
    layout_dirs: Vec<PathBuf>,
}

impl SettingsStore {
    /// The file named by `$LODESTONE_SETTINGS`, else the default one.
    pub fn from_env() -> Self {
        let path = std::env::var_os("LODESTONE_SETTINGS").unwrap_or_else(|| DEFAULT_PATH.into());
        Self::new(expand_user(Path::new(&path)))
    }

    /// Layouts are looked up in layouts/ next to the settings file (versioned with it),
    /// then in the original `~/.config/lodestone/layouts`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut dirs = vec![absolute(&parent(&path).join("layouts"))];
        let original = absolute(&expand_user(Path::new(DEFAULT_LAYOUT_DIR)));
        if original != dirs[0] {
            dirs.push(original);
        }
        Self {
            path,
            layout_dirs: dirs,
        }
    }

    /// Look up imported layouts in these folders instead.
    pub fn with_layout_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.layout_dirs = dirs;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Folders of imported field layouts; the first is where imports go.
    pub fn layout_dirs(&self) -> &[PathBuf] {
        &self.layout_dirs
    }

    /// Defaults merged with the file. A missing or unreadable file gives defaults;
    /// unknown or invalid entries are ignored.
    pub fn load(&self) -> Settings {
        let mut settings = Settings::default();
        let saved = fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(Value::Object(mut saved)) = saved {
            upgrade(&mut saved, &serde_json::Map::new());
            for (k, v) in &saved {
                let _ = self.set(&mut settings, k, v);
            }
        }
        settings
    }

    /// Write the settings that differ from default. Atomic, and on disk when this
    /// returns: robots lose power abruptly.
    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        let mut text = json_dumps(&settings.non_default(), true);
        text.push('\n');
        let dir = parent(&self.path);
        fs::create_dir_all(dir)?;
        let (tmp, mut file) = create_temp(dir)?;
        let written = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&tmp, &self.path));
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        #[cfg(unix)]
        File::open(dir)?.sync_all()?; // makes the rename itself durable
        Ok(())
    }

    /// Check `v` and store it in `settings`, which is unchanged on error.
    pub fn set(&self, settings: &mut Settings, key: &str, v: &Value) -> Result<(), SettingError> {
        let v = self.validate(key, v)?;
        if settings.set_validated(key, v) {
            Ok(())
        } else {
            Err(SettingError::Unknown)
        }
    }

    /// The value coerced to the setting's type.
    pub fn validate(&self, key: &str, v: &Value) -> Result<Value, SettingError> {
        let s = setting(key).ok_or(SettingError::Unknown)?;
        let invalid =
            |shown: String| SettingError::Invalid(format!("{}: invalid value {shown}", s.label));
        let out_of_range = |shown: String| {
            let limit = |l: &Option<Value>| l.as_ref().map_or("None".into(), to_str);
            let (min, max) = (limit(&s.min), limit(&s.max));
            SettingError::Invalid(format!("{}: {shown} is outside {min}..{max}", s.label))
        };
        let in_range = |v: f64| {
            let limit = |l: &Option<Value>| l.as_ref().and_then(Value::as_f64);
            limit(&s.min).is_none_or(|min| v >= min) && limit(&s.max).is_none_or(|max| v <= max)
        };
        match s.kind {
            Kind::Float => {
                let f = to_float(v).ok_or_else(|| invalid(repr(v)))?;
                if !f.is_finite() {
                    return Err(invalid(float_repr(f)));
                }
                if !in_range(f) {
                    return Err(out_of_range(float_repr(f)));
                }
                Ok(Value::from(f))
            }
            Kind::Int => {
                let fractional = v.is_f64() && v.as_f64().is_some_and(|f| f.fract() != 0.0);
                let n = to_int(v)
                    .filter(|_| !fractional)
                    .ok_or_else(|| invalid(repr(v)))?;
                match (i64::try_from(n), v.as_f64()) {
                    (Ok(i), _) if in_range(n as f64) => Ok(Value::from(i)),
                    (_, Some(f)) if v.is_f64() => Err(out_of_range(format!("{f:.0}"))),
                    _ => Err(out_of_range(n.to_string())),
                }
            }
            Kind::Bool if v.is_boolean() => Ok(v.clone()),
            Kind::Bool => Err(invalid(repr(v))),
            Kind::Str => {
                let text = Value::from(to_str(v).trim_matches(is_space));
                if to_str(&text).chars().count() > MAX_STR_CHARS {
                    return Err(invalid(repr(&text)));
                }
                Ok(text)
            }
            Kind::IntList => {
                let list = int_list(v).map_err(|v| invalid(repr(&v)))?;
                let in_sensor = list.iter().all(|y| (0..=500).contains(y));
                if key == "sweep_positions" && (list.is_empty() || !in_sensor) {
                    return Err(SettingError::Invalid(
                        "Sweep positions must be 0..500".into(),
                    ));
                }
                Ok(Value::from(list))
            }
            Kind::Choice if key == "field_layout" => {
                let name = to_str(v);
                let name = name.rsplit('/').next().unwrap_or_default();
                if !field::is_layout_name(name, &self.layout_dirs) {
                    return Err(invalid(repr(&name.into())));
                }
                Ok(Value::from(name))
            }
            Kind::Choice => {
                // Numbers arrive as strings from forms
                let choices = s.choices.iter().flatten();
                let mut found = choices.filter(|c| same_number(c, v) || to_str(c) == to_str(v));
                found.next().cloned().ok_or_else(|| invalid(repr(v)))
            }
        }
    }

    /// What `GET /api/settings` returns: the schema (with the layouts that exist now as
    /// the choices for `field_layout`) and the saved values.
    pub fn payload(&self) -> SettingsPayload {
        let values = self.load();
        let layouts: Vec<Value> = field::available_layouts(&self.layout_dirs)
            .into_iter()
            .map(Value::from)
            .collect();
        let mut schema = schema().to_vec();
        if let Some(s) = schema.iter_mut().find(|s| s.key == "field_layout") {
            s.choices = Some(layouts);
        }
        SettingsPayload {
            schema,
            restart_hash: values.restart_hash(),
            values,
            defaults: Settings::default(),
            path: self.path.to_string_lossy().into_owned(),
        }
    }
}

/// Turns settings of older versions into today's. `shared` has the frame's size if `values`
/// doesn't.
///
/// Up to 0.5.0-rc.2, the mount was measured from the robot's center.
pub fn upgrade(
    values: &mut serde_json::Map<String, Value>,
    shared: &serde_json::Map<String, Value>,
) {
    for (old, new, size, sign) in [
        ("mount_forward", "mount_from_front", "robot_length_m", -1.0),
        ("mount_right", "mount_from_left", "robot_width_m", 1.0),
    ] {
        let Some(from_center) = values.get(old).and_then(to_float).filter(|v| v.is_finite()) else {
            continue;
        };
        let known = values.get(size).or(shared.get(size)).and_then(to_float);
        let usual = || setting(size).and_then(|s| s.default.as_f64());
        let half = known.or_else(usual).unwrap_or_default() / 2.0;
        let from_edge = ((half + sign * from_center) * 1e9).round() / 1e9;
        values.remove(old);
        values.entry(new).or_insert_with(|| from_edge.into());
    }
}

/// Sorted and without duplicates. Accepts a list, or text with commas or spaces
/// between the numbers. The error is the value to show.
fn int_list(v: &Value) -> Result<Vec<i64>, Value> {
    let v = match v {
        Value::String(s) => Value::from_iter(
            s.split(|c| c == ',' || is_space(c))
                .filter(|x| !x.is_empty()),
        ),
        Value::Object(m) => Value::from_iter(m.keys().cloned()),
        _ => v.clone(),
    };
    let ints = v.as_array().and_then(|items| {
        items
            .iter()
            .map(|x| i64::try_from(to_int(x)?).ok())
            .collect::<Option<Vec<i64>>>()
    });
    let mut ints = ints.ok_or(v)?;
    ints.sort_unstable();
    ints.dedup();
    Ok(ints)
}

fn same_number(a: &Value, b: &Value) -> bool {
    !a.is_string() && !b.is_string() && a.as_f64().is_some() && a.as_f64() == to_float(b)
}

/// `~` and `~/...` with the home directory filled in; other paths unchanged.
pub fn expand_user(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), std::env::home_dir()) {
        (Ok(rest), Some(home)) if rest.as_os_str().is_empty() => home,
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_path_buf(),
    }
}

fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

/// Absolute, with `.` and `..` removed textually, so equal folders compare equal.
fn absolute(path: &Path) -> PathBuf {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for c in full.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// A new file in `dir`, readable only by its owner.
fn create_temp(dir: &Path) -> io::Result<(PathBuf, File)> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".settings.{}-{n}", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {} // left by a crash
            Err(e) => return Err(e),
        }
    }
}
