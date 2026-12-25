//! The camera's half of syncing with a repository of settings: `docs/config-sync.md`.
//!
//! Lodestar reads the repository and decides what to send. This says what the camera has, and
//! takes new settings: all of them, or none if anything about them is wrong or Lodestone doesn't
//! run with them.
use super::history::{Before, LINK};
use super::http::Reply;
use super::{Answer, App, locked, refuse};
use lodestone_common::config_folder::{
    LAYOUT_FILE, Values, hardware_id, layout_fingerprint, values_of,
};
use lodestone_common::field::{has_layout_type, layout_info, shipped_layout};
use lodestone_common::settings::{Scope, Settings, SettingsStore, setting, upgrade};
use lodestone_common::sync::{Link, MAIN, Report, same_values};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Lodestone has to run with new settings within this, or the old ones come back.
const PATIENCE: Duration = Duration::from_secs(15);

/// Or if it quit this often before that.
const CRASHES: u64 = 3;

/// `POST /api/sync`
#[derive(Deserialize)]
struct Order {
    /// What the camera had when someone decided on this. Anything else now, and it's refused.
    expect: Values,
    /// Settings that aren't mentioned stay as they are.
    values: Values,
    #[serde(default)]
    layouts: BTreeMap<String, String>,
    repository: String,
    repository_name: String,
    branch: String,
    commit: String,
}

/// `POST /api/sync/saved`: what the camera has is now in the repository.
#[derive(Deserialize)]
struct Saved {
    /// What was saved. Something may have changed since.
    values: Values,
    repository: String,
    repository_name: String,
    branch: String,
    commit: String,
}

fn conflict(why: &str) -> Reply {
    Reply::error(409, why)
}

fn link_path(store: &SettingsStore) -> PathBuf {
    store.path().with_file_name(LINK)
}

/// Whole or not at all, and on the disk when it returns.
fn write_whole(path: &Path, text: &[u8]) -> Result<(), String> {
    let write = || {
        let part = path.with_extension("part");
        let mut file = fs::File::create(&part)?;
        file.write_all(text)?;
        file.sync_all()?;
        fs::rename(&part, path)
    };
    write().map_err(|e: std::io::Error| format!("can't save {}: {e}", path.display()))
}

fn serial() -> String {
    let places = [
        "/proc/device-tree/serial-number",
        "/etc/machine-id", // not a Raspberry Pi
    ];
    let read = places.iter().find_map(|p| fs::read_to_string(p).ok());
    read.unwrap_or_default().trim_matches('\0').trim().into()
}

/// `old` with the ordered values. Only `new` layouts and those the camera has can be used.
fn put(
    store: &SettingsStore,
    old: &Settings,
    values: &Values,
    new: &BTreeMap<String, String>,
) -> Result<Settings, Reply> {
    let mut settings = old.clone();
    let mut errors = serde_json::Map::new();
    let mut unknown = Vec::new();
    for (key, value) in values.iter().filter(|(k, _)| *k != LAYOUT_FILE) {
        let error = match setting(key) {
            None => {
                unknown.push(key.clone());
                "this version of Lodestone doesn't have this setting".into()
            }
            Some(s) if s.scope == Scope::Device => "this setting stays on the camera".into(),
            Some(_) if key == "field_layout" => {
                let name = value.as_str().unwrap_or_default();
                if new.contains_key(name) || shipped_layout(name).is_some() {
                    settings.field_layout = name.into();
                    continue;
                }
                format!("the field layout {name} didn't come with it")
            }
            Some(_) => match store.set(&mut settings, key, value) {
                Ok(()) => continue,
                Err(e) => e.to_string(),
            },
        };
        errors.insert(key.clone(), error.into());
    }
    if errors.is_empty() {
        return Ok(settings);
    }
    Err(Reply::json(&json!({"errors": errors, "unknown": unknown})).status(400))
}

fn check_layouts(layouts: &BTreeMap<String, String>) -> Result<(), String> {
    for (name, text) in layouts {
        let plain = |c: char| c.is_ascii_alphanumeric() || "._ -".contains(c);
        if !has_layout_type(name) || name.starts_with('.') || !name.chars().all(plain) {
            return Err(format!("'{name}' isn't a usable name for a field layout"));
        }
        layout_info(name, text).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

impl App {
    fn link(&self) -> Option<Link> {
        let mut link: Link =
            serde_json::from_slice(&fs::read(link_path(&self.store)).ok()?).ok()?;
        upgrade(&mut link.values, &Values::new());
        Some(link)
    }

    /// Why settings can't be changed on the camera now, if it follows a repository's `main`.
    pub(super) fn read_only(&self) -> Option<String> {
        let link = self.link()?;
        (self.history.branch() == MAIN).then(|| {
            let name = link.repository_name;
            format!("this camera follows main of {name}: make a branch to change its settings")
        })
    }

    /// For the page.
    pub(super) fn link_info(&self) -> Value {
        let link = self.link();
        let read_only = link.is_some() && self.history.branch() == MAIN;
        json!({
            "repository": link.as_ref().map(|l| &l.repository_name),
            "commit": link.as_ref().map(|l| &l.commit),
            "branch": self.history.branch(), "read_only": read_only,
        })
    }

    pub(super) fn report(&self) -> Report {
        let s = self.store.load();
        let info = self.supervisor.info();
        let status = self.live.snapshot().status;
        Report {
            values: values_of(&self.store, &s),
            name: s.device_name,
            hardware: hardware_id(&serial()),
            version: env!("CARGO_PKG_VERSION").into(),
            branch: self.history.branch(),
            link: self.link(),
            locked: s.competition_lock,
            running: info["running"] == true || status.is_some(),
            bench: info["bench"] == true,
            busy: self.jobs.busy(),
            in_match: status.and_then(|s| s["in_match"].as_bool()),
            old: false,
        }
    }

    /// The field layout in use, if it isn't one that's built in.
    pub(super) fn layout_text(&self) -> Option<String> {
        let name = self.store.load().field_layout;
        let files = self.store.layout_dirs().iter().map(|d| d.join(&name));
        let text = files.map(fs::read_to_string).find_map(Result::ok)?;
        (layout_fingerprint(&name, Some(&text)) != Value::Null).then_some(text)
    }

    /// Takes settings from Lodestar. They're a new version in the camera's own history, on the
    /// camera's branch of the same name.
    pub(super) fn sync(&self, body: &Value, from: IpAddr) -> Answer {
        let order = Order::deserialize(body).map_err(|e| Reply::error(400, e))?;
        check_layouts(&order.layouts).map_err(refuse(400))?;
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let now = self.report();
        if now.locked {
            return Err(locked());
        }
        if now.in_match == Some(true) {
            return Err(conflict("the robot is enabled or in a match"));
        }
        if now.busy {
            return Err(conflict("a tool is running on the camera"));
        }
        if !same_values(&now.values, &order.expect) {
            return Err(conflict("the camera's settings changed in the meantime"));
        }
        let old = self.store.load();
        let new = put(&self.store, &old, &order.values, &order.layouts)?;
        let link = |values: Values| Link {
            repository: order.repository.clone(),
            repository_name: order.repository_name.clone(),
            branch: order.branch.clone(),
            commit: order.commit.clone(),
            values,
        };
        let commit = order.commit.get(..7).unwrap_or(&order.commit);
        let message = format!(
            "Sync with {} of {} ({commit})",
            order.branch, order.repository_name
        );
        let before = self.history.replace(&order.branch, &message, || {
            self.write(&new, &order)?;
            let mut values = values_of(&self.store, &new);
            // A lens that wasn't sent isn't the repository's business
            let lens = |k: &String| setting(k).is_some_and(|s| s.scope == Scope::Lens);
            values.retain(|k, _| !lens(k) || order.values.contains_key(k));
            if order
                .values
                .iter()
                .any(|(k, v)| values.get(k).is_some_and(|now| now != v))
            {
                return Err("the settings didn't arrive whole".into());
            }
            let link = serde_json::to_vec_pretty(&link(values)).map_err(|e| e.to_string())?;
            write_whole(&link_path(&self.store), &link)
        });
        let before = before.map_err(refuse(500))?;
        self.logs.note(&format!("{message}, from {from}"));
        let restarted = self.run_with(&new, &now, &before)?;
        Ok(Reply::json(&json!({
            "restarted": restarted, "report": self.report(),
        })))
    }

    fn write(&self, new: &Settings, order: &Order) -> Result<(), String> {
        let folder = &self.store.layout_dirs()[0];
        fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        for (name, text) in &order.layouts {
            write_whole(&folder.join(name), text.as_bytes())?;
        }
        let name = &new.field_layout;
        let file = folder.join(name);
        // An imported file would hide the one built in
        let built_in = order.values.get(LAYOUT_FILE) == Some(&Value::Null);
        if built_in
            && layout_fingerprint(name, fs::read_to_string(&file).ok().as_deref()) != Value::Null
        {
            fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        }
        self.store
            .save(new)
            .map_err(|e| format!("can't save the settings: {e}"))
    }

    /// Restarts Lodestone if it needs that for the new settings, and makes sure it runs with
    /// them. If it doesn't, puts the old ones back.
    fn run_with(&self, new: &Settings, was: &Report, before: &Before) -> Result<bool, Reply> {
        let hash = new.restart_hash();
        let status = self.live.snapshot().status;
        let started_with = status.and_then(|s| s["restart_hash"].as_str().map(String::from));
        let layout = values_of(&self.store, new).get(LAYOUT_FILE) != was.values.get(LAYOUT_FILE);
        if !was.running
            || !self.supervisor.enabled
            || (started_with == Some(hash.clone()) && !layout)
        {
            return Ok(false);
        }
        self.supervisor.restart();
        if self.runs_with(&hash) {
            return Ok(true);
        }
        let log = self.supervisor.log();
        let said = log.iter().rev().find(|l| !l.starts_with("---"));
        let why = said.map_or("it gave no reason", String::as_str);
        self.logs.note(&format!(
            "Lodestone didn't run with the new settings: {why}"
        ));
        let back = self.history.undo(before);
        self.supervisor.restart();
        Err(Reply::error(
            500,
            match back {
                Ok(()) => format!(
                    "Lodestone didn't run with the new settings ({why}), so the old ones are back"
                ),
                Err(e) => format!(
                    "Lodestone didn't run with the new settings ({why}), and putting the old \
                     ones back failed: {e}"
                ),
            },
        ))
    }

    fn runs_with(&self, hash: &str) -> bool {
        let begun = Instant::now();
        let quits = |info: &Value| info["restarts"].as_u64().unwrap_or(0);
        let before = quits(&self.supervisor.info());
        while begun.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(100));
            let info = self.supervisor.info();
            if quits(&info) >= before + CRASHES {
                return false;
            }
            let pid = info["pid"].clone();
            let status = self.live.snapshot().status;
            if status.is_some_and(|s| s["pid"] == pid && s["restart_hash"] == hash) {
                return true;
            }
        }
        false
    }

    /// Remembers that what's on this branch has been saved to the repository.
    pub(super) fn saved(&self, body: &Value, from: IpAddr) -> Answer {
        let saved = Saved::deserialize(body).map_err(|e| Reply::error(400, e))?;
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        if self.history.branch() != saved.branch {
            return Err(conflict("the camera is on another branch now"));
        }
        let link = Link {
            repository: saved.repository,
            repository_name: saved.repository_name,
            branch: saved.branch,
            commit: saved.commit,
            values: saved.values,
        };
        let text = serde_json::to_vec_pretty(&link).map_err(|e| Reply::error(500, e))?;
        write_whole(&link_path(&self.store), &text).map_err(refuse(500))?;
        let message = format!("Saved to {} of {}", link.branch, link.repository_name);
        self.history.commit(&message).map_err(refuse(500))?;
        self.logs.note(&format!("{message}, from {from}"));
        Ok(Reply::json(&self.report()))
    }
}
