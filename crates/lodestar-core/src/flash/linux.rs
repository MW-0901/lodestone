//! Drives on Linux, from what the kernel says in `/sys`.
use super::{Drive, Drives, names, text};
use crate::Result;
use std::fs;
#[cfg(feature = "udisks")]
use std::fs::File;
use std::path::Path;
use std::process::{Child, Command, Stdio};

pub fn drives() -> Drives {
    drives_in(Path::new("/"))
}

fn drives_in(root: &Path) -> Drives {
    let usb = root.join("sys/bus/usb/devices");
    let is = |d: &String, file, value| text(usb.join(d).join(file)) == value;
    let waiting = |d: &String| is(d, "idVendor", "0a5c") && is(d, "idProduct", "2712");
    let blocks = names(root.join("sys/block"));
    Drives {
        supported: true,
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

/// Runs rpiboot. It needs an administrator to talk to the Luma over USB.
pub fn start_rpiboot(folder: &Path) -> Result<Child> {
    Command::new("pkexec")
        .arg(folder.join("rpiboot"))
        .arg("-d")
        .arg(folder.join("storage"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Can't ask for an administrator's password (pkexec): {e}"))
}

pub fn sync(drive: &std::fs::File) -> std::io::Result<()> {
    drive.sync_all()
}

/// Drops the copy of the drive that Linux keeps in memory, or checking would only read that.
pub fn forget(drive: &std::fs::File) {
    use nix::fcntl::{PosixFadviseAdvice, posix_fadvise};
    let _ = posix_fadvise(drive, 0, 0, PosixFadviseAdvice::POSIX_FADV_DONTNEED);
}

/// Asks UDisks for the drive, which asks for an administrator's password. Lodestar itself never
/// runs as root.
#[cfg(feature = "udisks")]
pub fn open(drive: &Drive) -> Result<File> {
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

    fn put(root: &Path, files: &[(&str, &str)]) {
        for (path, content) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
    }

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

    #[test]
    fn only_offers_drives_nothing_needs() {
        let root = crate::flash::tests::folder("drives");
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
}
