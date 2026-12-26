//! Replaces this Lodestar with a newer one from GitHub, and tells which versions are newer.
use crate::Result;
use crate::flash::{Progress, curl, download, quiet};
use semver::Version;
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

/// Of this Lodestar, and of the Lodestone it comes with.
pub const OURS: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://api.github.com/repos/MW-0901/lodestone/releases?per_page=30";
/// Next to what gets replaced, so that everything only has to be renamed.
const WORK: &str = ".lodestar-update";
const PROGRAM: &str = if cfg!(windows) {
    "Lodestar.exe"
} else {
    "lodestar"
};

/// `false` if one of them isn't a version.
pub fn is_newer(version: &str, than: &str) -> bool {
    let parse = |v: &str| Version::parse(v.trim()).ok();
    matches!((parse(version), parse(than)), (Some(a), Some(b)) if a > b)
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

/// The file for this system.
fn package(version: &str) -> String {
    let system = match std::env::consts::OS {
        "windows" => "windows-x86_64.zip",
        "macos" => "macos-arm64.zip",
        _ => "linux-x86_64.tar.gz",
    };
    format!("lodestar-{version}-{system}")
}

/// The newest one that's worth getting. Only a pre-release updates to another pre-release.
fn pick(releases: Vec<Release>, ours: &str) -> Option<String> {
    let ours = Version::parse(ours).ok()?;
    let fits = |r: &Release| {
        let version = Version::parse(r.tag_name.strip_prefix('v')?).ok()?;
        let has = |name: &str| r.assets.iter().any(|a| a.name == name);
        let good = !r.draft
            && version > ours
            && (version.pre.is_empty() || !ours.pre.is_empty())
            && has("SHA256SUMS")
            && has(&package(&version.to_string()));
        good.then_some(version)
    };
    let newest = releases.iter().filter_map(fits).max();
    newest.map(|v| v.to_string())
}

/// The version to update to, if there's a newer one.
pub fn check() -> Result<Option<String>> {
    let out = curl(&["--max-time", "20", RELEASES]).output();
    let out = out.map_err(|e| format!("Can't run curl, which looks for updates: {e}"))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Can't look for updates: {}", said.trim()));
    }
    let releases = serde_json::from_slice(&out.stdout);
    let releases = releases.map_err(|e| format!("Can't read GitHub's list of releases: {e}"))?;
    Ok(pick(releases, OURS))
}

/// A newer Lodestar that's unpacked next to this one.
pub struct Ready {
    pub version: String,
    place: Place,
    files: PathBuf,
    download: PathBuf,
}

/// Downloads that version and unpacks it, without changing this one. `exe` is the program that's
/// running, and `folder` is for the download.
pub fn prepare(exe: &Path, folder: &Path, version: &str, progress: &Progress) -> Result<Ready> {
    if !is_newer(version, OURS) {
        return Err(format!("Lodestar {version} isn't newer than this one."));
    }
    let place = Place::of(exe)?;
    place.prepare()?; // before the download, in case it can't be done
    let files = download(folder, version, &package(version), progress).and_then(|archive| {
        let files = place.unpack(&archive);
        files.inspect_err(|_| drop(fs::remove_dir_all(folder)))
    });
    Ok(Ready {
        version: version.into(),
        files: files.inspect_err(|_| place.clean())?,
        place,
        download: folder.into(),
    })
}

impl Ready {
    /// Puts it where this one is, and returns what to open. If that fails, this one stays.
    pub fn swap(self) -> Result<PathBuf> {
        let result = self.place.swap(&self.files);
        // On Windows, the old program can't be deleted while it runs. The new one does it.
        self.place.clean();
        let _ = fs::remove_dir_all(self.download);
        result
    }
}

/// Deletes what the last update left behind.
pub fn clean(exe: &Path) {
    if let Ok(place) = Place::of(exe) {
        place.clean();
    }
}

/// Where a Lodestar is.
struct Place {
    root: PathBuf,
    /// The program on Windows and Linux, and the app on macOS: its name here and in the download.
    name: PathBuf,
    shipped_as: &'static str,
}

impl Place {
    fn of(exe: &Path) -> Result<Self> {
        let app = exe
            .ancestors()
            .find(|p| p.extension().is_some_and(|e| e == "app"));
        let (main, shipped_as) = match app {
            Some(app) => (app, "Lodestar.app"),
            None => (exe, PROGRAM),
        };
        // macOS runs a new download from a hidden read-only copy
        if exe
            .components()
            .any(|c| c.as_os_str() == "AppTranslocation")
        {
            return Err(
                "Move Lodestar into your Applications folder and open it there. Then it can update."
                    .into(),
            );
        }
        let (Some(root), Some(name)) = (main.parent(), main.file_name()) else {
            return Err("Lodestar can't tell where it is.".into());
        };
        if app.is_none() && !root.join("lodestone-aarch64").exists() {
            return Err("This Lodestar didn't come from a download, so it can't update.".into());
        }
        Ok(Self {
            root: root.into(),
            name: name.into(),
            shipped_as,
        })
    }

    fn work(&self) -> PathBuf {
        self.root.join(WORK)
    }

    fn clean(&self) {
        let _ = fs::remove_dir_all(self.work());
    }

    fn prepare(&self) -> Result<()> {
        self.clean();
        let made = fs::create_dir_all(self.work().join("new"));
        let made = made.and_then(|()| fs::create_dir_all(self.work().join("old")));
        made.map_err(|e| {
            let root = self.root.display();
            format!("Lodestar can't change its own folder, {root} ({e}). Move it to one of yours, or download the new version yourself.")
        })
    }

    /// Returns the folder with everything that was in the archive.
    fn unpack(&self, archive: &Path) -> Result<PathBuf> {
        let new = self.work().join("new");
        unpack(archive, &new)?;
        let inside = fs::read_dir(&new).ok().and_then(|d| d.flatten().next());
        let files = inside.map(|f| f.path()).unwrap_or_default();
        if !files.join(self.shipped_as).exists() {
            return Err("There's no Lodestar in the download.".into());
        }
        Ok(files)
    }

    /// Puts back everything if anything goes wrong.
    fn swap(&self, new: &Path) -> Result<PathBuf> {
        let old = self.work().join("old");
        let failed = |e: std::io::Error| format!("Can't put the new Lodestar in place: {e}");
        let mut done: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
        let mut swap = || {
            let mut files: Vec<_> = fs::read_dir(new)?.collect::<std::io::Result<_>>()?;
            // The program itself comes last, so there's always one that opens
            files.sort_by_key(|f| f.file_name() == self.shipped_as);
            for file in files {
                let main = file.file_name() == self.shipped_as;
                // Next to an app, there may be anything
                if !main && self.shipped_as.ends_with(".app") {
                    continue;
                }
                let name = if main {
                    self.name.clone()
                } else {
                    file.file_name().into()
                };
                let (to, kept) = (self.root.join(&name), old.join(&name));
                let had = to.symlink_metadata().is_ok();
                if had {
                    fs::rename(&to, &kept)?;
                }
                done.push((to.clone(), had.then_some(kept)));
                fs::rename(file.path(), &to)?;
            }
            Ok(())
        };
        if let Err(e) = swap() {
            for (to, kept) in done.into_iter().rev() {
                if to.symlink_metadata().is_ok() {
                    let _ = fs::rename(&to, new.join(to.file_name().unwrap_or_default()));
                }
                if let Some(kept) = kept {
                    let _ = fs::rename(kept, &to);
                }
            }
            return Err(failed(e));
        }
        Ok(self.root.join(&self.name))
    }
}

/// Windows and macOS come with a `tar` that unpacks .zip files too.
fn unpack(archive: &Path, to: &Path) -> Result<()> {
    let tar = match std::env::var_os("SystemRoot").filter(|_| cfg!(windows)) {
        // Another one may come first in the PATH
        Some(windows) => Path::new(&windows).join("System32").join("tar.exe"),
        None => "tar".into(),
    };
    let out = quiet(tar)
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(to)
        .output()
        .map_err(|e| format!("Can't run tar, which unpacks the new Lodestar: {e}"))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Can't unpack the new Lodestar: {}", said.trim()));
    }
    Ok(())
}

/// Opens the new one. This one has to close then.
pub fn open(new: &Path) -> Result<()> {
    let mut command = if new.extension().is_some_and(|e| e == "app") {
        let mut open = quiet("open");
        open.arg("-n").arg(new);
        open
    } else {
        quiet(new)
    };
    let started = command.spawn().map(|_| ());
    started
        .map_err(|e| format!("Lodestar is updated, but can't open again by itself ({e}). Open it."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_which_is_newer() {
        for (a, b) in [
            ("0.5.0-rc.10", "0.5.0-rc.9"),
            ("0.5.0", "0.5.0-rc.10"),
            ("0.5.0-rc.1", "0.5.0-dev"),
            ("0.10.0", "0.9.9"),
        ] {
            assert!(is_newer(a, b) && !is_newer(b, a), "{a} {b}");
        }
        assert!(!is_newer("0.5.0", "0.5.0") && !is_newer("", "0.5.0") && !is_newer("9", "0.5.0"));
    }

    fn release(tag: &str, draft: bool, complete: bool) -> Release {
        let version = tag.trim_start_matches('v');
        let names = [package(version), "SHA256SUMS".into()];
        let assets = names.into_iter().take(if complete { 2 } else { 1 });
        Release {
            tag_name: tag.into(),
            draft,
            assets: assets.map(|name| Asset { name }).collect(),
        }
    }

    #[test]
    fn picks_the_newest_one_that_fits() {
        let all = || {
            vec![
                release("v0.6.0-rc.2", false, true),
                release("v0.6.0-rc.10", false, true),
                release("v0.6.0-rc.11", true, true),
                release("v0.6.0-rc.12", false, false),
                release("v0.5.1", false, true),
                release("other", false, true),
            ]
        };
        assert_eq!(pick(all(), "0.5.0-rc.9").as_deref(), Some("0.6.0-rc.10"));
        // Nobody gets a pre-release without having one already
        assert_eq!(pick(all(), "0.5.0").as_deref(), Some("0.5.1"));
        assert_eq!(pick(all(), "0.6.0-rc.10"), None);
    }

    /// With the name it has here, and what's running in it.
    fn main_file(root: &Path) -> (PathBuf, PathBuf) {
        if cfg!(target_os = "macos") {
            let app = root.join("Star.app");
            (app.join("Contents/MacOS/lodestar"), app)
        } else {
            let exe = root.join(if cfg!(windows) { "Star.exe" } else { "star" });
            (exe.clone(), exe)
        }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn replaces_everything_or_nothing() {
        let dir = std::env::temp_dir().join(format!("lodestar-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (root, made) = (dir.join("mine"), dir.join("made"));
        let (exe, main) = main_file(&root);
        let mac = cfg!(target_os = "macos");
        // Someone gave it another name, and keeps something else there
        write(&exe, "old");
        write(&root.join("mine"), "x");
        write(&root.join("lodestone-aarch64"), "old");
        write(&root.join("rpiboot/gone"), "old");
        let new = made.join("lodestar-9.0.0-test");
        let inside = match mac {
            true => new.join("Lodestar.app/Contents/MacOS/lodestar"),
            false => new.join(PROGRAM),
        };
        write(&inside, "new");
        write(&new.join("lodestone-aarch64"), "new");
        write(&new.join("rpiboot/rpiboot"), "new");
        write(&new.join("LICENSE"), "new");
        let archive = dir.join(if cfg!(target_os = "linux") {
            "a.tar.gz"
        } else {
            "a.zip"
        });
        // Like `unpack`, with the system's own on Windows
        let tar = match std::env::var_os("SystemRoot").filter(|_| cfg!(windows)) {
            Some(windows) => Path::new(&windows).join("System32/tar.exe"),
            None => "tar".into(),
        };
        let mut pack = quiet(tar);
        pack.arg("-acf").arg(&archive).arg("-C").arg(&made);
        let packed = pack.arg("lodestar-9.0.0-test").status();
        assert!(packed.unwrap().success());
        let read = |path: &Path| fs::read_to_string(path).unwrap_or_default();

        let place = Place::of(&exe).unwrap();
        // Something's in the way of keeping the old one
        place.prepare().unwrap();
        let files = place.unpack(&archive).unwrap();
        let in_the_way = root.join(WORK).join("old").join(main.file_name().unwrap());
        write(&in_the_way.join("full"), "");
        assert!(place.swap(&files).is_err());
        assert_eq!(read(&exe), "old");
        assert_eq!(read(&root.join("lodestone-aarch64")), "old");
        assert_eq!(read(&root.join("rpiboot/gone")), "old");
        assert!(!root.join("LICENSE").exists());

        // Windows doesn't let anyone delete a program that's running
        #[cfg(windows)]
        let mut running = {
            let windows = std::env::var_os("SystemRoot").unwrap();
            fs::copy(Path::new(&windows).join("System32/PING.EXE"), &exe).unwrap();
            let mut ping = quiet(&exe);
            ping.args(["-n", "30", "127.0.0.1"]).spawn().unwrap()
        };
        place.prepare().unwrap();
        let files = place.unpack(&archive).unwrap();
        assert_eq!(read(&root.join("lodestone-aarch64")), "old");
        assert_eq!(place.swap(&files).unwrap(), main);
        #[cfg(windows)]
        {
            assert!(running.try_wait().unwrap().is_none());
            running.kill().unwrap();
            running.wait().unwrap();
        }
        clean(&exe);
        assert_eq!(
            (read(&exe), read(&root.join("mine"))),
            ("new".into(), "x".into())
        );
        let others = if mac { "old" } else { "new" };
        assert_eq!(read(&root.join("lodestone-aarch64")), others);
        assert_eq!(root.join("LICENSE").exists(), !mac);
        assert_eq!(root.join("rpiboot/gone").exists(), mac);
        assert!(!root.join(WORK).exists() && !root.join(PROGRAM).exists());
        if !mac {
            fs::remove_file(root.join("lodestone-aarch64")).unwrap();
            assert!(Place::of(&exe).is_err());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn finds_the_app_on_a_mac() {
        let place = Place::of(Path::new("/Apps/Star 2.app/Contents/MacOS/lodestar")).unwrap();
        assert_eq!(
            (place.root, place.name),
            ("/Apps".into(), "Star 2.app".into())
        );
        let hidden = "/private/var/folders/x/AppTranslocation/1/d/Lodestar.app/Contents/MacOS/x";
        assert!(Place::of(Path::new(hidden)).is_err());
    }
}
