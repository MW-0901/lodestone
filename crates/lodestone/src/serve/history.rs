//! Saved versions of the camera's configuration, kept with git.
//!
//! The repository is the folder that holds the settings file. A list in .gitignore tracks only
//! that file, layouts/ and link.json (see [`super::sync`]), so nothing else in the folder is
//! ever saved. The pipeline doesn't use
//! git: it reads the same files as before.
//!
//! Going back to an old version makes a new one, so nothing is ever lost. Switching branches is
//! refused while there are unsaved changes.
//!
//! The power can go at any moment. Before the files change, the way back is noted; if the note is
//! still there at the next start, the change never finished, and everything goes back.
use crate::system::{to_disk, write_whole};
use lodestone_common::settings::{Settings, SettingsStore, setting};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

/// Where the settings came from, if that's a repository of all cameras' settings.
pub const LINK: &str = "link.json";

/// In .git: the [`Before`] of a change that hasn't finished.
const UNFINISHED: &str = "lodestone-unfinished";

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Commit {
    pub sha: String,
    pub short: String,
    /// Unix time.
    pub t: i64,
    pub message: String,
}

/// How things were before a change.
#[derive(Serialize, Deserialize)]
pub struct Before {
    branch: String,
    sha: String,
    /// The branch it made.
    created: Option<String>,
}

pub struct History {
    store: SettingsStore,
    folder: PathBuf,
    /// Name of the settings file in the folder.
    file: String,
    one_at_a_time: Mutex<()>,
}

impl History {
    pub fn new(store: SettingsStore) -> Self {
        let path = store.path();
        let folder = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let file = path.file_name().unwrap_or_default();
        Self {
            file: file.to_string_lossy().into_owned(),
            folder,
            store,
            one_at_a_time: Mutex::new(()),
        }
    }

    /// Runs git. The answer is what it printed, and whether it succeeded.
    fn try_git(&self, args: &[&str]) -> Result<(bool, String)> {
        let out = Command::new("git")
            .arg("-C")
            .arg(&self.folder)
            .args(["-c", "user.name=Lodestone"])
            .args(["-c", "user.email=lodestone@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            // By default a version can be noted before its files are on the disk
            .args(["-c", "core.fsync=all"])
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => "git isn't installed on this device".into(),
                _ => format!("git: {e}"),
            })?;
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let said = if out.status.success() || out.stderr.is_empty() {
            text(&out.stdout)
        } else {
            text(&out.stderr)
        };
        Ok((out.status.success(), said))
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        match self.try_git(args)? {
            (true, out) => Ok(out),
            (false, why) if why.trim().is_empty() => Err(format!("git {} failed", args[0])),
            (false, why) => Err(why.trim().into()),
        }
    }

    /// Creates the repository on first use, with the current files as the first version.
    fn ensure(&self) -> Result<()> {
        let ignore = format!(
            "# Lodestone config history: only the settings file and layouts are tracked\n\
             /*\n!/.gitignore\n!/{}\n!/{LINK}\n!/layouts/\n/layouts/.*\n",
            self.file
        );
        let list = self.folder.join(".gitignore");
        if self.folder.join(".git").is_dir() {
            // Older versions didn't have a link
            if !fs::read_to_string(&list).is_ok_and(|l| l.contains(LINK)) {
                fs::write(&list, ignore).map_err(|e| format!("{}: {e}", list.display()))?;
                self.git(&["add", ".gitignore"])?;
                self.git(&[
                    "commit",
                    "-q",
                    "-m",
                    "Keep where settings came from",
                    "--",
                    ".gitignore",
                ])?;
            }
            return Ok(());
        }
        let io = |e: std::io::Error| format!("{}: {e}", self.folder.display());
        fs::create_dir_all(self.folder.join("layouts")).map_err(io)?;
        if !self.store.path().exists() {
            self.store.save(&self.store.load()).map_err(io)?;
        }
        fs::write(&list, ignore).map_err(io)?;
        self.git(&["init", "-q", "-b", "main"])?;
        self.git(&["add", "-A"])?;
        self.save_version("Initial settings")
    }

    fn save_version(&self, message: &str) -> Result<()> {
        self.git(&["commit", "-q", "--allow-empty", "-m", message])
            .map(|_| ())
    }

    /// Tracked files that changed since the last version, came or went.
    fn changed(&self) -> Result<Vec<String>> {
        let list = [
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ];
        let out = self.git(&list)?;
        let files = out.split('\0').filter_map(|line| line.get(3..));
        Ok(files.map(str::to_string).collect())
    }

    fn newest(&self, n: usize) -> Result<Vec<Commit>> {
        let (_, out) = self.try_git(&["log", &format!("-{n}"), "--format=%H%x1f%ct%x1f%s"])?;
        let commit = |line: &str| {
            let mut parts = line.splitn(3, '\x1f');
            let sha = parts.next()?.to_string();
            Some(Commit {
                short: sha.get(..7)?.into(),
                t: parts.next()?.parse().ok()?,
                message: parts.next()?.into(),
                sha,
            })
        };
        Ok(out.lines().filter_map(commit).collect())
    }

    /// Unsaved changes in words, like "Analog gain 64→100, added layout event.csv".
    fn summary(&self, changed: &[String]) -> Result<String> {
        let mut parts = Vec::new();
        if changed.contains(&self.file) {
            let (_, text) = self.try_git(&["show", &format!("HEAD:{}", self.file)])?;
            let mut old = Settings::default();
            if let Ok(Value::Object(saved)) = serde_json::from_str(&text) {
                for (k, v) in &saved {
                    let _ = self.store.set(&mut old, k, v);
                }
            }
            let new = self.store.load();
            for key in new.changed_keys(&old) {
                let label = setting(key).map_or(key, |s| s.label);
                let show = |s: &Settings| match s.get(key) {
                    Some(Value::String(s)) => s,
                    v => v.unwrap_or_default().to_string(),
                };
                parts.push(format!("{label} {}→{}", show(&old), show(&new)));
            }
        }
        for file in changed {
            let Some(name) = file.strip_prefix("layouts/") else {
                continue;
            };
            let (tracked, _) = self.try_git(&["cat-file", "-e", &format!("HEAD:{file}")])?;
            let verb = match (self.folder.join(file).exists(), tracked) {
                (true, true) => "changed",
                (true, false) => "added",
                _ => "removed",
            };
            parts.push(format!("{verb} layout {name}"));
        }
        Ok(parts.join(", "))
    }

    /// To be called once, before anything else: cleans up if the power went during a change.
    pub fn recover(&self) -> Result<()> {
        let _one = self.turn();
        let git = self.folder.join(".git");
        if !git.is_dir() {
            return Ok(());
        }
        let io = |e: std::io::Error| format!("{}: {e}", git.display());
        remove_locks(&git).map_err(io)?;
        if !self.try_git(&["rev-parse", "-q", "--verify", "HEAD"])?.0 {
            // Without a single version, there's nothing to go back to. It starts again when needed
            let aside = self.folder.join(".git-damaged");
            if aside.exists() {
                fs::remove_dir_all(&aside).map_err(io)?;
            }
            fs::rename(&git, aside).map_err(io)?;
            return Err("it had no version that can be read, so it starts again".into());
        }
        let Ok(note) = fs::read(git.join(UNFINISHED)) else {
            return Ok(());
        };
        if let Ok(before) = serde_json::from_slice(&note) {
            self.go_back(&before)?;
        }
        self.finished()
    }

    /// Changes the files: completely, or everything is as it was in `before`.
    fn change(&self, before: &Before, how: impl FnOnce() -> Result<()>) -> Result<()> {
        let note = serde_json::to_vec(before).map_err(|e| e.to_string())?;
        write_whole(&self.folder.join(".git").join(UNFINISHED), &note)
            .map_err(|e| format!("{}: {e}", self.folder.display()))?;
        let done = how();
        if let Err(why) = &done {
            self.go_back(before)
                .map_err(|e| format!("{why}; and going back failed: {e}"))?;
        }
        self.finished()?;
        done
    }

    /// First the change has to be on the disk, then that it's finished.
    fn finished(&self) -> Result<()> {
        to_disk(&self.folder)
            .and_then(|()| fs::remove_file(self.folder.join(".git").join(UNFINISHED)))
            .and_then(|()| to_disk(&self.folder))
            .map_err(|e| format!("{}: {e}", self.folder.display()))
    }

    fn now(&self) -> Result<Before> {
        Ok(Before {
            branch: self.git(&["branch", "--show-current"])?.trim().into(),
            sha: self.git(&["rev-parse", "HEAD"])?.trim().into(),
            created: None,
        })
    }

    fn turn(&self) -> std::sync::MutexGuard<'_, ()> {
        self.one_at_a_time.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The current version, and whether there are changes since. `None` without a history.
    pub fn head(&self) -> Option<(String, bool)> {
        let _one = self.turn();
        let saved = self.folder.join(".git").is_dir();
        let newest = saved.then(|| self.newest(1).ok()?.pop())??;
        Some((newest.sha, !self.changed().ok()?.is_empty()))
    }

    /// The branch it's on, without starting git: this is asked all the time.
    pub fn branch(&self) -> String {
        let head = fs::read_to_string(self.folder.join(".git/HEAD")).unwrap_or_default();
        let branch = head.trim().strip_prefix("ref: refs/heads/");
        branch.unwrap_or("main").into()
    }

    /// Saves what's there now, moves to `branch`, lets `write` change the files, and saves that
    /// as a version. If anything fails, everything is as it was. Returns the way back.
    pub fn replace(
        &self,
        branch: &str,
        message: &str,
        write: impl FnOnce() -> Result<()>,
    ) -> Result<Before> {
        let _one = self.turn();
        self.ensure()?;
        self.check_branch(branch)?;
        let changed = self.changed()?;
        if !changed.is_empty() {
            let what: String = self.summary(&changed)?.chars().take(180).collect();
            self.git(&["add", "-A"])?;
            self.save_version(&format!("Before syncing: {what}"))?;
        }
        let reference = format!("refs/heads/{branch}");
        let (exists, _) = self.try_git(&["show-ref", "--verify", "--quiet", &reference])?;
        let before = Before {
            created: (!exists).then(|| branch.to_string()),
            ..self.now()?
        };
        self.change(&before, || {
            if !exists {
                self.git(&["switch", "-q", "-c", branch])?;
            } else if branch != before.branch {
                self.git(&["switch", "-q", branch])?;
            }
            write()?;
            self.git(&["add", "-A"])?;
            self.save_version(message)
        })?;
        Ok(before)
    }

    /// Makes everything as it was before a [`replace`](Self::replace).
    pub fn undo(&self, before: &Before) -> Result<()> {
        let _one = self.turn();
        self.change(before, || self.go_back(before))
    }

    fn go_back(&self, before: &Before) -> Result<()> {
        self.git(&["reset", "-q", "--hard"])?;
        self.git(&["clean", "-q", "-f", "-d", "--", "layouts"])?;
        self.git(&["switch", "-q", &before.branch])?;
        self.git(&["reset", "-q", "--hard", &before.sha])?;
        if let Some(branch) = before.created.as_ref().filter(|b| **b != before.branch) {
            self.try_git(&["branch", "-q", "-D", branch])?;
        }
        Ok(())
    }

    pub fn status(&self) -> Result<Value> {
        let _one = self.turn();
        self.ensure()?;
        let branches = self.git(&["branch", "--format=%(refname:short)"])?;
        let mut branches: Vec<&str> = branches.lines().filter(|b| !b.is_empty()).collect();
        branches.sort_unstable();
        let changed = self.changed()?;
        Ok(json!({
            "dir": self.folder, "branches": branches,
            "branch": self.git(&["branch", "--show-current"])?.trim(),
            "summary": self.summary(&changed)?, "dirty": changed, "log": self.newest(30)?,
        }))
    }

    /// Saves everything that changed as a new version; None if nothing did. Without a message,
    /// it's the changes in words.
    pub fn commit(&self, message: &str) -> Result<Option<Commit>> {
        let _one = self.turn();
        self.ensure()?;
        let changed = self.changed()?;
        if changed.is_empty() {
            return Ok(None);
        }
        let mut message = message.trim().to_string();
        if message.is_empty() {
            message = self.summary(&changed)?.chars().take(200).collect();
        }
        if message.is_empty() {
            message = "Update settings".into();
        }
        self.git(&["add", "-A"])?;
        self.save_version(&message)?;
        Ok(self.newest(1)?.pop())
    }

    /// The changes one version made, or the unsaved ones.
    pub fn show(&self, sha: Option<&str>) -> Result<String> {
        let _one = self.turn();
        self.ensure()?;
        let Some(sha) = sha else {
            self.git(&["add", "-A", "--intent-to-add"])?; // so that new layouts show up
            let diff = self.git(&["diff", "--stat", "--patch", "HEAD"])?;
            return Ok(if diff.is_empty() {
                "No uncommitted changes.".into()
            } else {
                diff
            });
        };
        self.check_sha(sha)?;
        let format = "--format=%h  %s%n%cd%n";
        self.git(&["show", "--stat", "--patch", format, "--date=local", sha])
    }

    fn check_sha(&self, sha: &str) -> Result<()> {
        let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if !(4..=40).contains(&sha.len()) || !sha.bytes().all(hex) {
            return Err("not a commit id".into());
        }
        self.git(&["cat-file", "-e", &format!("{sha}^{{commit}}")])
            .map(|_| ())
    }

    fn require_saved(&self, before: &str) -> Result<()> {
        if self.changed()?.is_empty() {
            return Ok(());
        }
        Err(format!(
            "there are uncommitted changes: commit or discard them before you {before}"
        ))
    }

    /// Makes the files exactly as they were in an old version, as a new version. None if they
    /// already were.
    pub fn restore(&self, sha: &str) -> Result<Option<Commit>> {
        let _one = self.turn();
        self.ensure()?;
        self.check_sha(sha)?;
        self.require_saved("restore")?;
        let message = self.git(&["log", "-1", "--format=%s", sha])?;
        let before = self.now()?;
        self.change(&before, || {
            self.git(&["read-tree", "-u", "--reset", sha])?; // removes layouts added later
            if self.changed()?.is_empty() {
                return Ok(());
            }
            let short = &sha[..sha.len().min(7)];
            self.save_version(&format!("Restore {short} ({})", message.trim()))
        })?;
        let newest = self.newest(1)?.pop();
        Ok(newest.filter(|c| c.sha != before.sha))
    }

    fn check_branch(&self, name: &str) -> Result<()> {
        let (ok, same) = self.try_git(&["check-ref-format", "--branch", name])?;
        if name.is_empty() || !ok || same.trim() != name {
            return Err(format!("invalid branch name: '{name}'"));
        }
        Ok(())
    }

    /// Switches to a branch, or creates one from how things are now; unsaved changes then
    /// belong to the new one.
    pub fn switch(&self, name: &str, create: bool) -> Result<()> {
        let _one = self.turn();
        self.ensure()?;
        self.check_branch(name)?;
        if create {
            return self.git(&["switch", "-q", "-c", name]).map(|_| ());
        }
        self.require_saved("switch branches")?;
        self.change(&self.now()?, || {
            self.git(&["switch", "-q", name]).map(|_| ())
        })
    }

    /// Throws away unsaved changes, and layouts imported since the last version.
    pub fn discard(&self) -> Result<()> {
        let _one = self.turn();
        self.ensure()?;
        let now = self.now()?;
        self.change(&now, || self.go_back(&now))
    }
}

/// What a git that was cut off leaves behind, and what stops the next one.
fn remove_locks(folder: &Path) -> std::io::Result<()> {
    for file in fs::read_dir(folder)? {
        let (kind, path) = file.and_then(|f| Ok((f.file_type()?, f.path())))?;
        if kind.is_dir() && path.file_name().is_some_and(|n| n != "objects") {
            remove_locks(&path)?;
        } else if kind.is_file() && path.extension().is_some_and(|e| e == "lock") {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_everything_or_nothing() {
        let dir = std::env::temp_dir().join(format!("lodestone-replace-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let store = SettingsStore::new(dir.join("settings.json"));
        let h = History::new(store.clone());
        let write = |g: i64| {
            let mut s = store.load();
            s.analog_gain = g;
            store.save(&s).map_err(|e| e.to_string())
        };
        h.status().unwrap();
        write(50).unwrap(); // by hand, and not saved
        let before = h.replace("try", "Sync", || {
            fs::create_dir_all(dir.join("layouts")).unwrap();
            fs::write(dir.join("layouts/a.csv"), "x").unwrap();
            fs::write(dir.join(LINK), "{}").unwrap();
            write(60)
        });
        let before = before.unwrap();
        assert_eq!((h.branch().as_str(), store.load().analog_gain), ("try", 60));
        let s = h.status().unwrap();
        assert_eq!(
            (&s["dirty"], &s["log"][0]["message"]),
            (&json!([]), &json!("Sync"))
        );

        h.undo(&before).unwrap();
        assert_eq!(
            (h.branch().as_str(), store.load().analog_gain),
            ("main", 50)
        );
        assert!(!dir.join("layouts/a.csv").exists() && !dir.join(LINK).exists());
        let s = h.status().unwrap();
        assert_eq!(s["branches"], json!(["main"]));
        let newest = s["log"][0]["message"].as_str().unwrap();
        assert!(
            newest.starts_with("Before syncing: Analog gain 16→50"),
            "{newest}"
        );

        let failed = h.replace("main", "Sync", || {
            write(70)?;
            Err("no".into())
        });
        assert_eq!(failed.err().unwrap(), "no");
        assert_eq!(store.load().analog_gain, 50);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn goes_back_when_a_change_was_cut_off() {
        let dir = std::env::temp_dir().join(format!("lodestone-cut-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let store = SettingsStore::new(dir.join("settings.json"));
        let h = History::new(store.clone());
        h.recover().unwrap(); // nothing there yet
        h.status().unwrap();
        // The power goes halfway: a new branch, an empty file, and git's lock
        let halfway = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            h.replace("try", "Sync", || {
                fs::write(store.path(), "").unwrap();
                fs::create_dir_all(dir.join("layouts")).unwrap();
                fs::write(dir.join("layouts/half.csv"), "").unwrap();
                fs::write(dir.join(".git/index.lock"), "").unwrap();
                fs::write(dir.join(".git/refs/heads/try.lock"), "").unwrap();
                panic!("the power went")
            })
        }));
        assert!(halfway.is_err() && h.branch() == "try");
        let h = History::new(store.clone());
        assert!(
            h.status().is_err() || h.commit("x").is_err(),
            "git isn't stuck"
        );
        h.recover().unwrap();
        let s = h.status().unwrap();
        assert_eq!(
            (&s["branches"], &s["dirty"]),
            (&json!(["main"]), &json!([]))
        );
        assert!(!dir.join("layouts/half.csv").exists());
        assert!(!dir.join(".git").join(UNFINISHED).exists());
        let old = fs::read_to_string(store.path()).unwrap();
        assert!(!old.is_empty());

        // Unsaved changes are nothing unfinished
        let mut new = store.load();
        new.analog_gain = 99;
        store.save(&new).unwrap();
        h.recover().unwrap();
        assert_eq!(store.load().analog_gain, 99);

        // Cut off while the history was made
        fs::remove_dir_all(dir.join(".git/refs/heads")).unwrap();
        fs::create_dir(dir.join(".git/refs/heads")).unwrap();
        assert!(h.recover().unwrap_err().contains("starts again"));
        assert_eq!(h.status().unwrap()["branch"], "main");
        assert_eq!(store.load().analog_gain, 99);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saves_restores_branches_and_discards() {
        let dir = std::env::temp_dir().join(format!("lodestone-history-{}", std::process::id()));
        let layouts = dir.join("layouts");
        fs::create_dir_all(&layouts).unwrap();
        let store = SettingsStore::new(dir.join("settings.json"));
        let h = History::new(store.clone());
        let gain = |g: i64| {
            let mut s = store.load();
            s.analog_gain = g;
            store.save(&s).unwrap();
        };
        fs::write(dir.join("frame.raw"), "not config").unwrap();
        let s = h.status().unwrap();
        assert_eq!((&s["branch"], &s["dirty"]), (&json!("main"), &json!([])));
        assert_eq!(s["log"][0]["message"], "Initial settings");

        gain(64);
        assert_eq!(h.status().unwrap()["dirty"], json!(["settings.json"]));
        let first = h.commit("gain 64").unwrap().unwrap();
        assert_eq!(first.message, "gain 64");
        assert_eq!(h.commit("nothing").unwrap(), None);

        fs::write(layouts.join("event one.csv"), "id,x\n").unwrap();
        gain(128);
        let s = h.status().unwrap();
        assert_eq!(
            s["summary"],
            "Analog gain 64→128, added layout event one.csv"
        );
        assert!(h.show(None).unwrap().contains("event one.csv"));
        h.commit("event layout, gain 128").unwrap();
        assert!(h.show(Some(&first.sha)).unwrap().contains("gain 64"));

        h.restore(&first.sha).unwrap();
        assert_eq!(store.load().analog_gain, 64);
        assert!(!layouts.join("event one.csv").exists());
        let s = h.status().unwrap();
        let newest = s["log"][0]["message"].as_str().unwrap();
        assert_eq!(newest, format!("Restore {} (gain 64)", first.short));
        assert_eq!(h.restore(&first.sha).unwrap(), None);

        h.switch("practice", true).unwrap();
        gain(200);
        assert!(h.switch("main", false).unwrap_err().contains("uncommitted"));
        assert!(h.restore(&first.sha).unwrap_err().contains("uncommitted"));
        fs::create_dir_all(&layouts).unwrap(); // git removes empty folders
        fs::write(layouts.join("new.csv"), "id,x\n").unwrap();
        h.discard().unwrap();
        assert!(store.load().analog_gain == 64 && !layouts.join("new.csv").exists());

        gain(32);
        assert_eq!(h.commit("").unwrap().unwrap().message, "Analog gain 64→32");
        h.switch("main", false).unwrap();
        assert_eq!(store.load().analog_gain, 64);
        assert_eq!(h.status().unwrap()["branches"], json!(["main", "practice"]));
        for bad in ["../x", "a b", "", "-f", "@{-1}"] {
            assert!(h.switch(bad, true).is_err(), "{bad}");
        }
        for bad in ["", "HEAD", "--all", "abcdef1234"] {
            assert!(h.show(Some(bad)).is_err(), "{bad}");
        }
        assert!(dir.join("frame.raw").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
