//! The git repository that has the settings of all cameras, through the person's own git.
//!
//! It's their robot code, so this is careful: it reads commits instead of files, and writes
//! branches directly. The files they have checked out, their branch and their index never
//! change. It only adds commits to branches other than `main`, and only touches
//! `lodestone-config/` in them.
use crate::Result;
use lodestone_common::config_folder::{FOLDER, Files};
use lodestone_common::sync::MAIN;
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

pub struct Repo {
    pub path: PathBuf,
    /// Its first commit, which is the same in every copy.
    pub id: String,
    pub name: String,
}

/// What `main` is now.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Main {
    pub commit: String,
    /// The remote's `main` is newer than the one here.
    pub from_remote: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Pushed {
    /// Page that opens a pull request, if the remote is on a site where that's known.
    pub pull_request: Option<String>,
}

fn command(folder: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(folder);
    c.env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        c.env_remove(name);
    }
    c
}

/// Runs git, and gives what it printed, and whether it succeeded.
fn finish(mut c: Command, input: &[u8]) -> Result<(bool, Vec<u8>, String)> {
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            "Git isn't installed on this computer. Lodestar needs it for this.".to_string()
        }
        _ => format!("Can't run git: {e}"),
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        // Git may have quit already; its own message says why
        let _ = stdin.write_all(input);
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("Can't run git: {e}"))?;
    let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Ok((out.status.success(), out.stdout, why))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

/// The web page of a remote like `git@github.com:team/robot.git`.
fn web_page(url: &str) -> Option<String> {
    let rest = if let Some(rest) = url.strip_prefix("https://") {
        rest.to_string()
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        rest.to_string()
    } else {
        let (host, path) = url.split_once(':')?;
        if host.contains('/') {
            return None;
        }
        format!("{host}/{path}")
    };
    // Whoever signs in, or a token, has no place in a link
    let (host, path) = rest.split_once('/')?;
    let host = host.rsplit('@').next()?.split(':').next()?;
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    Some(format!("https://{host}/{path}"))
}

fn pull_request_page(url: &str, branch: &str) -> Option<String> {
    let page = web_page(url)?;
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"-._~/".contains(&b);
    let branch: String = branch
        .bytes()
        .map(|b| match safe(b) {
            true => char::from(b).to_string(),
            false => format!("%{b:02X}"),
        })
        .collect();
    let host = page.strip_prefix("https://")?.split('/').next()?;
    match host {
        "github.com" => Some(format!("{page}/compare/{MAIN}...{branch}?expand=1")),
        "gitlab.com" => Some(format!(
            "{page}/-/merge_requests/new?merge_request%5Bsource_branch%5D={branch}"
        )),
        _ => None,
    }
}

impl Repo {
    /// Opens the repository that `folder` is in.
    pub fn open(folder: &Path) -> Result<Self> {
        let mut c = command(folder);
        c.args(["rev-parse", "--show-toplevel"]);
        let (ok, top, _) = finish(c, b"")?;
        if !ok {
            let folder = folder.display();
            return Err(format!("{folder} isn't in a git repository."));
        }
        let path = PathBuf::from(text(&top));
        let name = path.file_name().unwrap_or_default();
        let mut repo = Self {
            name: name.to_string_lossy().into_owned(),
            path,
            id: String::new(),
        };
        if repo.git(&["rev-parse", "--is-shallow-repository"])? == "true" {
            return Err(format!(
                "This copy of {} doesn't have its whole history. Run git fetch --unshallow in it \
                 first.",
                repo.name
            ));
        }
        let main = repo.main()?.commit;
        // Several, if other repositories were merged into it
        let firsts = repo.git(&["rev-list", "--max-parents=0", &main])?;
        repo.id = firsts.lines().min().unwrap_or_default().into();
        Ok(repo)
    }

    /// Copies a repository to a new folder.
    pub fn clone(url: &str, folder: &Path) -> Result<Self> {
        let mut c = command(Path::new("."));
        c.args(["clone", "-q", "--", url]).arg(folder);
        match finish(c, b"")? {
            (true, ..) => Self::open(folder),
            (false, _, why) => Err(format!("Can't clone it: {why}")),
        }
    }

    fn try_git(&self, args: &[&str]) -> Result<(bool, String, String)> {
        let mut c = command(&self.path);
        c.args(args);
        finish(c, b"").map(|(ok, out, why)| (ok, text(&out), why))
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        match self.try_git(args)? {
            (true, out, _) => Ok(out),
            (false, _, why) if why.is_empty() => Err(format!("git {} failed.", args[0])),
            (false, _, why) => Err(format!("Git says: {why}")),
        }
    }

    /// The commit that a branch or remote branch is at.
    fn at(&self, reference: &str) -> Result<Option<String>> {
        let commit = format!("{reference}^{{commit}}");
        let (ok, sha, _) = self.try_git(&["rev-parse", "--verify", "--quiet", &commit])?;
        Ok(ok.then_some(sha))
    }

    /// The remote to use: `origin`, or else the only one there is.
    fn remote(&self) -> Result<Option<String>> {
        let all = self.git(&["remote"])?;
        let mut all = all.lines();
        let first = all.next();
        let origin = first == Some("origin") || all.any(|r| r == "origin");
        Ok(if origin { Some("origin") } else { first }.map(Into::into))
    }

    fn contains(&self, newer: &str, older: &str) -> Result<bool> {
        let args = ["merge-base", "--is-ancestor", older, newer];
        self.try_git(&args).map(|(yes, ..)| yes)
    }

    /// The local `main` or the remote's, whichever has everything the other has.
    pub fn main(&self) -> Result<Main> {
        let here = self.at(&format!("refs/heads/{MAIN}"))?;
        let there = match self.remote()? {
            Some(remote) => self.at(&format!("refs/remotes/{remote}/{MAIN}"))?,
            None => None,
        };
        let (commit, from_remote) = match (here, there) {
            (None, None) => return Err(format!("{} has no branch called main.", self.name)),
            (Some(here), None) => (here, false),
            (None, Some(there)) => (there, true),
            (Some(here), Some(there)) => {
                if self.contains(&here, &there)? {
                    (here, false)
                } else if self.contains(&there, &here)? {
                    (there, true)
                } else {
                    return Err(format!(
                        "main of {} went two ways: this computer and the remote each have commits \
                         that the other doesn't. Merge them with git first.",
                        self.name
                    ));
                }
            }
        };
        Ok(Main {
            commit,
            from_remote,
        })
    }

    /// Whether this copy has a commit.
    pub fn has(&self, commit: &str) -> Result<bool> {
        let hex = commit.len() >= 7 && commit.bytes().all(|b| b.is_ascii_hexdigit());
        Ok(hex && self.at(commit)?.is_some())
    }

    /// The commit a branch is at, here or on the remote.
    pub fn branch(&self, name: &str) -> Result<Option<String>> {
        if let Some(sha) = self.at(&format!("refs/heads/{name}"))? {
            return Ok(Some(sha));
        }
        match self.remote()? {
            Some(remote) => self.at(&format!("refs/remotes/{remote}/{name}")),
            None => Ok(None),
        }
    }

    /// `lodestone-config/` as it is in a commit. Empty if it isn't there.
    pub fn files(&self, commit: &str) -> Result<Files> {
        let mut c = command(&self.path);
        c.args(["ls-tree", "-r", "-z", commit, "--"]);
        c.arg(format!("{FOLDER}/"));
        let (ok, list, why) = finish(c, b"")?;
        if !ok {
            return Err(format!("Git says: {why}"));
        }
        let list = String::from_utf8_lossy(&list).into_owned();
        // "100644 blob <sha>\t<path>"; links and submodules aren't settings
        let entry = |line: &str| {
            let (about, path) = line.split_once('\t')?;
            let name = path.strip_prefix(FOLDER)?.strip_prefix('/')?;
            let mut about = about.split(' ');
            let plain = about.next()?.starts_with("100") && about.next()? == "blob";
            plain.then_some((name.to_string(), about.next()?.to_string()))
        };
        let entries: Vec<_> = list.split('\0').filter_map(entry).collect();
        let wanted: String = entries.iter().map(|(_, sha)| format!("{sha}\n")).collect();
        let mut c = command(&self.path);
        c.args(["cat-file", "--batch"]);
        let (ok, mut out, why) = finish(c, wanted.as_bytes())?;
        let mut files = Files::new();
        for (name, _) in entries {
            // "<sha> blob <size>\n<contents>\n"
            let taken = out.iter().position(|b| *b == b'\n').and_then(|end| {
                let size = text(&out[..end])
                    .rsplit(' ')
                    .next()?
                    .parse::<usize>()
                    .ok()?;
                let contents = out.get(end + 1..end + 1 + size)?.to_vec();
                Some((contents, end + 2 + size))
            });
            let Some((contents, used)) = taken.filter(|_| ok) else {
                return Err(format!("Can't read {FOLDER}/{name} from git. {why}"));
            };
            out.drain(..used.min(out.len()));
            files.insert(name, contents);
        }
        Ok(files)
    }

    /// Which branches are checked out, here or in another worktree.
    fn checked_out(&self) -> Result<Vec<String>> {
        let list = self.git(&["worktree", "list", "--porcelain"])?;
        let branches = list
            .lines()
            .filter_map(|l| l.strip_prefix("branch refs/heads/"));
        Ok(branches.map(Into::into).collect())
    }

    /// Adds a commit to a branch, in which `lodestone-config/` has exactly these files. A branch
    /// that doesn't exist starts from `main`. Returns the commit; without a difference, that's
    /// the one the branch was at.
    pub fn commit(&self, branch: &str, files: &Files, message: &str) -> Result<String> {
        if branch == MAIN {
            return Err("Lodestar never changes main. Use another branch.".into());
        }
        let (fine, same, _) = self.try_git(&["check-ref-format", "--branch", branch])?;
        if !fine || same != branch {
            return Err(format!("'{branch}' can't be the name of a branch."));
        }
        if self.checked_out()?.iter().any(|b| b == branch) {
            return Err(format!(
                "You have {branch} checked out in {}. Switch to another branch there first, so \
                 that Lodestar doesn't change files you may be working on.",
                self.name
            ));
        }
        let local = self.at(&format!("refs/heads/{branch}"))?;
        let parent = match &local {
            Some(sha) => sha.clone(),
            None => self.branch(branch)?.unwrap_or(self.main()?.commit),
        };
        let index = Index::new();
        let run = |args: &[&str], input: &[u8]| {
            let mut c = command(&self.path);
            c.args(args).env("GIT_INDEX_FILE", &index.0);
            match finish(c, input)? {
                (true, out, _) => Ok(text(&out)),
                (false, _, why) => Err(format!("Git says: {why}")),
            }
        };
        run(&["read-tree", &parent], b"")?;
        let folder = format!("{FOLDER}/");
        let args = ["rm", "-r", "-q", "--cached", "--ignore-unmatch", "--"];
        run(&[&args[..], &[&folder]].concat(), b"")?;
        let mut entries = Vec::new();
        for (name, contents) in files {
            // As they are: no line ending conversion
            let sha = run(&["hash-object", "-w", "--stdin", "--no-filters"], contents)?;
            entries.extend(format!("100644 {sha}\t{folder}{name}\0").into_bytes());
        }
        run(&["update-index", "-z", "--index-info"], &entries)?;
        let tree = run(&["write-tree"], b"")?;
        let commit = if tree == self.git(&["rev-parse", &format!("{parent}^{{tree}}")])? {
            parent
        } else {
            let args = ["commit-tree", &tree, "-p", &parent, "-F", "-"];
            run(&args, message.as_bytes())?
        };
        // Only if nobody moved the branch since; the zeros mean that it mustn't exist
        let was = local.unwrap_or_else(|| "0".repeat(commit.len()));
        let reference = format!("refs/heads/{branch}");
        let why = "lodestar: camera settings";
        self.git(&["update-ref", "-m", why, &reference, &commit, &was])?;
        Ok(commit)
    }

    /// Gets what's new from the remote. False if there's no remote.
    pub fn fetch(&self) -> Result<bool> {
        let Some(remote) = self.remote()? else {
            return Ok(false);
        };
        self.git(&["fetch", "-q", &remote]).map(|_| true)
    }

    /// Sends a branch to the remote.
    pub fn push(&self, branch: &str) -> Result<Pushed> {
        let Some(remote) = self.remote()? else {
            return Err(format!("{} has no remote to push to.", self.name));
        };
        if branch == MAIN {
            return Err("Lodestar never pushes main.".into());
        }
        let reference = format!("refs/heads/{branch}:refs/heads/{branch}");
        self.git(&["push", "-q", "--set-upstream", &remote, &reference])?;
        let url = self.git(&["remote", "get-url", &remote])?;
        Ok(Pushed {
            pull_request: pull_request_page(&url, branch),
        })
    }
}

/// An index of our own, so that the person's isn't touched.
struct Index(PathBuf);

impl Index {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lodestar-index-{}-{n}", std::process::id());
        Self(std::env::temp_dir().join(name))
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("lodestar-repo-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        /// A repository with some robot code in it.
        fn repository(&self, name: &str) -> Repo {
            let path = self.0.join(name);
            fs::create_dir_all(&path).unwrap();
            git(&path, &["init", "-q", "-b", "main"]);
            identify(&path);
            fs::write(path.join("Robot.java"), "class Robot {}\n").unwrap();
            git(&path, &["add", "-A"]);
            git(&path, &["commit", "-q", "-m", "Robot code"]);
            Repo::open(&path).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn git(path: &Path, args: &[&str]) -> String {
        let mut c = command(path);
        c.args(args);
        let (ok, out, why) = finish(c, b"").unwrap();
        assert!(ok, "git {args:?}: {why}");
        text(&out)
    }

    fn identify(path: &Path) {
        git(path, &["config", "user.name", "Someone"]);
        git(path, &["config", "user.email", "someone@example.com"]);
        git(path, &["config", "commit.gpgsign", "false"]);
    }

    fn files(gain: &str) -> Files {
        let file = |name: &str, text: &str| (name.to_string(), text.as_bytes().to_vec());
        Files::from([
            file("lodestone.json", "{\"format\": 1}\r\n"),
            file("shared.json", gain),
        ])
    }

    #[test]
    fn writes_branches_and_nothing_else() {
        let folder = Folder::new("write");
        let repo = folder.repository("robot");
        let main = repo.main().unwrap().commit;
        assert_eq!(
            (repo.id.as_str(), repo.name.as_str()),
            (main.as_str(), "robot")
        );
        assert!(repo.files(&main).unwrap().is_empty());
        // Work in progress, staged and not
        fs::write(repo.path.join("Robot.java"), "class Robot { }\n").unwrap();
        fs::write(repo.path.join("New.java"), "class New {}\n").unwrap();
        git(&repo.path, &["add", "New.java"]);
        let before = git(&repo.path, &["status", "--porcelain=v2", "--branch"]);

        let first = repo.commit("lodestone/a", &files("1"), "Gain 1").unwrap();
        let mut second = files("2");
        second.insert("cameras/front left.json".into(), vec![0, 255, 10]);
        let second_commit = repo.commit("lodestone/a", &second, "Gain 2").unwrap();
        assert_eq!(repo.files(&second_commit).unwrap(), second);
        assert_eq!(repo.files(&first).unwrap(), files("1"));
        // A file that's gone is gone, and the robot code is still there
        let third = repo.commit("lodestone/a", &files("3"), "Gain 3").unwrap();
        assert_eq!(repo.files(&third).unwrap(), files("3"));
        let all = git(&repo.path, &["ls-tree", "-r", "--name-only", &third]);
        assert!(
            all.contains("Robot.java") && !all.contains("New.java"),
            "{all}"
        );
        assert_eq!(
            repo.commit("lodestone/a", &files("3"), "Again").unwrap(),
            third
        );
        let log = git(&repo.path, &["log", "--format=%an %s", "lodestone/a"]);
        assert_eq!(log.lines().next(), Some("Someone Gain 3"));
        assert_eq!(log.lines().count(), 4);

        assert_eq!(
            git(&repo.path, &["status", "--porcelain=v2", "--branch"]),
            before
        );
        assert_eq!(repo.main().unwrap().commit, main);
        assert!(repo.has(&first).unwrap());
        assert!(!repo.has("1234567890").unwrap() && !repo.has("main").unwrap());

        for bad in ["main", "a b", "", "-x"] {
            assert!(repo.commit(bad, &files("1"), "x").is_err(), "{bad}");
        }
        git(&repo.path, &["stash", "-q"]);
        git(&repo.path, &["switch", "-q", "lodestone/a"]);
        let e = repo.commit("lodestone/a", &files("4"), "x").unwrap_err();
        assert!(e.contains("checked out"), "{e}");
    }

    #[test]
    fn picks_the_newer_main_and_pushes() {
        let folder = Folder::new("remote");
        let a = folder.repository("a");
        let shared = folder.0.join("shared.git");
        git(
            &folder.0,
            &["init", "-q", "--bare", "-b", "main", "shared.git"],
        );
        assert!(!a.fetch().unwrap(), "no remote yet");
        assert!(a.push("x").is_err());
        git(
            &a.path,
            &["remote", "add", "origin", shared.to_str().unwrap()],
        );
        git(&a.path, &["push", "-q", "origin", "main"]);
        let b = Repo::clone(shared.to_str().unwrap(), &folder.0.join("b")).unwrap();
        identify(&b.path);
        assert_eq!(a.id, b.id);

        git(&b.path, &["commit", "-q", "--allow-empty", "-m", "Newer"]);
        assert!(!b.main().unwrap().from_remote);
        git(&b.path, &["push", "-q", "origin", "main"]);
        assert_ne!(a.main().unwrap().commit, b.main().unwrap().commit);
        assert!(a.fetch().unwrap());
        let main = a.main().unwrap();
        assert!(main.from_remote && main.commit == b.main().unwrap().commit);
        // A new branch starts from there, and the other computer gets it
        let made = a.commit("lodestone/x", &files("1"), "Gain 1").unwrap();
        assert_eq!(git(&a.path, &["rev-parse", "lodestone/x~"]), main.commit);
        assert_eq!(a.push("lodestone/x").unwrap().pull_request, None);
        assert!(a.push("main").is_err());
        assert_eq!(b.branch("lodestone/x").unwrap(), None);
        b.fetch().unwrap();
        assert_eq!(b.branch("lodestone/x").unwrap(), Some(made.clone()));
        // Going on from a branch that's only on the remote
        let more = b.commit("lodestone/x", &files("2"), "Gain 2").unwrap();
        assert_eq!(git(&b.path, &["rev-parse", &format!("{more}~")]), made);

        git(
            &a.path,
            &["commit", "-q", "--allow-empty", "-m", "Another way"],
        );
        assert!(a.main().unwrap_err().contains("went two ways"));
        assert!(Repo::open(&folder.0).is_err());
    }

    #[test]
    fn links_to_pull_requests() {
        let page = "https://github.com/team/robot/compare/main...lodestone/a%23b?expand=1";
        for url in [
            "git@github.com:team/robot.git",
            "https://github.com/team/robot",
            "https://someone:token@github.com/team/robot.git",
            "ssh://git@github.com:22/team/robot.git",
        ] {
            assert_eq!(
                pull_request_page(url, "lodestone/a#b").as_deref(),
                Some(page)
            );
        }
        let gitlab = pull_request_page("git@gitlab.com:t/r.git", "x").unwrap();
        assert!(gitlab.starts_with("https://gitlab.com/t/r/-/merge_requests/new?"));
        for url in [
            "/home/someone/robot.git",
            "../x",
            "https://git.example.com/t/r",
        ] {
            assert_eq!(pull_request_page(url, "x"), None, "{url}");
        }
    }
}
