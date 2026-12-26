//! The NetworkTables side of Lodestone (docs/protocol.md v1), on WPILib's own ntcore.
//!
//! Clocks: frame timestamps are CLOCK_MONOTONIC seconds. ntcore's local clock is mapped from it
//! by a measured offset, and NT server time is local time plus ntcore's server time offset.
//!
//! Each measurement also goes out as one UDP datagram to the robot. NT4 sends on a ~5 ms tick
//! whatever `flush` and `periodic` say, which adds 0 to 5 ms; the robot uses whichever copy
//! arrives first.
//!
//! Threads: [`Link::new`] makes ntcore start its own threads, which inherit the calling thread's
//! CPU affinity and scheduling policy. Call it before pinning the calling thread or making it
//! real-time, or move ntcore's threads afterward.

mod clock;
mod ffi;
pub mod stand_in;
mod wire;

#[cfg(test)]
mod tests;

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};

use clock::Clock;
use ffi::PubSubOptions;
pub use ffi::mono;

/// DSCP EF (expedited forwarding), in the upper six bits of the TOS byte.
const TOS_EF: u8 = 0xB8;

const POSE_PUB: PubSubOptions = PubSubOptions {
    send_all: 1,
    keep_duplicates: 1,
    periodic: 0.001,
    ..PubSubOptions::DEFAULT
};

/// Without duplicates, a steady camera would look like one that stopped.
const STATUS_PUB: PubSubOptions = PubSubOptions {
    keep_duplicates: 1,
    ..PubSubOptions::DEFAULT
};
const ROBOT_POSE_SUB: PubSubOptions = PubSubOptions {
    send_all: 1,
    keep_duplicates: 1,
    poll_storage: 64,
    ..PubSubOptions::DEFAULT
};

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Host name, IP address or team number, or "" to stay offline. A host may have a port
    /// ("localhost:5811"); the default is 5810.
    pub server: String,
    /// Camera name, ASCII: topics are under `/lodestone/<name>/`. Over 32 bytes it doesn't fit
    /// the UDP packet, so there is no UDP copy.
    pub name: String,
    /// Where the robot listens for the UDP copy of each measurement. 0 turns it off.
    pub udp_port: u16,
}

/// One robot pose in WPILib 2027's field coordinates, meters and radians.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    pub x: f64,
    pub y: f64,
    pub theta: f64,
    /// Of x, y and theta.
    pub std_devs: [f64; 3],
    pub tag_count: u32,
    /// Frames averaged into this pose.
    pub frames: u32,
}

#[derive(Debug)]
pub enum Error {
    /// The camera name is empty or not ASCII.
    Name(String),
    /// The server is all digits but too large for a team number.
    Team(String),
    /// The UDP socket could not be set up.
    Udp(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Name(n) => write!(f, "camera name {n:?} must be ASCII and not empty"),
            Self::Team(t) => write!(f, "{t} is not a team number"),
            Self::Udp(e) => write!(f, "can't set up the UDP socket: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Udp(e) => Some(e),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RobotMode {
    #[default]
    Disabled,
    Auto,
    Teleop,
    Test,
    Estop,
}

impl RobotMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Auto => "auto",
            Self::Teleop => "teleop",
            Self::Test => "test",
            Self::Estop => "estop",
        }
    }
}

/// Match info and robot mode, as published by the driver station.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fms {
    pub mode: RobotMode,
    /// Match type and number, like "Q12" or "E3r2" for a replay. Empty outside matches.
    pub match_label: String,
    pub event: String,
    /// On the red alliance.
    pub red: bool,
    pub station: i64,
    /// Field management system attached.
    pub fms: bool,
    /// Driver station attached.
    pub ds: bool,
}

/// roboRIO robots publish under `/FMSInfo`. SystemCore ones (WPILib 2027) publish the same names
/// under `/DriverStation`, but with a packed `ControlWord` in place of `FMSControlData`.
struct FmsEntries {
    control: ffi::Handle,
    old: MatchEntries,
    control_word: ffi::Handle,
    new: MatchEntries,
}

struct MatchEntries {
    match_type: ffi::Handle,
    match_number: ffi::Handle,
    replay: ffi::Handle,
    event: ffi::Handle,
    red: ffi::Handle,
    station: ffi::Handle,
}

impl MatchEntries {
    fn new(inst: &ffi::Instance, table: &str) -> Self {
        let entry = |key: &str| inst.entry(&format!("/{table}/{key}"));
        Self {
            match_type: entry("MatchType"),
            match_number: entry("MatchNumber"),
            replay: entry("ReplayNumber"),
            event: entry("EventName"),
            red: entry("IsRedAlliance"),
            station: entry("StationNumber"),
        }
    }

    fn read(&self, mode: RobotMode, fms: bool, ds: bool) -> Fms {
        let int = |entry| ffi::get_number(entry) as i64;
        Fms {
            mode,
            match_label: match_label(
                int(self.match_type),
                int(self.match_number),
                int(self.replay),
            ),
            event: ffi::get_string(self.event),
            red: ffi::get_bool(self.red),
            station: int(self.station),
            fms,
            ds,
        }
    }
}

impl FmsEntries {
    fn new(inst: &ffi::Instance) -> Self {
        let word = ("/DriverStation/ControlWord", "struct:ControlWord");
        Self {
            control: inst.entry("/FMSInfo/FMSControlData"),
            old: MatchEntries::new(inst, "FMSInfo"),
            control_word: inst.subscribe_raw(word.0, word.1, &ffi::PubSubOptions::DEFAULT),
            new: MatchEntries::new(inst, "DriverStation"),
        }
    }

    fn read(&self) -> Fms {
        let control = ffi::get_number(self.control) as i64;
        let old = self
            .old
            .read(robot_mode(control), control & 16 != 0, control & 32 != 0);
        let Some(word) = ffi::get_raw(self.control_word).map(u64::from_le_bytes) else {
            self.new.read(old.mode, false, false); // ntcore subscribes on the first read
            return old;
        };
        let bit = |n: u32| word >> n & 1 != 0;
        self.new.read(control_word_mode(word), bit(60), bit(61))
    }
}

/// From WPILib's packed ControlWord: bits 56-57 the mode, 58 enabled, 59 e-stop.
fn control_word_mode(word: u64) -> RobotMode {
    if word >> 59 & 1 != 0 {
        RobotMode::Estop
    } else if word >> 58 & 1 == 0 {
        RobotMode::Disabled
    } else {
        match word >> 56 & 3 {
            1 => RobotMode::Auto,
            3 => RobotMode::Test,
            _ => RobotMode::Teleop,
        }
    }
}

/// From WPILib's FMSControlData bits: 1 enabled, 2 auto, 4 test, 8 e-stop.
fn robot_mode(ctl: i64) -> RobotMode {
    if ctl & 8 != 0 {
        RobotMode::Estop
    } else if ctl & 1 == 0 {
        RobotMode::Disabled
    } else if ctl & 4 != 0 {
        RobotMode::Test
    } else if ctl & 2 != 0 {
        RobotMode::Auto
    } else {
        RobotMode::Teleop
    }
}

fn match_label(match_type: i64, number: i64, replay: i64) -> String {
    let kind = match match_type {
        1 => 'P',
        2 => 'Q',
        3 => 'E',
        _ => return String::new(),
    };
    if number <= 0 {
        String::new()
    } else if replay > 1 {
        format!("{kind}{number}r{replay}")
    } else {
        format!("{kind}{number}")
    }
}

/// The publishers whose last value must not outlive a connection.
struct Publishers {
    measurement: ffi::Handle,
    pose: ffi::Handle,
    status: ffi::Handle,
}

impl Publishers {
    fn open(inst: &ffi::Instance, base: &str) -> Self {
        Self {
            measurement: inst.publish_double_array(&format!("{base}measurement"), &POSE_PUB),
            pose: inst.publish_raw(&format!("{base}pose"), "struct:Pose2d", &POSE_PUB),
            status: inst.publish_double_array(&format!("{base}status"), &STATUS_PUB),
        }
    }

    fn close(&self) {
        for p in [self.measurement, self.pose, self.status] {
            ffi::unpublish(p);
        }
    }
}

/// The UDP copy of each measurement.
struct Udp {
    socket: UdpSocket,
    packet: wire::Packet,
    port: u16,
    /// The NT server, which is the robot.
    addr: Option<IpAddr>,
    next_lookup: f64,
    sent: u64,
    errors: u64,
}

impl Udp {
    fn new(name: &str, port: u16) -> io::Result<Option<Self>> {
        let Some(packet) = wire::Packet::new(name).filter(|_| port != 0) else {
            return Ok(None);
        };
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        socket.set_nonblocking(true)?;
        ffi::set_tos(&socket, TOS_EF)?;
        Ok(Some(Self {
            socket,
            packet,
            port,
            addr: None,
            next_lookup: 0.0,
            sent: 0,
            errors: 0,
        }))
    }

    fn send(&mut self, inst: &ffi::Instance, values: &[f64; 11]) {
        // Once a second: asking ntcore allocates.
        let now = ffi::mono();
        if now >= self.next_lookup {
            self.next_lookup = now + 1.0;
            self.addr = inst.remote_ip();
        }
        let Some(addr) = self.addr else { return };
        // On a full buffer or no route, NT still carries the measurement.
        match self
            .socket
            .send_to(self.packet.fill(values), (addr, self.port))
        {
            Ok(_) => self.sent += 1,
            Err(_) => self.errors += 1,
        }
    }
}

/// The connection to the robot. It connects and reconnects in the background, so everything
/// here works, and does nothing, while there is no robot.
///
/// The publish calls never wait for the network and don't allocate in this crate, except when a
/// connection is lost; ntcore itself allocates and takes short locks. Call one of them at least
/// every few hundred ms, connected or not, since that is how a lost connection is noticed.
pub struct Link {
    inst: ffi::Instance,
    base: String,
    pubs: Publishers,
    pose_sub: ffi::Handle,
    fms: FmsEntries,
    clock: Clock,
    udp: Option<Udp>,
    was_up: bool,
    seq: u64,
}

impl Link {
    /// Starts connecting in the background. See the crate docs about ntcore's threads.
    pub fn new(options: &Options) -> Result<Self, Error> {
        let Options {
            server,
            name,
            udp_port,
        } = options;
        if name.is_empty() || !name.is_ascii() {
            return Err(Error::Name(name.clone()));
        }
        let server = Server::parse(server)?;
        let udp = Udp::new(name, *udp_port).map_err(Error::Udp)?;

        let inst = ffi::Instance::new();
        let base = format!("/lodestone/{name}/");
        for (schema, text) in wire::POSE2D_SCHEMAS {
            inst.add_schema(schema, "structschema", text);
        }
        let pubs = Publishers::open(&inst, &base);
        let pose_sub = inst.subscribe_double_array(&format!("{base}robotPose"), &ROBOT_POSE_SUB);
        let fms = FmsEntries::new(&inst);
        // ntcore subscribes on the first read; without this the first fms() would be empty.
        fms.read();
        inst.start_client(&format!("lodestone-{name}"));
        match server {
            Server::Offline => {}
            Server::Team(team) => inst.set_server_team(team),
            Server::Host(host, port) => inst.set_server(host, port),
        }
        Ok(Self {
            inst,
            base,
            pubs,
            pose_sub,
            fms,
            clock: Clock::new(),
            udp,
            was_up: false,
            seq: 0,
        })
    }

    /// Connected, with the server's clock known.
    pub fn connected(&self) -> bool {
        self.up().is_some()
    }

    /// The server time offset, if connected.
    fn up(&self) -> Option<i64> {
        self.inst
            .connected()
            .then(|| self.inst.server_time_offset())?
    }

    /// Server time minus ntcore's local time, once known.
    pub fn server_offset_us(&self) -> Option<i64> {
        self.inst.server_time_offset()
    }

    /// CLOCK_MONOTONIC seconds to server time (us). Until the server's clock is known, to
    /// ntcore's local time.
    pub fn mono_to_server_us(&mut self, t_mono: f64) -> f64 {
        self.clock.refresh();
        self.clock.local_us(t_mono) + self.server_offset_us().unwrap_or(0) as f64
    }

    /// Like `up`, and clears the publishers when the connection is lost. NT resends a
    /// publisher's last value when it reconnects; after a robot reboot that would be an old pose
    /// stamped in the old clock. A new publisher has no last value.
    fn check(&mut self) -> Option<i64> {
        let up = self.up();
        if self.was_up && up.is_none() {
            self.pubs.close();
            self.pubs = Publishers::open(&self.inst, &self.base);
            if let Some(udp) = &mut self.udp {
                udp.next_lookup = 0.0;
            }
        }
        self.was_up = up.is_some();
        up
    }

    /// Publishes a pose captured at `capture_mono` (CLOCK_MONOTONIC seconds). Returns whether it
    /// was sent: nothing is until [`connected`](Self::connected), because the capture time can't
    /// be expressed in server time before that, and NT would deliver the old pose on connecting.
    pub fn publish_measurement(&mut self, capture_mono: f64, m: &Measurement) -> bool {
        let Some(offset) = self.check() else {
            return false;
        };
        self.clock.refresh();
        let local_us = self.clock.local_us(capture_mono);
        let values = wire::measurement(self.seq, local_us + offset as f64, m);
        self.seq += 1;
        if let Some(udp) = &mut self.udp {
            udp.send(&self.inst, &values); // first: it's the fast path
        }
        let sent = ffi::set_double_array(self.pubs.measurement, 0, &values);
        // The capture time is this topic's NT timestamp; ntcore converts it to server time.
        // 0 would mean now.
        let stamp = (local_us as i64).max(1);
        ffi::set_raw(self.pubs.pose, stamp, &wire::pose2d(m));
        self.inst.flush();
        sent
    }

    /// Publishes the camera's status, if connected. About 10 Hz is expected.
    pub fn publish_status(&mut self, state: i32, fps: f64, strip_y: i32, temp_c: f64) {
        if self.check().is_none() {
            return;
        }
        let values = [
            wire::VERSION,
            f64::from(state),
            fps,
            f64::from(strip_y),
            temp_c,
        ];
        ffi::set_double_array(self.pubs.status, 0, &values);
        self.inst.flush();
    }

    /// Replaces `out` with the robot poses received since the last call, oldest first, as
    /// (server time in s, x, y, theta).
    pub fn robot_poses(&self, out: &mut Vec<(f64, f64, f64, f64)>) {
        out.clear();
        ffi::read_double_arrays(self.pose_sub, |v| {
            if let &[wire::VERSION, time_us, x, y, theta] = v {
                out.push((time_us * 1e-6, x, y, theta));
            }
        });
    }

    /// Match info and robot mode. Allocates; once a second is plenty.
    pub fn fms(&self) -> Fms {
        self.fms.read()
    }

    /// UDP datagrams sent, send errors, and the robot's address.
    pub fn udp_stats(&self) -> (u64, u64, Option<IpAddr>) {
        self.udp
            .as_ref()
            .map_or((0, 0, None), |u| (u.sent, u.errors, u.addr))
    }
}

#[derive(Debug, PartialEq)]
enum Server<'a> {
    Offline,
    Team(u32),
    /// Port 0 is the default.
    Host(&'a str, u16),
}

impl<'a> Server<'a> {
    fn parse(s: &'a str) -> Result<Self, Error> {
        if s.is_empty() {
            return Ok(Self::Offline);
        }
        if s.bytes().all(|b| b.is_ascii_digit()) {
            return s
                .parse()
                .map(Self::Team)
                .map_err(|_| Error::Team(s.to_string()));
        }
        // More than one colon is an IPv6 address.
        if let Some((host, port)) = s.split_once(':')
            && let Ok(port) = port.parse()
        {
            return Ok(Self::Host(host, port));
        }
        Ok(Self::Host(s, 0))
    }
}
