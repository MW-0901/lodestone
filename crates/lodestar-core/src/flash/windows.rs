//! Drives on Windows. Only administrators can write to one, so Lodestar starts itself again as
//! one, just long enough to open the drive and hand it over: see [`help`].
use super::{Drive, Drives, quiet, still_there};
use crate::Result;
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io::{self, Write};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::{Child, Stdio};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::*;
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::*;

/// The Luma, waiting for rpiboot.
const LUMA: &str = r"USB\VID_0A5C&PID_2712";
const PREFIX: &str = "PhysicalDrive";

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Opens a drive or volume, sharing it with the rest of the system.
fn open_device(path: &str, access: u32) -> io::Result<File> {
    let path = wide(path);
    // SAFETY: the path ends in a zero, and a handle that isn't valid is never used.
    unsafe {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        let h = CreateFileW(
            path.as_ptr(),
            access,
            share,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_handle(h))
    }
}

/// Asks a drive something. Gives how many bytes it answered.
fn control(on: &File, code: u32, ask: &[u8], answer: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    // SAFETY: both buffers are as long as it's told, and it only writes to `answer` and `n`.
    let ok = unsafe {
        DeviceIoControl(
            on.as_raw_handle(),
            code,
            ask.as_ptr().cast(),
            ask.len() as u32,
            answer.as_mut_ptr().cast(),
            answer.len() as u32,
            &mut n,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(n as usize)
}

fn number(bytes: &[u8], at: usize) -> usize {
    let four = bytes.get(at..at + 4).and_then(|b| b.try_into().ok());
    four.map_or(0, u32::from_le_bytes) as usize
}

/// Which drives a volume is on, such as `\\.\C:`.
fn drives_of(volume: &str) -> io::Result<Vec<usize>> {
    let mut out = [0; 1024];
    let volume = open_device(volume, 0)?;
    let n = control(&volume, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut out)?;
    // A count, then 24 bytes for each part of a drive, starting with the drive's number
    let all = (0..number(&out, 0)).map(|i| 8 + i * 24);
    Ok(all
        .filter(|at| at + 4 <= n)
        .map(|at| number(&out, at))
        .collect())
}

/// The drives Windows itself is on. Nothing is safe to offer if this isn't known.
fn windows_drives() -> io::Result<Vec<usize>> {
    let mut path = [0u16; 260];
    // SAFETY: it's told how long the buffer is.
    let n = unsafe { GetSystemWindowsDirectoryW(path.as_mut_ptr(), path.len() as u32) };
    let path = String::from_utf16_lossy(&path[..n as usize]);
    drives_of(&format!(r"\\.\{}", path.get(..2).unwrap_or("C:")))
}

pub fn drives() -> Drives {
    let ours = windows_drives();
    let found = |windows: Vec<usize>| {
        let others = (0..32).filter(move |n| !windows.contains(n));
        others.filter_map(drive).collect()
    };
    Drives {
        supported: true,
        drives: ours.map(found).unwrap_or_default(),
        waiting: !luma_ids().is_empty(),
    }
}

fn drive(n: usize) -> Option<Drive> {
    let file = open_device(&format!(r"\\.\{PREFIX}{n}"), 0).ok()?;
    let mut size = [0; 256];
    control(&file, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], &mut size).ok()?;
    let size = u64::from_le_bytes(size[24..32].try_into().ok()?);

    let mut about = [0; 1024];
    // Zeros ask for the standard description
    let ask = [0; size_of::<STORAGE_PROPERTY_QUERY>()];
    let length = control(&file, IOCTL_STORAGE_QUERY_PROPERTY, &ask, &mut about).ok()?;
    let about = &about[..length];
    let bus = number(
        about,
        std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType),
    ) as i32;
    if size == 0 || ![BusTypeUsb, BusTypeSd, BusTypeMmc].contains(&bus) {
        return None;
    }
    let words = |offset: usize| {
        let at = number(about, offset);
        let text = about.get(at..).filter(|_| at > 0).unwrap_or_default();
        let text = text.split(|b| *b == 0).next().unwrap_or_default();
        String::from_utf8_lossy(text).trim().to_string()
    };
    let vendor = words(std::mem::offset_of!(
        STORAGE_DEVICE_DESCRIPTOR,
        VendorIdOffset
    ));
    let product = words(std::mem::offset_of!(
        STORAGE_DEVICE_DESCRIPTOR,
        ProductIdOffset
    ));
    let serial = words(std::mem::offset_of!(
        STORAGE_DEVICE_DESCRIPTOR,
        SerialNumberOffset
    ));
    let hash = Sha256::digest(format!("{vendor}\n{product}\n{serial}\n{size}"));
    let id = format!("{PREFIX}{n}");
    let name = format!("{vendor} {product}");
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(Drive {
        // JavaScript only keeps 53 bits
        seq: hash[..6].iter().fold(0, |n, b| n << 8 | u64::from(*b)),
        pi: vendor.starts_with("mmcblk") || name.contains("Raspberry Pi"),
        name: if name.is_empty() { id.clone() } else { name },
        id,
        size,
        open: Vec::new(),
    })
}

// ---- rpiboot

/// Lumas that are waiting for rpiboot.
fn luma_ids() -> Vec<Vec<u16>> {
    let filter = wide(LUMA);
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut list = vec![0u16; 4096];
    // SAFETY: the filter ends in a zero, and it's told how long the list is.
    let said = unsafe {
        CM_Get_Device_ID_ListW(filter.as_ptr(), list.as_mut_ptr(), list.len() as u32, flags)
    };
    if said != CR_SUCCESS {
        return Vec::new();
    }
    let ids = list.split(|c| *c == 0).take_while(|id| !id.is_empty());
    ids.map(|id| id.iter().copied().chain([0]).collect())
        .collect()
}

/// Windows has a driver for it that rpiboot can use.
fn has_driver(id: &[u16]) -> bool {
    let (mut device, mut kind) = (0, 0);
    let mut name = [0u16; 64];
    let mut bytes = size_of::<[u16; 64]>() as u32;
    // SAFETY: the ID ends in a zero, and it's told how many bytes the buffer has.
    let said = unsafe {
        if CM_Locate_DevNodeW(&mut device, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return false;
        }
        CM_Get_DevNode_Registry_PropertyW(
            device,
            CM_DRP_SERVICE,
            &mut kind,
            name.as_mut_ptr().cast(),
            &mut bytes,
            0,
        )
    };
    let name = String::from_utf16_lossy(&name);
    said == CR_SUCCESS && name.trim_end_matches('\0').eq_ignore_ascii_case("winusb")
}

/// Runs rpiboot, after giving Windows the USB driver it needs if this is the first time.
pub fn start_rpiboot(folder: &Path) -> Result<Child> {
    if !luma_ids().iter().any(|id| has_driver(id)) {
        // What Raspberry Pi's own installer runs
        let driver = std::env::temp_dir().join("lodestar-usb-driver");
        let args = format!(
            "-n \"Raspberry Pi USB boot\" -v 0x0a5c -p 0x2712 -t 0 -d \"{}\"",
            driver.display()
        );
        let said = as_administrator(&folder.join("wdi-simple.exe"), &args)?
            .ok_or("Installing the camera's USB driver needs an administrator.")?;
        let begun = Instant::now();
        while !luma_ids().iter().any(|id| has_driver(id)) {
            if begun.elapsed() > Duration::from_secs(15) {
                return Err(format!(
                    "Windows didn't take the camera's USB driver (code {said}). Connect USB-C again, and try once more."
                ));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
    quiet(folder.join("rpiboot.exe"))
        .arg("-d")
        .arg(folder.join("storage"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Can't run rpiboot: {e}"))
}

// ---- opening a drive

/// Runs a program as an administrator, and gives its exit code, or `None` if the answer was no.
fn as_administrator(program: &Path, args: &str) -> Result<Option<u32>> {
    let (verb, file, args) = (wide("runas"), wide(program), wide(args));
    // SAFETY: a zeroed one is what the documentation starts from. The strings end in zeros and
    // outlive the call, and the process is closed once.
    unsafe {
        let mut run: SHELLEXECUTEINFOW = zeroed();
        run.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        run.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        run.lpVerb = verb.as_ptr();
        run.lpFile = file.as_ptr();
        run.lpParameters = args.as_ptr();
        if ShellExecuteExW(&mut run) == 0 {
            let e = io::Error::last_os_error();
            return match e.raw_os_error() {
                Some(code) if code as u32 == ERROR_CANCELLED => Ok(None),
                _ => Err(format!("Can't run {}: {e}", program.display())),
            };
        }
        let process = OwnedHandle::from_raw_handle(run.hProcess);
        let mut code = 0;
        WaitForSingleObject(process.as_raw_handle(), INFINITE);
        if GetExitCodeProcess(process.as_raw_handle(), &mut code) == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(Some(code))
    }
}

const HELP: &str = "--open-drive";
// Never a handle, which is a multiple of 4
const GONE: u32 = 1;
const IN_USE: u32 = 2;
const FAILED: u32 = 3;

/// Opens the drive with the help of a second Lodestar that's an administrator.
pub fn open(drive: &Drive) -> Result<File> {
    let us = std::env::current_exe().map_err(|e| e.to_string())?;
    let (id, seq, size) = (&drive.id, drive.seq, drive.size);
    let args = format!("{HELP} {} {id} {seq} {size}", std::process::id());
    let name = &drive.name;
    match as_administrator(&us, &args)? {
        None => Err("Writing to a drive needs an administrator.".into()),
        Some(GONE) => Err(format!("{name} was unplugged. Pick the drive again.")),
        Some(IN_USE) => Err(format!(
            "Something is using {name}. Close its files and windows, and try again."
        )),
        // SAFETY: the helper made this handle for this process, and nothing else knows of it.
        Some(h) if h % 4 == 0 && (4..1 << 28).contains(&h) => {
            Ok(unsafe { File::from_raw_handle(h as usize as *mut c_void) })
        }
        Some(code) => Err(format!(
            "Windows didn't let Lodestar open {name} (code {code:#x})."
        )),
    }
}

/// If this is the second Lodestar, does its work and quits. Call this before anything else.
pub fn help() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == HELP) {
        std::process::exit(hand_over(&args[1..]).unwrap_or_else(|code| code) as i32);
    }
}

fn hand_over(args: &[String]) -> std::result::Result<u32, u32> {
    let [parent, id, seq, size] = args else {
        return Err(FAILED);
    };
    let parent: u32 = parent.parse().map_err(|_| FAILED)?;
    let picked = Drive {
        id: id.clone(),
        seq: seq.parse().map_err(|_| FAILED)?,
        name: String::new(),
        size: size.parse().map_err(|_| FAILED)?,
        pi: false,
        open: Vec::new(),
    };
    // Only ever a USB drive or SD card that Windows isn't on
    still_there(&picked).map_err(|_| GONE)?;
    let n: usize = id[PREFIX.len()..].parse().map_err(|_| FAILED)?;

    let locked = lock_volumes(n)?;
    let access = GENERIC_READ | GENERIC_WRITE;
    let mut drive = open_device(&format!(r"\\.\{id}"), access).map_err(|_| FAILED)?;
    // Without partitions there's nothing left for Windows to open again
    let _ = control(&drive, IOCTL_DISK_DELETE_DRIVE_LAYOUT, &[], &mut []);
    drive.write_all(&vec![0; 1 << 20]).map_err(|_| FAILED)?;
    let _ = control(&drive, IOCTL_DISK_UPDATE_PROPERTIES, &[], &mut []);
    drop(locked);

    allow_any_process();
    let mut theirs = null_mut();
    // SAFETY: both processes and the drive are open, and `theirs` is only read if it worked.
    unsafe {
        let parent = OpenProcess(PROCESS_DUP_HANDLE, 0, parent);
        if parent.is_null() {
            return Err(FAILED);
        }
        let parent = OwnedHandle::from_raw_handle(parent);
        let ok = DuplicateHandle(
            GetCurrentProcess(),
            drive.as_raw_handle(),
            parent.as_raw_handle(),
            &mut theirs,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        );
        if ok == 0 {
            return Err(FAILED);
        }
    }
    Ok(theirs as usize as u32)
}

/// Closes the drive's volumes for everyone else, for as long as the answer is kept.
fn lock_volumes(n: usize) -> std::result::Result<Vec<File>, u32> {
    let mut locked = Vec::new();
    for volume in volumes() {
        // Not on a drive, such as an empty card reader
        if !drives_of(&volume).is_ok_and(|d| d.contains(&n)) {
            continue;
        }
        let v = open_device(&volume, GENERIC_READ | GENERIC_WRITE).map_err(|_| IN_USE)?;
        let mut tries = 0;
        // Windows itself looks into new drives now and then
        while control(&v, FSCTL_LOCK_VOLUME, &[], &mut []).is_err() {
            tries += 1;
            if tries == 20 {
                return Err(IN_USE);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        control(&v, FSCTL_DISMOUNT_VOLUME, &[], &mut []).map_err(|_| IN_USE)?;
        locked.push(v);
    }
    Ok(locked)
}

/// Every volume, such as `\\?\Volume{…}`, whether or not it has a letter.
fn volumes() -> Vec<String> {
    let mut all = Vec::new();
    let mut name = [0u16; 260];
    // SAFETY: it's told how long the buffer is, and the search is closed once.
    unsafe {
        let search = FindFirstVolumeW(name.as_mut_ptr(), name.len() as u32);
        if search == INVALID_HANDLE_VALUE {
            return all;
        }
        loop {
            let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            let one = String::from_utf16_lossy(&name[..end]);
            // With the backslash, it would be the folder in the volume
            all.push(one.trim_end_matches('\\').to_string());
            if FindNextVolumeW(search, name.as_mut_ptr(), name.len() as u32) == 0 {
                break;
            }
        }
        FindVolumeClose(search);
    }
    all
}

/// The administrator can be someone else, if whoever is using Lodestar isn't one. Then Windows
/// only lets this reach Lodestar with this privilege.
fn allow_any_process() {
    // SAFETY: the token is closed once, and the privilege is a plain value.
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token) == 0 {
            return;
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut wanted: TOKEN_PRIVILEGES = zeroed();
        wanted.PrivilegeCount = 1;
        wanted.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let name = wide("SeDebugPrivilege");
        if LookupPrivilegeValueW(null(), name.as_ptr(), &mut wanted.Privileges[0].Luid) != 0 {
            let token = token.as_raw_handle();
            AdjustTokenPrivileges(token, 0, &wanted, 0, null_mut(), null_mut());
        }
    }
}

pub fn sync(drive: &File) -> io::Result<()> {
    drive.sync_all()
}

/// Windows doesn't keep a copy of what's read from a whole drive.
pub fn forget(_: &File) {}
