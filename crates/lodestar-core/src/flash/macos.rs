//! Drives on macOS, from its own `diskutil`. `authopen` asks for an administrator's password and
//! opens the drive, so Lodestar itself never runs as root.
use super::{Drive, Drives, quiet};
use crate::Result;
use plist::{Dictionary, Value};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::IoSliceMut;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::process::{Child, Stdio};

/// What one of macOS's own programs answers, as a property list.
fn ask(program: &str, args: &[&str]) -> Option<Value> {
    let out = quiet(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    plist::from_bytes(&out.stdout).ok()
}

fn info(disk: &str) -> Option<Dictionary> {
    ask("/usr/sbin/diskutil", &["info", "-plist", disk])?.into_dictionary()
}

fn word<'a>(d: &'a Dictionary, key: &str) -> &'a str {
    d.get(key)
        .and_then(Value::as_string)
        .unwrap_or_default()
        .trim()
}

/// `disk3` for `disk3s1s1`.
fn whole(part: &str) -> String {
    let number = part.trim_start_matches("disk");
    let digits = number.chars().take_while(char::is_ascii_digit);
    format!("disk{}", digits.collect::<String>())
}

/// The drives macOS itself is on, or nothing if that isn't known.
fn mac_drives() -> Option<Vec<String>> {
    let root = info("/")?;
    let stores = root.get("APFSPhysicalStores").and_then(Value::as_array);
    let stores = stores
        .into_iter()
        .flatten()
        .filter_map(Value::as_dictionary);
    let mut ours: Vec<_> = stores
        .map(|s| whole(word(s, "APFSPhysicalStore")))
        .collect();
    if ours.is_empty() {
        ours.push(whole(word(&root, "DeviceIdentifier")));
    }
    Some(ours)
}

pub fn drives() -> Drives {
    let find = || {
        let ours = mac_drives()?;
        let list = ask("/usr/sbin/diskutil", &["list", "-plist", "physical"])?.into_dictionary()?;
        let all = list.get("WholeDisks")?.as_array()?.iter();
        let all = all.filter_map(Value::as_string);
        let others = all.filter(|d| !ours.iter().any(|o| o == d));
        Some(others.filter_map(|d| drive(d, &info(d)?)).collect())
    };
    Drives {
        supported: true,
        drives: find().unwrap_or_default(),
        waiting: waiting(),
    }
}

fn drive(id: &str, about: &Dictionary) -> Option<Drive> {
    let yes = |key: &str| about.get(key).and_then(Value::as_boolean) == Some(true);
    let bus = word(about, "BusProtocol");
    let size = about.get("Size").or_else(|| about.get("TotalSize"));
    let size = size?.as_unsigned_integer()?;
    if !["USB", "Secure Digital"].contains(&bus) || size == 0 || !yes("WritableMedia") {
        return None;
    }
    let name = word(about, "MediaName");
    let place = word(about, "DeviceTreePath");
    let hash = Sha256::digest(format!("{name}\n{place}\n{size}"));
    Some(Drive {
        id: id.into(),
        // JavaScript only keeps 53 bits
        seq: hash[..6].iter().fold(0, |n, b| n << 8 | u64::from(*b)),
        pi: name.contains("mmcblk") || name.contains("Raspberry Pi"),
        name: if name.is_empty() { id } else { name }.into(),
        size,
        open: Vec::new(),
    })
}

/// A Luma is waiting for rpiboot.
fn waiting() -> bool {
    fn luma(v: &Value) -> bool {
        match v {
            Value::Array(all) => all.iter().any(luma),
            Value::Dictionary(d) => {
                let is = |key, n| d.get(key).and_then(Value::as_unsigned_integer) == Some(n);
                is("idVendor", 0x0a5c) && is("idProduct", 0x2712)
            }
            _ => false,
        }
    }
    let args = ["-a", "-r", "-d", "1", "-c", "IOUSBHostDevice"];
    ask("/usr/sbin/ioreg", &args).is_some_and(|v| luma(&v))
}

pub fn start_rpiboot(folder: &Path) -> Result<Child> {
    quiet(folder.join("rpiboot"))
        .arg("-d")
        .arg(folder.join("storage"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Can't run rpiboot: {e}"))
}

pub fn open(drive: &Drive) -> Result<File> {
    let (id, name) = (&drive.id, &drive.name);
    let closed = quiet("/usr/sbin/diskutil")
        .args(["unmountDisk", id])
        .output();
    if !closed.is_ok_and(|o| o.status.success()) {
        return Err(format!(
            "Something is using {name}. Close its files and windows, and try again."
        ));
    }
    let failed = |e: std::io::Error| format!("Can't open {name}: {e}");
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(failed)?;
    // `rdisk` is the drive without macOS keeping a copy in memory
    let mut child = quiet("/usr/libexec/authopen")
        .args(["-stdoutpipe", "-o", &nix::libc::O_RDWR.to_string()])
        .arg(format!("/dev/r{id}"))
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(theirs))
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    // It ends without an answer if there's no password
    let file = receive(&ours);
    let _ = child.wait();
    file.ok_or_else(|| "Writing to a drive needs an administrator's password.".into())
}

/// The open file that `authopen` sends.
fn receive(from: &impl AsRawFd) -> Option<File> {
    use nix::sys::socket::{ControlMessageOwned, MsgFlags, recvmsg};
    let mut byte = [0; 64];
    let mut data = [IoSliceMut::new(&mut byte)];
    let mut space = nix::cmsg_space!([std::os::fd::RawFd; 1]);
    let got = recvmsg::<()>(
        from.as_raw_fd(),
        &mut data,
        Some(&mut space),
        MsgFlags::empty(),
    );
    let got = got.ok()?;
    let files = got.cmsgs().ok()?.find_map(|m| match m {
        ControlMessageOwned::ScmRights(files) => files.first().copied(),
        _ => None,
    });
    // SAFETY: it was just made for this process, and nothing else knows of it.
    files.map(|f| unsafe { File::from_raw_fd(f) })
}

/// Nothing is kept in memory for a drive that's open as `rdisk`, and those don't all know how to
/// sync, so this can fail without anything being wrong. Reading it back is what counts.
pub fn sync(drive: &File) -> std::io::Result<()> {
    let _ = nix::unistd::fsync(drive);
    Ok(())
}

pub fn forget(_: &File) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_what_macos_is_on() {
        assert_eq!(whole("disk3s1s1"), "disk3");
        assert_eq!(whole("disk12"), "disk12");
        let ours = mac_drives().unwrap();
        assert!(ours.iter().all(|d| d.len() > 4), "{ours:?}");
        let found = drives().drives;
        assert!(found.iter().all(|d| !ours.contains(&d.id)), "{found:?}");
    }

    /// `authopen` can't be tried without someone to type a password.
    #[test]
    fn receives_an_open_file() {
        use nix::sys::socket::{ControlMessage, MsgFlags, sendmsg};
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let file = File::open("/etc/hosts").unwrap();
        let fds = [file.as_raw_fd()];
        let rights = [ControlMessage::ScmRights(&fds)];
        let data = [std::io::IoSlice::new(b"x")];
        sendmsg::<()>(theirs.as_raw_fd(), &data, &rights, MsgFlags::empty(), None).unwrap();
        let size = receive(&ours).unwrap().metadata().unwrap().len();
        assert_eq!(size, file.metadata().unwrap().len());
        drop(theirs);
        assert!(receive(&ours).is_none());
    }
}
