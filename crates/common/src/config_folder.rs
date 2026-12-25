//! The `lodestone-config` folder: the settings of all cameras, as files in a git repository.
//! `docs/config-sync.md` describes it.
//!
//! The folder is read from a set of files rather than from the disk, because Lodestar reads it
//! from a git commit. It's always checked whole: one mistake anywhere, and none of it is used.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::field::{has_layout_type, layout_info, shipped_layout};
use crate::pycompat::{json_dumps, to_str};
use crate::settings::{Scope, Settings, SettingsStore, schema, setting, upgrade};
use crate::sha1;

pub const FOLDER: &str = "lodestone-config";
/// The newest `format` this program can read.
pub const FORMAT: u64 = 2;
/// Goes with the values of settings: a fingerprint of the field layout's file, or null if the
/// layout is the one built into Lodestone. So a changed file counts as a change.
pub const LAYOUT_FILE: &str = "field_layout_file";

const HEAD: &str = "lodestone.json";
const SHARED: &str = "shared.json";

/// Settings by name.
pub type Values = Map<String, Value>;
/// Contents by path in the folder, like `cameras/front.json`.
pub type Files = BTreeMap<String, Vec<u8>>;

/// A mistake in the folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub file: String,
    pub setting: Option<String>,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.file)?;
        if let Some(setting) = &self.setting {
            write!(f, "{setting}: ")?;
        }
        f.write_str(&self.message)
    }
}

/// What was measured on one camera's lens.
#[derive(Clone, Debug, PartialEq)]
pub struct Lens {
    /// The hardware it was measured on, as in [`hardware_id`].
    pub measured_on: String,
    pub values: Values,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Camera {
    /// Its own settings, and the shared ones it has another value for.
    pub settings: Values,
    pub lens: Option<Lens>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConfigFolder {
    pub shared: Values,
    pub cameras: BTreeMap<String, Camera>,
    /// Imported field layouts: text by file name.
    pub layouts: BTreeMap<String, String>,
}

/// A camera to make the first folder from.
#[derive(Clone, Debug)]
pub struct Existing {
    pub name: String,
    pub hardware: String,
    pub values: Values,
    /// Text of its field layout, if that's an imported one.
    pub layout: Option<String>,
}

/// The name of a camera is also the name of its file.
pub fn check_camera_name(name: &str) -> Result<(), String> {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    if (1..=40).contains(&name.len()) && name.bytes().all(plain) {
        Ok(())
    } else {
        Err(format!(
            "'{name}' can't be a camera's name: use 1 to 40 lowercase letters, digits and dashes"
        ))
    }
}

/// Tells one camera's hardware from another's without giving its serial number away.
pub fn hardware_id(serial: &str) -> String {
    let mut id = sha1::hex(format!("lodestone hardware {}", serial.trim()).as_bytes());
    id.truncate(8);
    id
}

/// The value of [`LAYOUT_FILE`] for a layout.
pub fn layout_fingerprint(name: &str, text: Option<&str>) -> Value {
    match text {
        Some(text) if shipped_layout(name) != Some(text) => sha1::hex(text.as_bytes()).into(),
        _ => Value::Null,
    }
}

/// What a camera has now: every setting that can be in a repository, and [`LAYOUT_FILE`].
pub fn values_of(store: &SettingsStore, settings: &Settings) -> Values {
    let ours = schema().iter().filter(|s| s.scope != Scope::Device);
    let mut values: Values = ours
        .filter_map(|s| Some((s.key.to_string(), settings.get(s.key)?)))
        .collect();
    let name = &settings.field_layout;
    let files = store.layout_dirs().iter().map(|d| d.join(name));
    let text = files.map(fs::read_to_string).find_map(Result::ok);
    let print = layout_fingerprint(name, text.as_deref());
    values.insert(LAYOUT_FILE.into(), print);
    values
}

struct Reader<'a> {
    files: &'a Files,
    layouts: BTreeMap<String, String>,
    checker: SettingsStore,
    problems: Vec<Problem>,
}

impl Reader<'_> {
    fn problem(&mut self, file: &str, setting: Option<&str>, message: impl Into<String>) {
        self.problems.push(Problem {
            file: file.into(),
            setting: setting.map(Into::into),
            message: message.into(),
        });
    }

    /// The entries of a file that holds a JSON object, of which only `known` may be there.
    fn object(&mut self, file: &str, known: &[&str]) -> Option<Values> {
        let Some(text) = self.files.get(file) else {
            self.problem(file, None, "this file is missing");
            return None;
        };
        let entries: Values = match serde_json::from_slice(text) {
            Ok(entries) => entries,
            Err(e) => {
                self.problem(file, None, format!("not a JSON object: {e}"));
                return None;
            }
        };
        for key in entries.keys().filter(|k| !known.contains(&k.as_str())) {
            let known = known.join("\" and \"");
            let message = format!("doesn't belong here: only \"{known}\" can be at the top");
            self.problem(file, Some(key), message);
        }
        Some(entries)
    }

    /// Checks settings of which only those for `scopes` may be there.
    fn values(&mut self, file: &str, values: Option<&Value>, scopes: &[Scope]) -> Values {
        let mut checked = Values::new();
        let values = match values {
            None => return checked,
            Some(Value::Object(values)) => values,
            Some(_) => {
                self.problem(file, None, "the settings must be a JSON object");
                return checked;
            }
        };
        for (key, value) in values {
            let Some(s) = setting(key) else {
                let message = "there's no such setting in this version of Lodestone";
                self.problem(file, Some(key), message);
                continue;
            };
            if !scopes.contains(&s.scope) {
                let message = match (key.as_str(), s.scope) {
                    ("device_name", _) => "the name of the file is the camera's name",
                    (_, Scope::Device) => "stays on the camera, so it can't be in this folder",
                    (_, Scope::Lens) => "belongs in \"lens\" in the camera's file",
                    (_, Scope::Camera) => "belongs in \"settings\" in the camera's file",
                    (_, Scope::Shared) => "belongs in \"settings\"",
                };
                self.problem(file, Some(key), message);
                continue;
            }
            match self.value(key, value) {
                Ok(value) => {
                    checked.insert(key.clone(), value);
                }
                Err(message) => self.problem(file, Some(key), message),
            }
        }
        checked
    }

    fn value(&self, key: &str, value: &Value) -> Result<Value, String> {
        if key == "field_layout" {
            let name = to_str(value);
            if self.layouts.contains_key(&name) || shipped_layout(&name).is_some() {
                return Ok(name.into());
            }
            return Err(format!("there's no usable layouts/{name}"));
        }
        self.checker.validate(key, value).map_err(|e| e.to_string())
    }

    fn camera(&mut self, file: &str, shared: &Values) -> Camera {
        let entries = self.object(file, &["settings", "lens"]);
        let mut entries = entries.unwrap_or_default();
        if let Some(Value::Object(settings)) = entries.get_mut("settings") {
            upgrade(settings, shared);
        }
        let settings = self.values(
            file,
            entries.get("settings"),
            &[Scope::Shared, Scope::Camera],
        );
        let lens = match entries.get("lens").cloned() {
            None | Some(Value::Null) => None,
            Some(Value::Object(mut lens)) => {
                let measured_on = lens.remove("measured_on");
                let measured_on = measured_on.as_ref().and_then(Value::as_str);
                if measured_on.is_none_or(str::is_empty) {
                    let message = "must say which hardware the lens was measured on";
                    self.problem(file, Some("measured_on"), message);
                }
                // The rest of a lens can be left out, but these make no sense alone
                for key in ["fx", "fy", "cx", "cy"] {
                    if !lens.contains_key(key) {
                        self.problem(file, Some(key), "missing from \"lens\"");
                    }
                }
                Some(Lens {
                    measured_on: measured_on.unwrap_or_default().into(),
                    values: self.values(file, Some(&Value::Object(lens)), &[Scope::Lens]),
                })
            }
            Some(_) => {
                self.problem(file, Some("lens"), "must be a JSON object");
                None
            }
        };
        Camera { settings, lens }
    }
}

/// `{"a": 1}`, sorted, one entry per line.
fn json_text(value: &Value) -> Vec<u8> {
    let mut text = json_dumps(&sorted(value), true);
    text.push('\n');
    text.into_bytes()
}

fn sorted(value: &Value) -> Value {
    let Value::Object(entries) = value else {
        return value.clone();
    };
    let entries: BTreeMap<_, _> = entries.iter().collect();
    let entries = entries.into_iter().map(|(k, v)| (k.clone(), sorted(v)));
    Value::Object(entries.collect())
}

impl ConfigFolder {
    /// Reads and checks the whole folder. Files that aren't part of it are ignored.
    pub fn parse(files: &Files) -> Result<Self, Vec<Problem>> {
        let mut r = Reader {
            files,
            layouts: BTreeMap::new(),
            checker: SettingsStore::new("settings.json").with_layout_dirs(Vec::new()),
            problems: Vec::new(),
        };
        if let Some(head) = r.object(HEAD, &["format"]) {
            match head.get("format").and_then(Value::as_u64) {
                Some(1..=FORMAT) => {}
                // The rest may well look wrong to this version, so don't say it is
                Some(newer) if newer > FORMAT => {
                    let message = format!(
                        "format {newer} is newer than this program knows ({FORMAT}): update it"
                    );
                    r.problem(HEAD, None, message);
                    return Err(r.problems);
                }
                _ => r.problem(HEAD, None, format!("\"format\" must be 1 to {FORMAT}")),
            }
        }
        for (file, text) in files {
            let Some(name) = file.strip_prefix("layouts/") else {
                continue;
            };
            if name.contains('/') || !has_layout_type(name) {
                continue;
            }
            let text = String::from_utf8_lossy(text).into_owned();
            match layout_info(name, &text) {
                Ok(_) => {
                    r.layouts.insert(name.into(), text);
                }
                Err(e) => r.problem(file, None, format!("not a usable field layout: {e}")),
            }
        }
        let shared = r.object(SHARED, &["settings"]).unwrap_or_default();
        let shared = r.values(SHARED, shared.get("settings"), &[Scope::Shared]);
        let mut cameras = BTreeMap::new();
        for file in files.keys() {
            let name = file.strip_prefix("cameras/");
            let Some(name) = name.and_then(|n| n.strip_suffix(".json")) else {
                continue;
            };
            if let Err(message) = check_camera_name(name) {
                r.problem(file, None, message);
            }
            cameras.insert(name.to_string(), r.camera(file, &shared));
        }
        if !r.problems.is_empty() {
            return Err(r.problems);
        }
        Ok(Self {
            shared,
            cameras,
            layouts: r.layouts,
        })
    }

    /// Reads the folder from the disk. `path` can also be the repository it's in.
    pub fn read(path: &Path) -> io::Result<Files> {
        let inside = path.join(FOLDER);
        let path = if inside.is_dir() { &inside } else { path };
        let mut files = Files::new();
        for folder in ["", "cameras", "layouts"] {
            let entries = match fs::read_dir(path.join(folder)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound && !folder.is_empty() => continue,
                entries => entries?,
            };
            for entry in entries {
                let entry = entry?;
                if !entry.path().is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let name = match folder {
                    "" => name,
                    _ => format!("{folder}/{name}"),
                };
                files.insert(name, fs::read(entry.path())?);
            }
        }
        Ok(files)
    }

    /// The folder as files, in the one way that this program writes them.
    pub fn files(&self) -> Files {
        let mut files = Files::new();
        files.insert(HEAD.into(), json_text(&json!({"format": FORMAT})));
        files.insert(SHARED.into(), json_text(&json!({"settings": self.shared})));
        for (name, camera) in &self.cameras {
            let mut entries = json!({"settings": camera.settings});
            if let Some(lens) = &camera.lens {
                let mut values = lens.values.clone();
                values.insert("measured_on".into(), lens.measured_on.clone().into());
                entries["lens"] = Value::Object(values);
            }
            files.insert(format!("cameras/{name}.json"), json_text(&entries));
        }
        for (name, text) in &self.layouts {
            files.insert(format!("layouts/{name}"), text.clone().into_bytes());
        }
        files
    }

    /// What a camera should have: the shared settings with its own on top, its lens if that was
    /// measured on this hardware, and [`LAYOUT_FILE`]. Settings that the folder doesn't mention
    /// aren't there. None if there's no such camera.
    pub fn values_for(&self, name: &str, hardware: &str) -> Option<Values> {
        let camera = self.cameras.get(name)?;
        let mut values = self.shared.clone();
        values.extend(camera.settings.clone());
        if let Some(lens) = camera.lens.as_ref().filter(|l| l.measured_on == hardware) {
            values.extend(lens.values.clone());
        }
        if let Some(Value::String(layout)) = values.get("field_layout") {
            let text = self.layouts.get(layout).map(String::as_str);
            let print = layout_fingerprint(layout, text);
            values.insert(LAYOUT_FILE.into(), print);
        }
        Some(values)
    }

    /// Takes over what a camera has. A shared setting goes in the camera's own file if it's not
    /// what the others have, or in `shared.json` if it's one of `for_all`. `layout` is the text
    /// of its field layout, if that's an imported one.
    pub fn take(
        &mut self,
        name: &str,
        hardware: &str,
        values: &Values,
        for_all: &[String],
        layout: Option<&str>,
    ) -> Result<(), String> {
        check_camera_name(name)?;
        let camera = self.cameras.entry(name.into()).or_default();
        let mut lens = Values::new();
        for (key, value) in values {
            // Newer than this program, or LAYOUT_FILE
            let Some(s) = setting(key) else { continue };
            match s.scope {
                Scope::Device => {}
                Scope::Lens => {
                    lens.insert(key.clone(), value.clone());
                }
                Scope::Camera => {
                    camera.settings.insert(key.clone(), value.clone());
                }
                Scope::Shared if for_all.contains(key) => {
                    self.shared.insert(key.clone(), value.clone());
                    camera.settings.remove(key);
                }
                Scope::Shared if *value == *self.shared.get(key).unwrap_or(&s.default) => {
                    camera.settings.remove(key);
                }
                Scope::Shared => {
                    camera.settings.insert(key.clone(), value.clone());
                }
            }
        }
        if lens.get("intrinsics_calibrated") == Some(&Value::Bool(true)) {
            camera.lens = Some(Lens {
                measured_on: hardware.into(),
                values: lens,
            });
        }
        let used = values.get("field_layout").and_then(Value::as_str);
        match (used, values.get(LAYOUT_FILE), layout) {
            (Some(name), Some(Value::Null), _) => {
                self.layouts.remove(name);
            }
            (Some(name), Some(print), Some(text))
                if layout_fingerprint(name, Some(text)) == *print =>
            {
                self.layouts.insert(name.into(), text.into());
            }
            (Some(name), Some(print), _) => {
                let ours = self.layouts.get(name).map(String::as_str);
                if layout_fingerprint(name, ours) != *print {
                    return Err(format!(
                        "the field layout {name} didn't come with the settings"
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The other cameras that have their own value for one of these shared settings, so they
    /// wouldn't follow a change of it.
    pub fn own_values(&self, keys: &[String], except: &str) -> Vec<(String, String, Value)> {
        let mut own = Vec::new();
        for (name, camera) in self.cameras.iter().filter(|(n, _)| *n != except) {
            for key in keys {
                if let Some(value) = camera.settings.get(key) {
                    own.push((name.clone(), key.clone(), value.clone()));
                }
            }
        }
        own
    }

    /// Makes the first folder: settings that most cameras agree on are shared.
    pub fn from_cameras(cameras: &[Existing]) -> Result<Self, String> {
        let mut folder = Self::default();
        for s in schema().iter().filter(|s| s.scope == Scope::Shared) {
            let all: Vec<_> = cameras.iter().filter_map(|c| c.values.get(s.key)).collect();
            let votes = |v: &Value| all.iter().filter(|a| **a == v).count();
            // The first of the most common, so that the order of the cameras decides a tie
            let most = all.iter().map(|v| votes(v)).max();
            let value = all.iter().find(|v| Some(votes(v)) == most);
            let value = value.map_or(&s.default, |v| *v);
            folder.shared.insert(s.key.into(), value.clone());
        }
        for c in cameras {
            if folder.cameras.contains_key(&c.name) {
                return Err(format!("two cameras are called {}", c.name));
            }
            let print = c.values.get(LAYOUT_FILE);
            let same_name = c.values.get("field_layout").and_then(Value::as_str);
            if let Some(name) = same_name
                && let Some(text) = folder.layouts.get(name)
                && Some(&layout_fingerprint(name, Some(text))) != print
            {
                return Err(format!("{} has another file called {name}", c.name));
            }
            folder.take(&c.name, &c.hardware, &c.values, &[], c.layout.as_deref())?;
        }
        Ok(folder)
    }

    /// Writes out the default of every setting in [`missing`](Self::missing).
    pub fn add_missing(&mut self) {
        for s in schema() {
            let add = |to: &mut Values| {
                to.entry(s.key).or_insert_with(|| s.default.clone());
            };
            match s.scope {
                Scope::Shared => add(&mut self.shared),
                Scope::Camera => self.cameras.values_mut().for_each(|c| add(&mut c.settings)),
                Scope::Lens | Scope::Device => {}
            }
        }
    }

    /// Settings that the folder should have but doesn't, usually because an update of Lodestone
    /// added them. Not a mistake: cameras keep the value they have.
    pub fn missing(&self) -> Vec<Problem> {
        let of = |scope: Scope| schema().iter().filter(move |s| s.scope == scope);
        let missing = |file: String, key: &str| Problem {
            file,
            setting: Some(key.into()),
            message: "isn't set here, so cameras keep the value they have".into(),
        };
        let shared = of(Scope::Shared).filter(|s| !self.shared.contains_key(s.key));
        let mut all: Vec<_> = shared.map(|s| missing(SHARED.into(), s.key)).collect();
        for (name, camera) in &self.cameras {
            let own = of(Scope::Camera).filter(|s| !camera.settings.contains_key(s.key));
            all.extend(own.map(|s| missing(format!("cameras/{name}.json"), s.key)));
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> Files {
        let file = |(name, text): &(&str, &str)| (name.to_string(), text.as_bytes().to_vec());
        list.iter().map(file).collect()
    }

    const LAYOUT: &str = "ID,X,Y,Z,Z-Rotation,X-Rotation\n1,10,20,30,0,0\n";

    fn good() -> Files {
        files(&[
            ("lodestone.json", r#"{"format": 1}"#),
            (
                "shared.json",
                r#"{"settings": {"analog_gain": 32, "field_layout": "event.csv", "team": 1234}}"#,
            ),
            (
                "cameras/front.json",
                r#"{"settings": {"analog_gain": "64", "mount_pitch": 20},
                    "lens": {"measured_on": "abc", "fx": 900, "fy": 901, "cx": 640, "cy": 400}}"#,
            ),
            ("cameras/back.json", "{}"),
            ("cameras/README.md", "notes"),
            ("layouts/event.csv", LAYOUT),
        ])
    }

    /// The problems after changing one file of a good folder.
    fn wrong(file: &str, text: &str) -> Vec<String> {
        let mut files = good();
        files.insert(file.into(), text.as_bytes().to_vec());
        let problems = ConfigFolder::parse(&files).unwrap_err();
        problems.iter().map(Problem::to_string).collect()
    }

    /// Format 1 measured the mount from the robot's center.
    #[test]
    fn reads_mounts_from_the_center() {
        let folder = |shared: &str| {
            ConfigFolder::parse(&files(&[
                ("lodestone.json", r#"{"format": 1}"#),
                ("shared.json", shared),
                (
                    "cameras/front.json",
                    r#"{"settings": {"mount_forward": 0.25, "mount_right": -0.1}}"#,
                ),
            ]))
            .unwrap()
        };
        let usual = &folder("{}").cameras["front"].settings;
        assert_eq!(usual["mount_from_front"], json!(0.0929));
        assert_eq!(usual["mount_from_left"], json!(0.2429));
        assert!(!usual.contains_key("mount_forward"));
        let longer = folder(r#"{"settings": {"robot_length_m": 0.8, "robot_width_m": 0.6}}"#);
        let mount = &longer.cameras["front"].settings;
        assert_eq!(mount["mount_from_front"], json!(0.15));
        assert_eq!(mount["mount_from_left"], json!(0.2));
        // And it's written in the new way
        let again = ConfigFolder::parse(&longer.files()).unwrap();
        assert_eq!(again.cameras["front"].settings, *mount);
    }

    #[test]
    fn puts_a_cameras_settings_together() {
        let folder = ConfigFolder::parse(&good()).unwrap();
        let front = folder.values_for("front", "abc").unwrap();
        assert_eq!(front["analog_gain"], 64);
        assert_eq!(front["team"], "1234");
        assert_eq!(front["mount_pitch"], 20.0);
        assert_eq!(front["fx"], 900.0);
        assert_eq!(front[LAYOUT_FILE], sha1::hex(LAYOUT.as_bytes()));
        // Other hardware doesn't get this lens
        let spare = folder.values_for("front", "def").unwrap();
        assert!(!spare.contains_key("fx") && spare["mount_pitch"] == 20.0);
        assert_eq!(folder.values_for("back", "abc").unwrap()["analog_gain"], 32);
        assert_eq!(folder.values_for("side", "abc"), None);
        let mut full = folder.clone();
        full.add_missing();
        assert!(full.missing().is_empty());
        assert_eq!(full.values_for("front", "abc").unwrap()["analog_gain"], 64);
        let missing: Vec<_> = folder.missing().iter().map(Problem::to_string).collect();
        assert!(missing[0].starts_with("shared.json: exposure_lines: "));
        assert!(!missing.iter().any(|m| m.contains("json: team:")));
        assert!(missing.iter().any(|m| m.contains("back.json: mount_pitch")));
        assert!(
            !missing
                .iter()
                .any(|m| m.contains("front.json: mount_pitch"))
        );
    }

    #[test]
    fn writes_what_it_reads() {
        let folder = ConfigFolder::parse(&good()).unwrap();
        let files = folder.files();
        assert_eq!(ConfigFolder::parse(&files).unwrap(), folder);
        let text = String::from_utf8(files["cameras/front.json"].clone()).unwrap();
        let lines: Vec<_> = text.lines().map(str::trim).collect();
        assert_eq!(
            lines[1..5],
            [
                "\"lens\": {",
                "\"cx\": 640.0,",
                "\"cy\": 400.0,",
                "\"fx\": 900.0,"
            ]
        );
        assert!(text.ends_with("}\n"));
    }

    #[test]
    fn takes_over_what_a_camera_has() {
        let mut folder = ConfigFolder::parse(&good()).unwrap();
        let mut values = folder.values_for("back", "h").unwrap();
        values.insert("analog_gain".into(), json!(100));
        values.insert("exposure_lines".into(), json!(200));
        values.insert("mount_yaw".into(), json!(180.0));
        let all = ["analog_gain".to_string()];
        folder.take("back", "h", &values, &all, None).unwrap();
        assert_eq!(folder.shared["analog_gain"], 100);
        let back = &folder.cameras["back"].settings;
        assert_eq!(
            (back.get("analog_gain"), &back["exposure_lines"]),
            (None, &json!(200))
        );
        assert_eq!(folder.values_for("back", "h").unwrap(), values);
        assert_eq!(
            folder.own_values(&all, "back"),
            [("front".to_string(), "analog_gain".to_string(), json!(64))]
        );
        // Set back to what the others have: no longer its own
        values.insert("exposure_lines".into(), json!(100));
        folder.take("back", "h", &values, &[], None).unwrap();
        assert!(
            !folder.cameras["back"]
                .settings
                .contains_key("exposure_lines")
        );

        values.insert(
            LAYOUT_FILE.into(),
            layout_fingerprint("event.csv", Some("new")),
        );
        assert!(folder.take("back", "h", &values, &[], None).is_err());
        assert!(folder.take("Back", "h", &values, &[], Some("new")).is_err());
        folder.take("back", "h", &values, &[], Some("new")).unwrap();
        assert_eq!(folder.layouts["event.csv"], "new");
    }

    #[test]
    fn makes_the_first_folder() {
        let store = SettingsStore::new("/nowhere/settings.json").with_layout_dirs(Vec::new());
        let camera = |name: &str, gain: i64, pitch: f64| {
            let mut s = Settings::default();
            (s.analog_gain, s.mount_pitch, s.fx) = (gain, pitch, 900.0);
            s.intrinsics_calibrated = gain == 32;
            Existing {
                name: name.into(),
                hardware: format!("h-{name}"),
                values: values_of(&store, &s),
                layout: None,
            }
        };
        let cameras = [
            camera("a", 16, 1.0),
            camera("b", 32, 2.0),
            camera("c", 32, 3.0),
        ];
        let folder = ConfigFolder::from_cameras(&cameras).unwrap();
        assert_eq!(ConfigFolder::parse(&folder.files()).unwrap(), folder);
        assert!(folder.missing().is_empty(), "{:?}", folder.missing());
        assert_eq!(folder.shared["analog_gain"], 32);
        assert_eq!(folder.cameras["a"].settings["analog_gain"], 16);
        assert!(folder.cameras["a"].lens.is_none() && folder.cameras["b"].lens.is_some());
        for c in &cameras[1..] {
            assert_eq!(folder.values_for(&c.name, &c.hardware).unwrap(), c.values);
        }
        assert!(ConfigFolder::from_cameras(&[cameras[0].clone(), cameras[0].clone()]).is_err());
    }

    #[test]
    fn names_the_file_and_setting_of_every_mistake() {
        let has = |problems: Vec<String>, part: &str| {
            assert!(problems.iter().any(|p| p.contains(part)), "{problems:?}");
        };
        let shared =
            |settings: &str| wrong("shared.json", &format!("{{\"settings\": {settings}}}"));
        has(wrong("shared.json", "{"), "shared.json: not a JSON object");
        has(
            shared(r#"{"gian": 3}"#),
            "shared.json: gian: there's no such setting",
        );
        has(shared(r#"{"analog_gain": 999}"#), "999 is outside 16..248");
        has(
            shared(r#"{"mount_up": 1}"#),
            "mount_up: belongs in \"settings\" in the camera's",
        );
        has(
            shared(r#"{"cpu_core": 1}"#),
            "cpu_core: stays on the camera",
        );
        has(
            shared(r#"{"field_layout": "gone.csv"}"#),
            "no usable layouts/gone.csv",
        );
        has(shared("3"), "must be a JSON object");
        has(
            wrong("shared.json", r#"{"setings": {}}"#),
            "shared.json: setings: ",
        );
        let front = |text: &str| wrong("cameras/front.json", text);
        has(
            front(r#"{"settings": {"fx": 800}}"#),
            "fx: belongs in \"lens\"",
        );
        has(
            front(r#"{"settings": {"device_name": "x"}}"#),
            "device_name: the name of the file",
        );
        has(front(r#"{"lens": {"fx": 800}}"#), "measured_on: must say");
        has(front(r#"{"lens": {"fx": 800}}"#), "cy: missing");
        has(
            wrong("cameras/Front Left.json", "{}"),
            "can't be a camera's name",
        );
        has(
            wrong("layouts/event.csv", "nonsense"),
            "layouts/event.csv: not a usable",
        );
        has(wrong("lodestone.json", "{}"), "\"format\" must be 1");
        // A newer format is the only thing worth saying
        let newer = wrong("lodestone.json", r#"{"format": 3}"#);
        assert_eq!(newer.len(), 1);
        has(newer, "newer than this program knows");
        assert_eq!(ConfigFolder::parse(&Files::new()).unwrap_err().len(), 2);
    }

    #[test]
    fn camera_names() {
        for good in ["a", "comp-front-left", "cam2"] {
            assert!(check_camera_name(good).is_ok());
        }
        let long = "a".repeat(41);
        for bad in ["", "Front", "a b", "a_b", "../x", "é", &long] {
            assert!(check_camera_name(bad).is_err(), "{bad}");
        }
    }
}
