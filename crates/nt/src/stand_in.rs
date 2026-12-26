//! A stand-in for the robot: a NetworkTables server that checks what a camera sends it.
use crate::ffi::{self, PubSubOptions};
use crate::wire;
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const EVERY: PubSubOptions = PubSubOptions {
    send_all: 1,
    keep_duplicates: 1,
    poll_storage: 4096,
    periodic: 0.005,
    ..PubSubOptions::DEFAULT
};
/// The port robots use.
const PORT: u16 = 5810;
/// The two pose topics can arrive in either order, this far apart.
const PAIR_WAIT: Duration = Duration::from_millis(500);

/// What has arrived so far.
#[derive(Clone, Debug, Default)]
pub struct Received {
    /// Status messages, about 10 a second.
    pub statuses: u32,
    /// The camera speaks another version of the protocol, so none of its poses count.
    pub other_version: bool,
    pub poses: u32,
    /// Gaps in the poses' numbering.
    pub lost: u32,
    /// Poses captured in the future, or over half a second ago.
    pub bad_times: u32,
    /// `Pose2d` values that match no pose, or its time.
    pub mismatched: u32,
    /// From the middle of the exposure to arriving here, for each pose, in ms.
    pub delays_ms: Vec<f64>,
    /// The same for each UDP copy, of the poses from the first to the last that came over
    /// NetworkTables. UDP is quicker, so it can carry a few more as the camera stops.
    pub udp_delays_ms: Vec<f64>,
}

struct Pose2d {
    arrived: Instant,
    stamp_us: i64,
    values: [f64; 3],
}

pub struct Robot {
    // Fields drop in order: the server stops before its file is deleted.
    _server: ffi::Instance,
    _file: PersistFile,
    measurement: ffi::Handle,
    pose: ffi::Handle,
    status: ffi::Handle,
    udp: UdpSocket,
    pub port: u16,
    pub udp_port: u16,
    first_seq: Option<f64>,
    last_seq: Option<f64>,
    /// The number and delay of every UDP copy.
    udp_copies: Vec<(f64, f64)>,
    recent: VecDeque<(f64, [f64; 3])>,
    unmatched: Vec<Pose2d>,
    received: Received,
}

/// ntcore's file for persistent values.
struct PersistFile(PathBuf);

impl Drop for PersistFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl Robot {
    /// Starts a server for the camera called `name`, on the port robots use if it's free.
    pub fn start(name: &str) -> io::Result<Self> {
        static N: AtomicU32 = AtomicU32::new(0);
        let any = Ipv4Addr::UNSPECIFIED;
        let free = |port| TcpListener::bind((any, port))?.local_addr();
        let port = free(PORT).or_else(|_| free(0))?.port();
        let udp = UdpSocket::bind((any, 0))?;
        udp.set_nonblocking(true)?;
        let udp_port = udp.local_addr()?.port();
        let n = N.fetch_add(1, Ordering::Relaxed);
        let file = format!("lodestone-stand-in-{}-{n}", std::process::id());
        let file = PersistFile(std::env::temp_dir().join(file));
        let server = ffi::Instance::new();
        server.log_errors_only();
        server.start_server(&file.0.to_string_lossy(), "", port);
        let topic = |t: &str| format!("/lodestone/{name}/{t}");
        Ok(Self {
            measurement: server.subscribe_double_array(&topic("measurement"), &EVERY),
            pose: server.subscribe_raw(&topic("pose"), "struct:Pose2d", &EVERY),
            status: server.subscribe_double_array(&topic("status"), &EVERY),
            _server: server,
            _file: file,
            udp,
            port,
            udp_port,
            first_seq: None,
            last_seq: None,
            udp_copies: Vec::new(),
            recent: VecDeque::with_capacity(512),
            unmatched: Vec::new(),
            received: Received::default(),
        })
    }

    /// Takes in what has arrived. Call it every ms or so: the delays are measured here.
    pub fn poll(&mut self) {
        let now_us = ffi::now() as f64;
        let r = &mut self.received;
        ffi::read_double_arrays(self.status, |v| {
            r.statuses += 1;
            r.other_version |= v.first() != Some(&wire::VERSION);
        });
        ffi::read_double_arrays(self.measurement, |v| {
            let &[wire::VERSION, seq, capture_us, x, y, theta, ..] = v else {
                return;
            };
            r.poses += 1;
            let delay = (now_us - capture_us) / 1e3;
            if (-5.0..500.0).contains(&delay) {
                r.delays_ms.push(delay);
            } else {
                r.bad_times += 1;
            }
            if let Some(last) = self.last_seq {
                r.lost += (seq - last - 1.0).max(0.0) as u32;
            }
            self.first_seq.get_or_insert(seq);
            self.last_seq = Some(seq);
            if self.recent.len() == 512 {
                self.recent.pop_front();
            }
            self.recent.push_back((capture_us, [x, y, theta]));
        });
        for (stamp_us, bytes) in ffi::read_raw(self.pose) {
            let (doubles, rest) = bytes.as_chunks::<8>();
            match doubles {
                [x, y, t] if rest.is_empty() => self.unmatched.push(Pose2d {
                    arrived: Instant::now(),
                    stamp_us,
                    values: [x, y, t].map(|b| f64::from_le_bytes(*b)),
                }),
                _ => r.mismatched += 1,
            }
        }
        self.unmatched.retain(|p| {
            let same =
                |&(t, v): &(f64, [f64; 3])| v == p.values && (t - p.stamp_us as f64).abs() < 2000.0;
            if self.recent.iter().rev().any(same) {
                return false;
            }
            let wait = p.arrived.elapsed() < PAIR_WAIT;
            r.mismatched += u32::from(!wait);
            wait
        });
        let mut buf = [0; 256];
        while let Ok(n) = self.udp.recv(&mut buf) {
            if let Some(&[wire::VERSION, seq, capture_us, ..]) =
                wire::read_packet(&buf[..n]).as_ref()
            {
                self.udp_copies.push((seq, (now_us - capture_us) / 1e3));
            }
        }
    }

    pub fn received(&self) -> Received {
        let mut r = self.received.clone();
        if let (Some(first), Some(last)) = (self.first_seq, self.last_seq) {
            let both = self
                .udp_copies
                .iter()
                .filter(|c| (first..=last).contains(&c.0));
            r.udp_delays_ms = both.map(|c| c.1).collect();
        }
        r
    }

    /// UDP copies of poses from before the first and after the last over NetworkTables.
    pub fn udp_extra(&self) -> (usize, usize) {
        let count = |f: &dyn Fn(f64) -> bool| self.udp_copies.iter().filter(|c| f(c.0)).count();
        (
            count(&|s| self.first_seq.is_some_and(|f| s < f)),
            count(&|s| self.last_seq.is_some_and(|l| s > l)),
        )
    }
}
