//! Writes Lodestone's image onto a Luma, or anything else that shows up as a USB drive.
//! Raspberry Pi's `rpiboot`, which Lodestar comes with, makes the Luma's storage show up first.
//!
//! **Not tried on a real Luma yet.**
use crate::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

const RELEASES: &str = "https://github.com/MW-0901/lodestone/releases/download";
const BLOCK: usize = 4 << 20;
/// How much may be waiting in memory, so that the progress is what's really on the drive.
const SYNC_EVERY: u64 = 64 << 20;
const STOPPED: &str = "Stopped.";

// ---- drives

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Drive {
    /// What Linux calls it, such as `sda`.
    pub id: String,
    /// Different every time something is plugged in, so that `sda` can't turn into another drive.
    pub seq: u64,
    pub name: String,
    pub size: u64,
    /// It says it's a Raspberry Pi's own storage, through rpiboot.
    pub pi: bool,
    /// Partitions the desktop has opened, which have to be closed first.
    #[serde(default)]
    pub open: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Drives {
    /// Lodestar can write to drives on this system.
    pub supported: bool,
    pub drives: Vec<Drive>,
    /// A Raspberry Pi or Luma is connected and waiting for rpiboot.
    pub waiting: bool,
}

fn text(path: impl AsRef<Path>) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    text.trim().into()
}

fn names(dir: impl AsRef<Path>) -> Vec<String> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all: Vec<_> = entries
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    all.sort();
    all
}

/// USB drives and SD cards that nothing on this computer depends on.
pub fn drives() -> Drives {
    drives_in(Path::new("/"))
}

fn drives_in(root: &Path) -> Drives {
    let usb = root.join("sys/bus/usb/devices");
    let is = |d: &String, file, value| text(usb.join(d).join(file)) == value;
    let waiting = |d: &String| is(d, "idVendor", "0a5c") && is(d, "idProduct", "2712");
    let blocks = names(root.join("sys/block"));
    Drives {
        supported: cfg!(target_os = "linux"),
        drives: blocks.iter().filter_map(|id| drive(root, id)).collect(),
        waiting: names(&usb).iter().any(waiting),
    }
}

fn drive(root: &Path, id: &str) -> Option<Drive> {
    let dir = fs::canonicalize(root.join("sys/block").join(id)).ok()?;
    let inside = dir.strip_prefix(fs::canonicalize(root).ok()?).ok()?;
    let usb = inside
        .iter()
        .any(|c| c.to_string_lossy().starts_with("usb"));
    let card = text(dir.join("device/type")) == "SD";
    let size = text(dir.join("size")).parse::<u64>().ok()? * 512;
    if !(usb || card) || size == 0 || text(dir.join("ro")) == "1" {
        return None;
    }

    let mut parts = vec![id.to_string()];
    let children = names(&dir).into_iter();
    parts.extend(children.filter(|n| dir.join(n).join("partition").exists()));
    let mounts = text(root.join("proc/self/mountinfo"));
    let swaps = text(root.join("proc/swaps"));
    let mut open = Vec::new();
    for part in &parts {
        let at = if part == id {
            dir.clone()
        } else {
            dir.join(part)
        };
        let path = format!("/dev/{part}");
        let swap = |l: &str| l.split_whitespace().next() == Some(path.as_str());
        // Encrypted, or part of a bigger volume
        if !names(at.join("holders")).is_empty() || swaps.lines().any(swap) {
            return None;
        }
        let number = text(at.join("dev"));
        for line in mounts.lines() {
            let mut fields = line.split(' ');
            let (dev, folder) = (fields.nth(2)?, fields.nth(1)?);
            // Btrfs has numbers of its own, so look at the name as well
            let source = line.split(" - ").nth(1).and_then(|r| r.split(' ').nth(1));
            if dev != number && source != Some(path.as_str()) {
                continue;
            }
            // Desktops open drives here by themselves. Anywhere else, someone needs it.
            if !["/run/media/", "/media/"]
                .iter()
                .any(|d| folder.starts_with(d))
            {
                return None;
            }
            if !open.contains(part) {
                open.push(part.clone());
            }
        }
    }

    let field = |f| text(dir.join("device").join(f));
    let (vendor, model) = (field("vendor"), field("model"));
    let name = [vendor.as_str(), model.as_str(), field("name").as_str()].join(" ");
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(Drive {
        id: id.into(),
        seq: text(dir.join("diskseq")).parse().ok()?,
        pi: vendor.starts_with("mmcblk") || name.contains("Raspberry Pi"),
        name: if name.is_empty() { id.into() } else { name },
        size,
        open,
    })
}

/// The drive as it is now, if it's still the one that was picked.
fn still_there(picked: &Drive) -> Result<Drive> {
    let now = drives().drives.into_iter().find(|d| d.id == picked.id);
    now.filter(|d| d.seq == picked.seq && d.size == picked.size)
        .ok_or_else(|| {
            let name = &picked.name;
            format!("{name} was unplugged, or something is using it. Pick the drive again.")
        })
}

// ---- progress

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Step {
    #[default]
    Idle,
    Preparing,
    Downloading,
    Connecting,
    Writing,
    Checking,
}

#[derive(Default)]
pub struct Progress {
    now: Mutex<(Step, u64, u64)>,
    stop: AtomicBool,
}

impl Progress {
    /// The step, and how many bytes of how many it's done.
    pub fn now(&self) -> (Step, u64, u64) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, step: Step, done: u64, total: u64) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = (step, done, total);
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn go_on(&self) -> Result<()> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(STOPPED.into());
        }
        Ok(())
    }
}

// ---- the image

fn hex(hash: impl AsRef<[u8]>) -> String {
    hash.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Reads until the buffer is full or there's no more.
fn fill(from: &mut impl Read, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buffer.len() {
        match from.read(&mut buffer[n..]) {
            Ok(0) => break,
            Ok(more) => n += more,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn hash_file(path: &Path, progress: &Progress) -> Result<String> {
    let read = |e| format!("Can't read {}: {e}", path.display());
    let mut file = File::open(path).map_err(read)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; BLOCK];
    loop {
        progress.go_on()?;
        match fill(&mut file, &mut buffer).map_err(read)? {
            0 => return Ok(hex(hash.finalize())),
            n => hash.update(&buffer[..n]),
        }
    }
}

fn curl(args: &[&str]) -> Command {
    let mut c = Command::new("curl");
    c.args(["-fsSL", "--proto", "=https", "--connect-timeout", "15"]);
    c.args(args).stdin(Stdio::null());
    c
}

fn curl_failed(version: &str, code: Option<i32>, stderr: &[u8]) -> String {
    let said = String::from_utf8_lossy(stderr);
    match code {
        Some(22) if said.contains("404") => format!(
            "Lodestone {version} has no image to download on GitHub. Use an image file instead."
        ),
        _ => format!("Can't download the image: {}", said.trim()),
    }
}

fn fetch_text(version: &str, args: &[&str]) -> Result<String> {
    let out = curl(args).output();
    let out = out.map_err(|e| format!("Can't run curl, which downloads the image: {e}"))?;
    if !out.status.success() {
        return Err(curl_failed(version, out.status.code(), &out.stderr));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into())
}

/// This version's image, downloaded into `dir` unless it's already there.
fn download(dir: &Path, version: &str, progress: &Progress) -> Result<PathBuf> {
    let name = format!("lodestone-{version}-luma.img.xz");
    let path = dir.join(&name);
    let sum = dir.join(format!("{name}.sha256"));
    progress.set(Step::Preparing, 0, 0);
    if path.exists() && hash_file(&path, progress)? == text(&sum) {
        return Ok(path);
    }
    let save = |e| format!("Can't save the image in {}: {e}", dir.display());
    fs::create_dir_all(dir).map_err(save)?;
    for old in names(dir) {
        // Only what an earlier download left
        if old.starts_with("lodestone-") {
            fs::remove_file(dir.join(old)).map_err(save)?;
        }
    }

    let sums = fetch_text(version, &[&format!("{RELEASES}/v{version}/SHA256SUMS")])?;
    let wanted = sums.lines().find_map(|l| {
        let (hash, file) = l.split_once(char::is_whitespace)?;
        (file.trim_start_matches([' ', '*']) == name).then(|| hash.to_string())
    });
    let wanted = wanted.ok_or_else(|| curl_failed(version, Some(22), b"404"))?;
    let url = format!("{RELEASES}/v{version}/{name}");
    let size = [
        "-I",
        "-o",
        "/dev/null",
        "-w",
        "%header{content-length}",
        &url,
    ];
    let total = fetch_text(version, &size)?.trim().parse().unwrap_or(0);

    let part = dir.join(format!("{name}.part"));
    let mut child = curl(&["--retry", "3", "-o"])
        .arg(&part)
        .arg(&url)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Can't run curl: {e}"))?;
    let status = loop {
        if let Err(stopped) = progress.go_on() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&part);
            return Err(stopped);
        }
        let so_far = fs::metadata(&part).map_or(0, |m| m.len());
        progress.set(Step::Downloading, so_far, total);
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        sleep(Duration::from_millis(200));
    };
    if !status.success() {
        let mut said = Vec::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_end(&mut said);
        }
        let _ = fs::remove_file(&part);
        return Err(curl_failed(version, status.code(), &said));
    }
    progress.set(Step::Preparing, 0, 0);
    if hash_file(&part, progress)? != wanted {
        let _ = fs::remove_file(&part);
        return Err("The download was damaged on the way. Try again.".into());
    }
    fs::write(&sum, wanted).map_err(save)?;
    fs::rename(&part, &path).map_err(save)?;
    Ok(path)
}

/// An `.img`, or an `.img.xz` that's unpacked while it's read.
struct Image {
    from: Box<dyn Read + Send>,
    size: u64,
    xz: Option<Child>,
}

impl Drop for Image {
    fn drop(&mut self) {
        if let Some(xz) = &mut self.xz {
            let _ = xz.kill();
            let _ = xz.wait();
        }
    }
}

impl Image {
    fn open(path: &Path) -> Result<Self> {
        let read = |e| format!("Can't read {}: {e}", path.display());
        let not_one = || format!("{} isn't a Lodestone image.", path.display());
        let mut file = File::open(path).map_err(read)?;
        let mut start = [0; 512];
        let n = fill(&mut file, &mut start).map_err(read)?;
        if start.starts_with(b"\xfd7zXZ\0") {
            let run = |e| format!("Can't run xz, which unpacks the image: {e}");
            let list = Command::new("xz")
                .args(["--robot", "-l", "--"])
                .arg(path)
                .output()
                .map_err(run)?;
            let list = String::from_utf8_lossy(&list.stdout).into_owned();
            let total = list.lines().find(|l| l.starts_with("totals\t"));
            let size = total.and_then(|l| l.split('\t').nth(4)?.parse().ok());
            let mut xz = Command::new("xz")
                .args(["-dcqT0", "--"])
                .arg(path)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(run)?;
            let out = xz.stdout.take().ok_or_else(not_one)?;
            let mut from = BufReader::with_capacity(BLOCK, out);
            let disk = is_disk(from.fill_buf().map_err(read)?);
            let image = Self {
                from: Box::new(from),
                size: size.unwrap_or(0),
                xz: Some(xz),
            };
            return if disk && image.size > 0 {
                Ok(image)
            } else {
                Err(not_one())
            };
        }
        if n < 512 || !is_disk(&start) {
            return Err(not_one());
        }
        file.seek(SeekFrom::Start(0)).map_err(read)?;
        let size = file.metadata().map_err(read)?.len();
        Ok(Self {
            from: Box::new(file),
            size,
            xz: None,
        })
    }
}

/// It starts with a partition table, whose first partition is FAT as a Raspberry Pi needs.
fn is_disk(start: &[u8]) -> bool {
    start.len() >= 512 && start[510..512] == [0x55, 0xaa] && matches!(start[450], 0x0b | 0x0c)
}

// ---- the Luma's storage

/// Starts the Luma's storage with rpiboot, which needs an administrator to talk to it over USB, and
/// waits for it to show up. `folder` has the program and the files it sends.
fn connect(folder: &Path, progress: &Progress) -> Result<Drive> {
    let before = drives();
    if !before.waiting {
        return Err("The Luma isn't connected in flash mode. Unplug its power and Ethernet, then connect its USB-C flash port again.".into());
    }
    progress.set(Step::Connecting, 0, 0);
    let mut child = Command::new("pkexec")
        .arg(folder.join("rpiboot"))
        .arg("-d")
        .arg(folder.join("storage"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Can't ask for an administrator's password (pkexec): {e}"))?;
    let result = new_drive(&before, &mut child, progress);
    let _ = child.kill();
    // It may be waiting for a password still, and isn't ours to stop once it has one
    std::thread::spawn(move || child.wait());
    result
}

fn new_drive(before: &Drives, child: &mut Child, progress: &Progress) -> Result<Drive> {
    let (mut sent, mut seen) = (None, None);
    loop {
        progress.go_on()?;
        let known = |d: &Drive| before.drives.iter().any(|b| b.id == d.id && b.seq == d.seq);
        let mut new = drives().drives;
        new.retain(|d| d.pi && !known(d));
        if !new.is_empty() {
            // A second one, such as an SSD, can be a little later
            if seen.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(4) {
                sleep(Duration::from_millis(200));
                continue;
            }
            return match new.len() {
                1 => Ok(new.remove(0)),
                _ => Err("It has more than one drive. Pick the one to erase.".into()),
            };
        }
        if sent.is_none()
            && let Some(status) = child.try_wait().map_err(|e| e.to_string())?
        {
            match status.code() {
                Some(0) => sent = Some(Instant::now()),
                Some(126 | 127) => {
                    return Err("Starting the Luma's storage needs an administrator's password.".into());
                }
                _ => return Err("rpiboot couldn't start the Luma's storage. Unplug USB-C, connect it again, and try once more.".into()),
            }
        }
        if sent.is_some_and(|t: Instant| t.elapsed() > Duration::from_secs(60)) {
            return Err("The Luma's storage didn't show up. If there's a new drive in the list, pick it. Otherwise connect USB-C again.".into());
        }
        sleep(Duration::from_millis(200));
    }
}

// ---- writing

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// Writes the image, then reads it back from the drive itself.
fn write(image: &mut Image, drive: &mut File, progress: &Progress) -> Result<()> {
    let failed = |e| format!("Writing stopped: {e}. Check the cable, and start again.");
    let room = drive.seek(SeekFrom::End(0)).map_err(failed)?;
    if room < image.size {
        let (room, size) = (gb(room), gb(image.size));
        return Err(format!(
            "The drive is too small: {room}, and the image needs {size}."
        ));
    }
    drive.seek(SeekFrom::Start(0)).map_err(failed)?;
    let total = image.size;
    let mut buffer = vec![0; BLOCK];
    let mut hash = Sha256::new();
    let mut done = 0;
    progress.set(Step::Writing, 0, total);
    loop {
        progress.go_on()?;
        let n =
            fill(&mut image.from, &mut buffer).map_err(|e| format!("Can't read the image: {e}"))?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        drive.write_all(&buffer[..n]).map_err(failed)?;
        done += n as u64;
        if done.is_multiple_of(SYNC_EVERY) {
            drive.sync_data().map_err(failed)?;
            progress.set(Step::Writing, done, total);
        }
    }
    if done != total {
        return Err("The image is damaged: it ended early. Get it again.".into());
    }
    drive.sync_all().map_err(failed)?;

    forget(drive);
    drive.seek(SeekFrom::Start(0)).map_err(failed)?;
    let mut back = Sha256::new();
    let mut left = total;
    while left > 0 {
        progress.go_on()?;
        progress.set(Step::Checking, total - left, total);
        let want = left.min(BLOCK as u64) as usize;
        let n = fill(drive, &mut buffer[..want]);
        let n = n.map_err(|e| format!("Can't read the drive back: {e}. Start again."))?;
        if n == 0 {
            break;
        }
        back.update(&buffer[..n]);
        left -= n as u64;
    }
    if back.finalize() != hash.finalize() {
        return Err("What's on the drive isn't what was written. Start again, with another cable if you have one.".into());
    }
    Ok(())
}

/// Drops the copy of the drive that Linux keeps in memory, or checking would only read that.
fn forget(drive: &File) {
    #[cfg(target_os = "linux")]
    let _ = nix::fcntl::posix_fadvise(
        drive,
        0,
        0,
        nix::fcntl::PosixFadviseAdvice::POSIX_FADV_DONTNEED,
    );
    #[cfg(not(target_os = "linux"))]
    let _ = drive;
}

pub enum Target<'a> {
    Drive(&'a Drive),
    /// A Luma that's waiting for rpiboot, which is in this folder.
    Luma(&'a Path),
}

/// Erases the target and writes the image: `file`, or this version's from GitHub. `open` gets
/// permission to write to the drive.
pub fn flash(
    images: &Path,
    file: Option<&Path>,
    target: &Target,
    progress: &Progress,
    open: impl Fn(&Drive) -> Result<File>,
) -> Result<()> {
    progress.stop.store(false, Ordering::Relaxed);
    progress.set(Step::Preparing, 0, 0);
    let work = || {
        if let Target::Drive(picked) = target {
            still_there(picked)?;
        }
        let path = match file {
            Some(f) => f.to_path_buf(),
            None => download(images, env!("CARGO_PKG_VERSION"), progress)?,
        };
        let mut image = Image::open(&path)?;
        let connected;
        let picked = match target {
            Target::Drive(picked) => picked,
            Target::Luma(rpiboot) => {
                connected = connect(rpiboot, progress)?;
                &connected
            }
        };
        if picked.size < image.size {
            let (room, size) = (gb(picked.size), gb(image.size));
            return Err(format!(
                "{} is too small: {room}, and the image needs {size}.",
                picked.name
            ));
        }
        // A download takes long enough to swap drives
        let mut drive = open(&still_there(picked)?)?;
        still_there(picked)?;
        progress.go_on()?;
        write(&mut image, &mut drive, progress)
    };
    let result = work();
    progress.set(Step::Idle, 0, 0);
    result
}

/// Not built for this system yet, and `Drives::supported` says so.
#[cfg(not(target_os = "linux"))]
pub fn open_with_udisks(_: &Drive) -> Result<File> {
    Err("Lodestar can only write to drives on Linux so far.".into())
}

/// Asks UDisks for the drive, which asks for an administrator's password. Lodestar itself never
/// runs as root.
#[cfg(all(target_os = "linux", feature = "udisks"))]
pub fn open_with_udisks(drive: &Drive) -> Result<File> {
    use gio::glib::{Variant, VariantTy, variant::ToVariant};
    use gio::prelude::*;
    use std::collections::HashMap;

    let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)
        .map_err(|e| format!("Can't reach the system's drive service: {e}"))?;
    let call = |id: &str, interface: &str, method: &str, args: Variant, reply: &str| {
        let result = bus.call_with_unix_fd_list_sync(
            Some("org.freedesktop.UDisks2"),
            &format!("/org/freedesktop/UDisks2/block_devices/{id}"),
            &format!("org.freedesktop.UDisks2.{interface}"),
            method,
            Some(&args),
            VariantTy::new(reply).ok(),
            gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
            i32::MAX,
            gio::UnixFDList::NONE,
            gio::Cancellable::NONE,
        );
        result.map_err(|e| {
            let said = e.message();
            if said.contains("NotAuthorized") {
                "Writing to a drive needs an administrator's password.".to_string()
            } else {
                format!("Can't open {}: {said}", drive.name)
            }
        })
    };
    let none = HashMap::<String, Variant>::new();
    for part in &drive.open {
        call(part, "Filesystem", "Unmount", (&none,).to_variant(), "()")?;
    }
    // Refused if anything else on this computer is using it
    let alone = HashMap::from([("flags".to_string(), nix::libc::O_EXCL.to_variant())]);
    let args = ("rw", alone).to_variant();
    let (_, files) = call(&drive.id, "Block", "OpenDevice", args, "(h)")?;
    let file = files.and_then(|f| f.get(0).ok());
    file.map(File::from)
        .ok_or_else(|| format!("Can't open {}.", drive.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("lodestar-flash-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(target_os = "linux")]
    fn put(root: &Path, files: &[(&str, &str)]) {
        for (path, content) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    fn disk(root: &Path, at: &str, id: &str, number: &str) {
        let d = format!("sys/devices/{at}/{id}");
        put(
            root,
            &[
                (&format!("{d}/size"), "125000000\n"),
                (&format!("{d}/diskseq"), "7\n"),
                (&format!("{d}/dev"), &format!("{number}:0\n")),
                (&format!("{d}/{id}1/partition"), "1\n"),
                (&format!("{d}/{id}1/dev"), &format!("{number}:1\n")),
            ],
        );
        fs::create_dir_all(root.join("sys/block")).unwrap();
        std::os::unix::fs::symlink(root.join(&d), root.join("sys/block").join(id)).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_offers_drives_nothing_needs() {
        let root = folder("drives");
        disk(&root, "pci/ata1", "sda", "1"); // built in
        disk(&root, "pci/usb1/1-1", "sdb", "2"); // the Luma
        disk(&root, "pci/usb1/1-2", "sdc", "3"); // the system is on it
        disk(&root, "pci/usb1/1-3", "sdd", "4"); // opened by the desktop
        disk(&root, "pci/usb1/1-4", "sde", "5"); // encrypted
        disk(&root, "pci/usb1/1-5", "sdf", "6"); // btrfs, with a number of its own
        disk(&root, "pci/usb1/1-6", "sdg", "8"); // swap
        put(
            &root,
            &[
                ("sys/devices/pci/usb1/1-1/sdb/device/vendor", "mmcblk0 \n"),
                (
                    "sys/devices/pci/usb1/1-1/sdb/device/model",
                    "Raspberry Pi mul\n",
                ),
                ("sys/devices/pci/usb1/1-4/sde/sde1/holders/dm-0", ""),
                ("sys/bus/usb/devices/1-9/idVendor", "0a5c\n"),
                ("sys/bus/usb/devices/1-9/idProduct", "2712\n"),
                (
                    "proc/self/mountinfo",
                    "1 0 3:1 / / rw - ext4 /dev/sdc1 rw\n\
                     2 1 4:1 / /run/media/me/STICK rw shared:1 - vfat /dev/sdd1 rw\n\
                     3 1 0:44 /@home /home rw - btrfs /dev/sdf1 rw\n",
                ),
                ("proc/swaps", "Filename Type\n/dev/sdg1 partition 1 0 -2\n"),
            ],
        );
        let found = drives_in(&root);
        assert!(found.waiting);
        let ids: Vec<_> = found.drives.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["sdb", "sdd"]);
        let luma = &found.drives[0];
        assert_eq!((luma.pi, luma.size), (true, 64_000_000_000));
        assert_eq!(luma.name, "mmcblk0 Raspberry Pi mul");
        assert!(luma.open.is_empty() && !found.drives[1].pi);
        assert_eq!(found.drives[1].open, ["sdd1"]);
        fs::remove_dir_all(root).unwrap();
    }

    fn picture(size: usize) -> Vec<u8> {
        let mut image: Vec<u8> = (0..size).map(|i| (i / 7 % 251) as u8).collect();
        image[450] = 0x0c;
        image[510..512].copy_from_slice(&[0x55, 0xaa]);
        image
    }

    fn stand_in(path: &Path, size: usize) -> File {
        fs::write(path, vec![0xee; size]).unwrap();
        File::options().read(true).write(true).open(path).unwrap()
    }

    #[test]
    fn writes_plain_and_packed_images() {
        let dir = folder("write");
        let image = picture(BLOCK * 2 + 1536);
        let plain = dir.join("a.img");
        fs::write(&plain, &image).unwrap();
        let packed = Command::new("xz").arg("-k0").arg(&plain).status().unwrap();
        assert!(packed.success());
        for name in ["a.img", "a.img.xz"] {
            let target = dir.join("drive");
            let mut drive = stand_in(&target, image.len() + 4096);
            let mut from = Image::open(&dir.join(name)).unwrap();
            assert_eq!(from.size, image.len() as u64);
            write(&mut from, &mut drive, &Progress::default()).unwrap();
            let after = fs::read(&target).unwrap();
            assert!(after[..image.len()] == image && after[image.len()..] == [0xee; 4096]);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refuses_what_would_not_work() {
        let dir = folder("refuse");
        let plain = dir.join("a.img");
        fs::write(&plain, picture(8192)).unwrap();
        let target = dir.join("drive");

        let mut small = stand_in(&target, 4096);
        let mut image = Image::open(&plain).unwrap();
        let said = write(&mut image, &mut small, &Progress::default()).unwrap_err();
        assert!(said.contains("too small"), "{said}");
        assert_eq!(fs::read(&target).unwrap(), [0xee; 4096]);

        let mut drive = stand_in(&target, 8192);
        let progress = Progress::default();
        progress.stop();
        let mut image = Image::open(&plain).unwrap();
        assert_eq!(
            write(&mut image, &mut drive, &progress).unwrap_err(),
            STOPPED
        );
        assert_eq!(fs::read(&target).unwrap(), [0xee; 8192]);

        fs::write(dir.join("notes.img"), vec![b'a'; 9000]).unwrap();
        assert!(Image::open(&dir.join("notes.img")).is_err());

        // An .xz that was cut short
        assert!(Command::new("xz").arg(&plain).status().unwrap().success());
        let packed = fs::read(dir.join("a.img.xz")).unwrap();
        fs::write(dir.join("cut.img.xz"), &packed[..packed.len() / 2]).unwrap();
        assert!(Image::open(&dir.join("cut.img.xz")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
