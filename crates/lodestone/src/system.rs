//! Clock, signals and scheduling.
use std::sync::atomic::{AtomicI32, Ordering};
use std::{fs, io, mem};

/// CLOCK_MONOTONIC in seconds: the camera's clock.
pub fn mono() -> f64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `t` is a valid timespec to fill in.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as f64 + t.tv_nsec as f64 * 1e-9
}

/// Precise short wait: sleeping overshoots by 60 to 100 us.
pub fn spin_until(t: f64) {
    while mono() < t {
        std::hint::spin_loop();
    }
}

static STOP: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(signal: libc::c_int) {
    STOP.store(signal, Ordering::Relaxed);
}

/// Make Ctrl-C and SIGTERM only set what [`stop_signal`] returns.
pub fn catch_stop_signals() {
    let handler = on_signal as extern "C" fn(libc::c_int);
    for signal in [libc::SIGINT, libc::SIGTERM] {
        // SAFETY: the handler only stores to an atomic.
        unsafe { libc::signal(signal, handler as libc::sighandler_t) };
    }
}

pub fn stop_signal() -> Option<&'static str> {
    match STOP.load(Ordering::Relaxed) {
        0 => None,
        libc::SIGINT => Some("SIGINT"),
        _ => Some("SIGTERM"),
    }
}

fn affinity(tid: i32) -> io::Result<libc::cpu_set_t> {
    // SAFETY: a zeroed cpu_set_t is an empty set, and the call fills in at most its size.
    unsafe {
        let mut set: libc::cpu_set_t = mem::zeroed();
        match libc::sched_getaffinity(tid, size_of_val(&set), &mut set) {
            0 => Ok(set),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

fn set_affinity(tid: i32, set: &libc::cpu_set_t) -> io::Result<()> {
    // SAFETY: `set` is a valid set of the size given.
    match unsafe { libc::sched_setaffinity(tid, size_of_val(set), set) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Run this thread on one CPU core only.
pub fn pin_to(core: usize) -> io::Result<()> {
    if core >= libc::CPU_SETSIZE as usize {
        return Err(io::Error::other("no such CPU core"));
    }
    // SAFETY: a zeroed set is empty, and `core` is within it.
    let set = unsafe {
        let mut set: libc::cpu_set_t = mem::zeroed();
        libc::CPU_SET(core, &mut set);
        set
    };
    set_affinity(0, &set)
}

/// Keep this thread, and the threads and programs it starts from now on, off a CPU core.
pub fn stay_off(core: usize) {
    let Ok(mut set) = affinity(0) else { return };
    if core >= libc::CPU_SETSIZE as usize {
        return;
    }
    // SAFETY: `core` is within the set.
    let others = unsafe {
        libc::CPU_CLR(core, &mut set);
        libc::CPU_COUNT(&set) > 0
    };
    if others {
        let _ = set_affinity(0, &set); // it only runs less smoothly without
    }
}

/// Keep this program's other threads (the network's) off the pipeline's core.
pub fn move_others_off(core: usize) {
    // SAFETY: no arguments, can't fail.
    let me = unsafe { libc::gettid() };
    let Ok(tasks) = fs::read_dir("/proc/self/task") else {
        return;
    };
    for tid in tasks
        .flatten()
        .filter_map(|t| t.file_name().to_str()?.parse().ok())
    {
        if tid == me {
            continue;
        }
        let Ok(mut set) = affinity(tid) else { continue };
        // SAFETY: `core` was accepted by pin_to, so it is within the set.
        let others = unsafe {
            if !libc::CPU_ISSET(core, &set) {
                continue;
            }
            if libc::CPU_COUNT(&set) == 1 {
                let all = std::thread::available_parallelism().map_or(4, |n| n.get());
                (0..all.max(core + 1)).for_each(|c| libc::CPU_SET(c, &mut set));
            }
            libc::CPU_CLR(core, &mut set);
            libc::CPU_COUNT(&set) > 0
        };
        if others {
            let _ = set_affinity(tid, &set); // the thread may have just ended
        }
    }
}

/// Give this thread real-time priority; threads it starts don't get it. Needs permission
/// (an rtprio limit), which stock systems don't give.
pub fn go_real_time(priority: i32) -> io::Result<()> {
    let param = libc::sched_param {
        sched_priority: priority,
    };
    // SAFETY: a valid sched_param for the calling thread.
    let r = unsafe {
        libc::sched_setscheduler(0, libc::SCHED_FIFO | libc::SCHED_RESET_ON_FORK, &param)
    };
    match r {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Waits until everything written to the disk that `folder` is on is really there. Linux alone
/// would keep it in memory for up to half a minute, and robots are switched off, not shut down.
pub fn to_disk(folder: &std::path::Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let folder = fs::File::open(folder)?;
    // SAFETY: `folder` is open until the end of this function.
    match unsafe { libc::syncfs(folder.as_raw_fd()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Writes a file whole or not at all. It's on the disk when this returns.
pub fn write_whole(path: &std::path::Path, content: &[u8]) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let part = path.with_file_name(format!(".{name}.part"));
    fs::write(&part, content)?;
    fs::File::open(&part)?.sync_all()?;
    fs::rename(&part, path)?;
    path.parent().map_or(Ok(()), to_disk)
}

/// CPU temperature in Celsius, or 0 if unknown.
pub fn cpu_temp() -> f64 {
    let text = fs::read_to_string("/sys/class/thermal/thermal_zone0/temp").unwrap_or_default();
    text.trim().parse::<f64>().unwrap_or(0.0) / 1000.0
}
