//! Whether a camera has what the repository of settings says, and if not, who changed what.
//!
//! Three things are compared, setting by setting: what the repository's `main` says, what the
//! camera was last sent, and what it has now. Settings are compared, not commits: most commits
//! in a robot's repository don't touch the cameras.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config_folder::{LAYOUT_FILE, Values};
use crate::settings::{schema, setting, upgrade};

pub const MAIN: &str = "main";

/// Where a camera's settings came from. The camera keeps it next to them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Link {
    /// The repository's first commit, which is the same in every copy of it.
    pub repository: String,
    /// What people call the repository.
    pub repository_name: String,
    pub branch: String,
    pub commit: String,
    /// The settings as they were sent.
    pub values: Values,
}

/// What a camera says about itself.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub name: String,
    pub hardware: String,
    pub version: String,
    /// The branch it's on now, which can be a new one that started from `link`.
    pub branch: String,
    pub link: Option<Link>,
    pub values: Values,
    pub locked: bool,
    pub running: bool,
    pub bench: bool,
    /// A bench test or calibration is running.
    pub busy: bool,
    /// The robot is enabled or connected to a match system. None if Lodestone isn't running or
    /// isn't connected to a robot.
    pub in_match: Option<bool>,
    /// It came with settings of an older version, which can't take today's.
    #[serde(default)]
    pub old: bool,
}

impl Report {
    /// Turns settings of older versions into today's.
    pub fn upgrade(&mut self) {
        let before = self.values.clone();
        upgrade(&mut self.values, &Values::new());
        self.old |= self.values != before;
        if let Some(link) = &mut self.link {
            upgrade(&mut link.values, &Values::new());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// Not linked to a repository, and not in this one either.
    Unlinked,
    /// In the repository, but never synced with it.
    New,
    InSync,
    /// `main` changed since the last sync.
    Outdated,
    /// Changed on the camera, without a branch.
    Changed,
    BothChanged,
    OnBranch,
    /// On a branch, but `main` now says the same.
    Merged,
    /// It came from a commit that this computer doesn't have.
    Newer,
    NotInRepository,
    OtherRepository,
}

/// One setting that isn't the same everywhere.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Change {
    pub key: String,
    pub label: String,
    pub unit: String,
    /// What the camera was last sent.
    pub sent: Option<Value>,
    pub camera: Value,
    pub main: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Comparison {
    pub state: State,
    /// Where the camera differs from `main`.
    pub changes: Vec<Change>,
    /// Changed on the camera since the last sync or save.
    pub unsaved: Vec<String>,
}

/// Whether settings are the same after a trip through JavaScript, which makes 90 of 90.0.
pub fn same_values(a: &Values, b: &Values) -> bool {
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
            }
            (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
            _ => a == b,
        }
    }
    a.len() == b.len() && a.iter().all(|(k, a)| b.get(k).is_some_and(|b| same(a, b)))
}

/// What to call a setting, and its unit.
pub fn label(key: &str) -> (&str, &'static str) {
    match setting(key) {
        Some(s) => (s.label, s.unit),
        None if key == LAYOUT_FILE => ("Field layout file", ""),
        None => (key, ""),
    }
}

/// In the order that people see settings in.
fn in_order(keys: &mut [String]) {
    let at = |key: &String| schema().iter().position(|s| s.key == key);
    keys.sort_by_key(|k| at(k).unwrap_or(usize::MAX));
}

/// `main` is what the repository says for this camera: None if it isn't in there.
/// `known`: this computer has the commit that the camera's settings came from.
pub fn compare(
    repository: &str,
    main: Option<&Values>,
    camera: &Report,
    known: bool,
) -> Comparison {
    let link = camera.link.as_ref();
    let only = |state| Comparison {
        state,
        changes: Vec::new(),
        unsaved: Vec::new(),
    };
    if link.is_some_and(|l| l.repository != repository) {
        return only(State::OtherRepository);
    }
    let sent = link.map(|l| &l.values);
    let sent = |key: &str| sent.and_then(|s| s.get(key));
    // A setting that the camera is too old for is found out when it's sent. One that the
    // repository doesn't have stays as it is, so it's no difference.
    let differ = |a: Option<&Value>, now: &Value| a.is_some_and(|a| a != now);
    let mut changes = Vec::new();
    let mut unsaved = Vec::new();
    let mut outdated = false;
    for (key, now) in &camera.values {
        if differ(sent(key), now) {
            unsaved.push(key.clone());
        }
        let Some(main) = main.and_then(|m| m.get(key)) else {
            continue;
        };
        outdated |= differ(sent(key), main) && main != now;
        if main != now {
            let (label, unit) = label(key);
            changes.push(Change {
                key: key.clone(),
                label: label.into(),
                unit: unit.into(),
                sent: sent(key).cloned(),
                camera: now.clone(),
                main: main.clone(),
            });
        }
    }
    in_order(&mut unsaved);
    let at = |c: &Change| schema().iter().position(|s| s.key == c.key);
    changes.sort_by_key(|c| at(c).unwrap_or(usize::MAX));

    let state = match (link, main) {
        (None, None) => State::Unlinked,
        (None, Some(_)) => State::New,
        (Some(link), main) => {
            let same = main.is_some() && changes.is_empty();
            // A branch that nothing was tried on yet also has the same settings as main
            let tried = link.branch != MAIN || !unsaved.is_empty();
            if camera.branch != MAIN {
                if same && tried {
                    State::Merged
                } else {
                    State::OnBranch
                }
            } else if main.is_none() {
                State::NotInRepository
            } else if same {
                State::InSync
            } else if !known {
                State::Newer
            } else {
                // Only what differs from main counts: the rest was changed in both alike
                let changed = changes.iter().any(|c| differ(c.sent.as_ref(), &c.camera));
                match (changed, outdated) {
                    (true, true) => State::BothChanged,
                    (true, false) => State::Changed,
                    _ => State::Outdated,
                }
            }
        }
    };
    Comparison {
        state,
        changes,
        unsaved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A camera from before the mount was measured from the frame's corner.
    #[test]
    fn an_older_camera_is_in_sync() {
        let old = json!({"mount_forward": 0.0, "mount_right": 0.1, "robot_length_m": 0.6858,
                         "robot_width_m": 0.6858});
        let old = old.as_object().unwrap().clone();
        let mut camera = camera(MAIN, Some((MAIN, old.clone())), old.clone());
        let mut main = old;
        upgrade(&mut main, &Values::new());
        camera.upgrade();
        assert!(camera.old);
        let c = compare("r", Some(&main), &camera, true);
        assert_eq!((c.state, c.changes.len()), (State::InSync, 0));
        camera.old = false;
        camera.upgrade();
        assert!(!camera.old);
    }

    fn values(gain: i64, exposure: i64) -> Values {
        let v = json!({"analog_gain": gain, "exposure_lines": exposure});
        v.as_object().unwrap().clone()
    }

    fn camera(branch: &str, from: Option<(&str, Values)>, now: Values) -> Report {
        let link = from.map(|(branch, values)| Link {
            repository: "r".into(),
            repository_name: "robot".into(),
            branch: branch.into(),
            commit: "c".into(),
            values,
        });
        Report {
            name: "front".into(),
            hardware: "h".into(),
            version: "1".into(),
            branch: branch.into(),
            link,
            values: now,
            locked: false,
            running: true,
            bench: false,
            busy: false,
            in_match: None,
            old: false,
        }
    }

    #[test]
    fn states() {
        let v = values;
        let state = |main: Values, sent: Values, now: Values| {
            compare(
                "r",
                Some(&main),
                &camera("main", Some(("main", sent)), now),
                true,
            )
            .state
        };
        assert_eq!(state(v(1, 1), v(1, 1), v(1, 1)), State::InSync);
        assert_eq!(state(v(2, 1), v(1, 1), v(1, 1)), State::Outdated);
        assert_eq!(state(v(1, 1), v(1, 1), v(1, 2)), State::Changed);
        assert_eq!(state(v(2, 1), v(1, 1), v(1, 2)), State::BothChanged);
        assert_eq!(state(v(2, 1), v(1, 1), v(3, 1)), State::BothChanged);
        // Someone already typed in what main says now
        assert_eq!(state(v(2, 1), v(1, 1), v(2, 1)), State::InSync);
        assert_eq!(state(v(2, 2), v(1, 1), v(2, 1)), State::Outdated);

        let on = |branch: &str, from: &str, sent: Values, now: Values| {
            let c = camera(branch, Some((from, sent)), now);
            compare("r", Some(&v(1, 1)), &c, true).state
        };
        assert_eq!(on("try", "main", v(1, 1), v(1, 1)), State::OnBranch);
        assert_eq!(on("try", "main", v(1, 1), v(1, 5)), State::OnBranch);
        assert_eq!(on("try", "try", v(1, 5), v(1, 5)), State::OnBranch);
        // What was tried got merged
        assert_eq!(on("try", "main", v(1, 5), v(1, 1)), State::Merged);
        assert_eq!(on("try", "try", v(1, 1), v(1, 1)), State::Merged);
    }

    #[test]
    fn other_places() {
        let v = values;
        let linked = |now| camera("main", Some(("main", v(1, 1))), now);
        let of = |main: Option<&Values>, c: &Report, known| compare("r", main, c, known).state;
        assert_eq!(of(None, &linked(v(1, 1)), true), State::NotInRepository);
        assert_eq!(of(Some(&v(2, 1)), &linked(v(1, 1)), false), State::Newer);
        // The same settings are fine, wherever they came from
        assert_eq!(of(Some(&v(1, 1)), &linked(v(1, 1)), false), State::InSync);
        let loose = camera("main", None, v(1, 1));
        assert_eq!(of(None, &loose, false), State::Unlinked);
        assert_eq!(of(Some(&v(1, 1)), &loose, false), State::New);
        let other = compare("other", Some(&v(1, 1)), &linked(v(1, 1)), true);
        assert_eq!(other.state, State::OtherRepository);
    }

    #[test]
    fn numbers_are_the_same_with_and_without_a_point() {
        let of = |v: Value| v.as_object().unwrap().clone();
        let a = of(json!({"yaw": 90.0, "gain": 16, "tags": [1, 2], "team": "1"}));
        let b = of(json!({"yaw": 90, "gain": 16.0, "tags": [1.0, 2], "team": "1"}));
        assert!(same_values(&a, &b) && same_values(&b, &a));
        for other in [
            json!({"yaw": 91, "gain": 16, "tags": [1, 2], "team": "1"}),
            json!({"yaw": 90, "gain": 16, "tags": [1], "team": "1"}),
            json!({"yaw": 90, "gain": 16, "tags": [1, 2], "team": 1}),
            json!({"yaw": 90, "gain": 16, "tags": [1, 2]}),
        ] {
            assert!(!same_values(&a, &of(other)));
        }
    }

    #[test]
    fn says_what_differs() {
        let c = camera("main", Some(("main", values(1, 1))), values(1, 7));
        // The repository doesn't have the gain, so the camera's is fine
        let mut main = values(9, 2);
        main.remove("analog_gain");
        let c = compare("r", Some(&main), &c, true);
        assert_eq!(c.unsaved, ["exposure_lines"]);
        assert_eq!(c.changes.len(), 1);
        let change = &c.changes[0];
        assert_eq!(
            (change.label.as_str(), change.unit.as_str()),
            ("Exposure", "lines")
        );
        assert_eq!(change.sent, Some(json!(1)));
        assert_eq!((&change.camera, &change.main), (&json!(7), &json!(2)));
    }
}
