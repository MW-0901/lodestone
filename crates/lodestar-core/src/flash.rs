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
const SECTOR: u64 = 512;
pub(crate) const STOPPED: &str = "Stopped.";

#[cfg_attr(target_os = "linux", path = "flash/linux.rs")]
#[cfg_attr(target_os = "macos", path = "flash/macos.rs")]
#[cfg_attr(windows, path = "flash/windows.rs")]
// Windows and macOS have no other way to open a drive
#[cfg_attr(not(target_os = "linux"), allow(unsafe_code))]
mod system;
#[cfg(windows)]
pub use system::help;
#[cfg(any(not(target_os = "linux"), feature = "udisks"))]
pub use system::open;

/// A program that doesn't open a black window on Windows.
pub(crate) fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[cfg_attr(not(windows), expect(unused_mut))]
    let mut c = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c
}

// ---- drives

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Drive {
    /// What the system calls it, such as `sda`, `disk4` or `PhysicalDrive2`.
    pub id: String,
    /// Tells drives apart that get the same `id`, one after the other.
    pub seq: u64,
    pub name: String,
    pub size: u64,
    /// It says it's a Raspberry Pi's own storage, through rpiboot.
    pub pi: bool,
    /// Partitions the Linux desktop has opened, which have to be closed first.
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

/// USB drives and SD cards that nothing on this computer depends on.
pub fn drives() -> Drives {
    system::drives()
}

fn names(dir: impl AsRef<Path>) -> Vec<String> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all: Vec<_> = entries
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    all.sort();
    all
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

pub(crate) fn curl(args: &[&str]) -> Command {
    let mut c = quiet("curl");
    c.args(["-fsSL", "--proto", "=https", "--connect-timeout", "15"]);
    c.args(args).stdin(Stdio::null());
    c
}

fn curl_failed(version: &str, code: Option<i32>, stderr: &[u8]) -> String {
    let said = String::from_utf8_lossy(stderr);
    match code {
        Some(22) if said.contains("404") => {
            format!("Version {version} isn't on GitHub for downloading.")
        }
        _ => format!("Can't download version {version}: {}", said.trim()),
    }
}

fn fetch_text(version: &str, args: &[&str]) -> Result<String> {
    let out = curl(args).output();
    let out = out.map_err(|e| format!("Can't run curl, which downloads it: {e}"))?;
    if !out.status.success() {
        return Err(curl_failed(version, out.status.code(), &out.stderr));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into())
}

/// A file of a release, downloaded into `dir` unless it's already there.
pub(crate) fn download(
    dir: &Path,
    version: &str,
    name: &str,
    progress: &Progress,
) -> Result<PathBuf> {
    let path = dir.join(name);
    let sum = dir.join(format!("{name}.sha256"));
    progress.set(Step::Preparing, 0, 0);
    if path.exists() && hash_file(&path, progress)? == text(&sum) {
        return Ok(path);
    }
    let save = |e| format!("Can't save the download in {}: {e}", dir.display());
    fs::create_dir_all(dir).map_err(save)?;
    for old in names(dir) {
        // Only what an earlier download left
        if old.starts_with("lodestone-") || old.starts_with("lodestar-") {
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
    from: Box<dyn Read>,
    size: u64,
}

/// How big an .xz is once it's unpacked, from the list of blocks at its end.
fn unpacked_size(file: &mut File) -> std::io::Result<Option<u64>> {
    let end = file.seek(SeekFrom::End(0))?;
    let mut footer = [0; 12];
    if end < 32 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(end - 12))?;
    file.read_exact(&mut footer)?;
    let words = u32::from_le_bytes([footer[4], footer[5], footer[6], footer[7]]);
    let length = (u64::from(words) + 1) * 4;
    // Every block takes a few bytes here, so even the biggest image has a short list
    if &footer[10..] != b"YZ" || length + 24 > end || length > 1 << 24 {
        return Ok(None);
    }
    let mut index = vec![0; length as usize];
    file.seek(SeekFrom::Start(end - 12 - length))?;
    file.read_exact(&mut index)?;
    let mut at = index.iter();
    let mut number = || {
        let mut n = 0u64;
        for shift in (0..63).step_by(7) {
            let byte = *at.next()?;
            n |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(n);
            }
        }
        None
    };
    let total = || {
        // It starts with a zero
        let 0 = number()? else { return None };
        let blocks = number()?;
        (0..blocks).try_fold(0u64, |sum, _| {
            number()?;
            sum.checked_add(number()?)
        })
    };
    let mut total = total;
    Ok(total())
}

impl Image {
    fn open(path: &Path) -> Result<Self> {
        let read = |e| format!("Can't read {}: {e}", path.display());
        let not_one = || format!("{} isn't a Lodestone image.", path.display());
        let mut file = File::open(path).map_err(read)?;
        let mut start = [0; 512];
        let n = fill(&mut file, &mut start).map_err(read)?;
        if start.starts_with(b"\xfd7zXZ\0") {
            let size = unpacked_size(&mut file).map_err(read)?;
            file.seek(SeekFrom::Start(0)).map_err(read)?;
            let unpack = lzma_rust2::XzReader::new(BufReader::with_capacity(1 << 20, file), true);
            let mut from = BufReader::with_capacity(BLOCK, unpack);
            let disk = is_disk(from.fill_buf().map_err(read)?);
            return match size {
                Some(size) if disk && size > 0 => Ok(Self {
                    from: Box::new(from),
                    size,
                }),
                _ => Err(not_one()),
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
        })
    }
}

/// It starts with a partition table, whose first partition is FAT as a Raspberry Pi needs.
fn is_disk(start: &[u8]) -> bool {
    start.len() >= 512 && start[510..512] == [0x55, 0xaa] && matches!(start[450], 0x0b | 0x0c)
}

// ---- the Luma's storage

/// Starts the Luma's storage with rpiboot, and waits for it to show up. `folder` has the program and the files it sends.
fn connect(folder: &Path, progress: &Progress) -> Result<Drive> {
    let before = drives();
    if !before.waiting {
        return Err("The camera isn't connected in flash mode. Unplug its power and Ethernet, then connect its USB-C port again. On a Limelight, hold the config button while you do.".into());
    }
    progress.set(Step::Connecting, 0, 0);
    let mut child = system::start_rpiboot(folder)?;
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
                    return Err("Starting the camera's storage needs an administrator's password.".into());
                }
                _ => return Err("rpiboot couldn't start the camera's storage. Unplug USB-C, connect it again, and try once more.".into()),
            }
        }
        if sent.is_some_and(|t: Instant| t.elapsed() > Duration::from_secs(60)) {
            return Err("The camera's storage didn't show up. If there's a new drive in the list, pick it. Otherwise connect USB-C again.".into());
        }
        sleep(Duration::from_millis(200));
    }
}

// ---- writing

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// Writes the image, then reads it back from the drive itself.
///
/// The start goes last, once the rest is checked. It says where the partitions are, so a drive that
/// was only half written doesn't start. And as soon as it's there, Windows opens the partitions and
/// adds files of its own.
fn write(image: &mut Image, drive: &mut File, room: u64, progress: &Progress) -> Result<()> {
    let failed = |e| format!("Writing stopped: {e}. Check the cable, and start again.");
    if room < image.size {
        let (room, size) = (gb(room), gb(image.size));
        return Err(format!(
            "The drive is too small: {room}, and the image needs {size}."
        ));
    }
    let total = image.size;
    if !total.is_multiple_of(SECTOR) {
        return Err("The image is damaged: it isn't whole. Get it again.".into());
    }
    progress.go_on()?;
    drive.seek(SeekFrom::Start(0)).map_err(failed)?;
    let mut buffer = vec![0; BLOCK];
    let mut hash = Sha256::new();
    let mut done = 0;
    let mut start = Vec::new();
    progress.set(Step::Writing, 0, total);
    loop {
        progress.go_on()?;
        let n =
            fill(&mut image.from, &mut buffer).map_err(|e| format!("Can't read the image: {e}"))?;
        if n == 0 {
            break;
        }
        if done + n as u64 > total {
            return Err("The image is damaged: it's too long. Get it again.".into());
        }
        if done == 0 {
            start = buffer[..n].to_vec();
            buffer[..n].fill(0);
        }
        hash.update(&buffer[..n]);
        drive.write_all(&buffer[..n]).map_err(failed)?;
        done += n as u64;
        if done.is_multiple_of(SYNC_EVERY) {
            system::sync(drive).map_err(failed)?;
            progress.set(Step::Writing, done, total);
        }
    }
    if done != total {
        return Err("The image is damaged: it ended early. Get it again.".into());
    }
    system::sync(drive).map_err(failed)?;
    check(drive, total, hash, |left| {
        progress.set(Step::Checking, total - left, total);
        progress.go_on()
    })?;

    drive.seek(SeekFrom::Start(0)).map_err(failed)?;
    drive.write_all(&start).map_err(failed)?;
    system::sync(drive).map_err(failed)?;
    let hash = Sha256::new().chain_update(&start);
    check(drive, start.len() as u64, hash, |_| Ok(()))
}

/// The drive starts with these bytes. Tells `on_the_way` how many are left.
fn check(
    drive: &mut File,
    mut left: u64,
    hash: Sha256,
    on_the_way: impl Fn(u64) -> Result<()>,
) -> Result<()> {
    let failed = |e| format!("Can't read the drive back: {e}. Start again.");
    system::forget(drive);
    drive.seek(SeekFrom::Start(0)).map_err(failed)?;
    let mut buffer = vec![0; BLOCK];
    let mut back = Sha256::new();
    while left > 0 {
        on_the_way(left)?;
        let want = left.min(BLOCK as u64) as usize;
        let n = fill(drive, &mut buffer[..want]).map_err(failed)?;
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
            None => {
                let version = env!("CARGO_PKG_VERSION");
                let name = format!("lodestone-{version}-luma.img.xz");
                let image = download(images, version, &name, progress);
                image.map_err(|e| match e.as_str() {
                    STOPPED => e,
                    _ => format!("{e} You can use an image file instead."),
                })?
            }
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
        write(&mut image, &mut drive, picked.size, progress)
    };
    let result = work();
    progress.set(Step::Idle, 0, 0);
    result
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("lodestar-flash-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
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
            write(
                &mut from,
                &mut drive,
                image.len() as u64 + 4096,
                &Progress::default(),
            )
            .unwrap();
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
        let said = write(&mut image, &mut small, 4096, &Progress::default()).unwrap_err();
        assert!(said.contains("too small"), "{said}");
        assert_eq!(fs::read(&target).unwrap(), [0xee; 4096]);

        let mut drive = stand_in(&target, 8192);
        let progress = Progress::default();
        progress.stop();
        let mut image = Image::open(&plain).unwrap();
        assert_eq!(
            write(&mut image, &mut drive, 8192, &progress).unwrap_err(),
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
