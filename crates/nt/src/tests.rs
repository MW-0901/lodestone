//! The link against a real ntcore server in this process, on a spare localhost port.

use std::fs;
use std::net::{TcpListener, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::*;
use ffi::{read_raw, testing::get_tos};

const M: Measurement = Measurement {
    x: 1.5,
    y: 2.5,
    theta: 0.75,
    std_devs: [0.01, 0.02, 0.03],
    tag_count: 2,
    frames: 1,
};

const EVERY: PubSubOptions = PubSubOptions {
    send_all: 1,
    keep_duplicates: 1,
    poll_storage: 4096,
    periodic: 0.005,
    ..PubSubOptions::DEFAULT
};

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// ntcore's file for persistent values, deleted after the server that writes it stops.
struct PersistFile(PathBuf);

impl Drop for PersistFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct Robot {
    // fields drop in order: the server first, then its file
    inst: ffi::Instance,
    _file: PersistFile,
    measurement: ffi::Handle,
    pose: ffi::Handle,
    status: ffi::Handle,
    control: ffi::Handle,
}

impl Robot {
    fn start(port: u16) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let file = std::env::temp_dir().join(format!("lodestone-nt-{}-{n}", std::process::id()));
        let inst = ffi::Instance::new();
        inst.start_server(file.to_str().unwrap(), "127.0.0.1", port);
        Self {
            measurement: inst.subscribe_double_array("/lodestone/cam/measurement", &EVERY),
            pose: inst.subscribe_raw("/lodestone/cam/pose", "struct:Pose2d", &EVERY),
            status: inst.subscribe_double_array("/lodestone/cam/status", &EVERY),
            control: inst.subscribe_double_array("/control", &EVERY),
            inst,
            _file: PersistFile(file),
        }
    }

    fn measurements(&self) -> Vec<Vec<f64>> {
        read(self.measurement)
    }
}

fn read(sub: ffi::Handle) -> Vec<Vec<f64>> {
    let mut out = Vec::new();
    ffi::read_double_arrays(sub, |v| out.push(v.to_vec()));
    out
}

fn link(port: u16, udp_port: u16) -> Link {
    Link::new(&Options {
        server: format!("127.0.0.1:{port}"),
        name: "cam".into(),
        udp_port,
    })
    .unwrap()
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "timed out: {what}"
        );
        sleep(Duration::from_millis(2));
    }
}

fn bits(v: &[f64]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Every pose arrives once, in order, with its capture time on both topics, and the UDP copies
/// are the same values.
#[test]
fn publishes_every_measurement() {
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_nonblocking(true).unwrap();
    let port = free_port();
    let robot = Robot::start(port);
    let mut link = link(port, udp.local_addr().unwrap().port());
    wait("connection", || link.connected());

    let (mut want, mut got, mut poses, mut packets) = (vec![], vec![], vec![], vec![]);
    let mut buf = [0; 200];
    for i in 0..700u32 {
        let capture = ffi::mono() - 0.004;
        let m = Measurement {
            x: f64::from(i) * 0.01,
            ..M
        };
        assert!(link.publish_measurement(capture, &m));
        want.push((link.mono_to_server_us(capture), m));
        got.extend(robot.measurements());
        poses.extend(read_raw(robot.pose));
        while let Ok(n) = udp.recv(&mut buf) {
            packets.push(buf[..n].to_vec());
        }
        sleep(Duration::from_micros(2857));
    }
    wait("the last values", || {
        got.extend(robot.measurements());
        poses.extend(read_raw(robot.pose));
        while let Ok(n) = udp.recv(&mut buf) {
            packets.push(buf[..n].to_vec());
        }
        got.len() >= want.len() && poses.len() >= want.len() && packets.len() >= want.len()
    });
    assert_eq!(
        (got.len(), poses.len(), packets.len()),
        (want.len(), want.len(), want.len())
    );
    for (i, (capture, m)) in want.iter().enumerate() {
        let v = &got[i];
        assert_eq!(v.len(), 11);
        assert_eq!(v[..2], [2.0, i as f64]);
        // the clock offset may have been measured again in between
        assert!((v[2] - capture).abs() < 100.0);
        assert_eq!(
            v[3..],
            [m.x, m.y, m.theta, 0.01, 0.02, 0.03, 2.0, 1.0][..],
            "measurement {i}"
        );
        let (stamp, pose) = &poses[i];
        assert_eq!(*pose, wire::pose2d(m), "pose {i}");
        assert!((*stamp as f64 - v[2]).abs() < 2000.0, "stamp {i}");
        assert_eq!(packets[i][..9], *b"LDST\x02\x03cam");
        assert_eq!(packets[i][9..], bits(v), "packet {i}");
    }
    let (sent, errors, addr) = link.udp_stats();
    assert_eq!((sent, errors), (700, 0));
    assert_eq!(addr, Some("127.0.0.1".parse().unwrap()));
    for (name, text) in wire::POSE2D_SCHEMAS {
        let topic = format!("/.schema/{name}");
        let sub = robot.inst.subscribe_raw(&topic, "structschema", &EVERY);
        let mut got = vec![];
        wait(name, || {
            got.extend(read_raw(sub));
            !got.is_empty()
        });
        assert_eq!(got[0].1, text.as_bytes(), "{name}");
    }
}

#[test]
fn server_may_start_later() {
    let port = free_port();
    let mut link = link(port, 0);
    for _ in 0..20 {
        assert!(!link.publish_measurement(ffi::mono(), &M));
        link.publish_status(1, 350.0, 100, 50.0);
        sleep(Duration::from_millis(5));
    }
    assert!(!link.connected());

    let robot = Robot::start(port);
    wait("connection", || link.connected());
    // nothing from before the connection
    sleep(Duration::from_millis(300));
    assert_eq!(robot.measurements(), Vec::<Vec<f64>>::new());
    assert_eq!(read_raw(robot.pose), vec![]);
    assert_eq!(read(robot.status), Vec::<Vec<f64>>::new());

    assert!(link.publish_measurement(ffi::mono(), &M));
    link.publish_status(1, 350.0, 100, 50.0);
    let (mut got, mut status) = (vec![], vec![]);
    wait("values", || {
        got.extend(robot.measurements());
        status.extend(read(robot.status));
        !got.is_empty() && !status.is_empty()
    });
    // unsent poses don't use up sequence numbers, or they would look lost
    assert_eq!(got[0][1], 0.0);
    assert_eq!(status, [[2.0, 1.0, 350.0, 100.0, 50.0]]);
}

/// A rebooted robot must not get the last pose from before.
#[test]
fn restart_does_not_resend() {
    let port = free_port();
    let robot = Robot::start(port);
    let mut link = link(port, 0);
    // an ordinary publisher, to show that ntcore does resend and that this test would see it
    let control = link.inst.publish_double_array("/control", &POSE_PUB);
    wait("connection", || link.connected());
    ffi::set_double_array(control, 0, &[42.0]);
    assert!(link.publish_measurement(ffi::mono(), &M));
    let (mut got, mut ctl) = (vec![], vec![]);
    wait("first values", || {
        got.extend(robot.measurements());
        ctl.extend(read(robot.control));
        !got.is_empty() && !ctl.is_empty()
    });

    drop(robot);
    wait("disconnection", || {
        link.publish_status(0, 0.0, 0, 0.0);
        !link.connected()
    });
    assert!(!link.publish_measurement(ffi::mono(), &M));

    let robot = Robot::start(port);
    let mut ctl = vec![];
    wait("the control value again", || {
        link.publish_status(0, 0.0, 0, 0.0);
        ctl.extend(read(robot.control));
        !ctl.is_empty()
    });
    wait("connection", || link.connected());
    sleep(Duration::from_millis(300));
    assert_eq!(robot.measurements(), Vec::<Vec<f64>>::new());
    assert_eq!(read_raw(robot.pose), vec![]);

    assert!(link.publish_measurement(ffi::mono(), &M));
    let (mut got, mut poses) = (vec![], vec![]);
    wait("a new pose", || {
        got.extend(robot.measurements());
        poses.extend(read_raw(robot.pose));
        !got.is_empty() && !poses.is_empty()
    });
    assert_eq!((got.len(), poses.len(), got[0][1]), (1, 1, 1.0));
}

#[test]
fn receives_from_the_robot() {
    let port = free_port();
    let robot = Robot::start(port);
    let link = link(port, 0);
    assert_eq!(link.fms(), Fms::default());
    wait("connection", || link.connected());

    robot
        .inst
        .put_integer("/FMSInfo/FMSControlData", 1 | 2 | 16 | 32);
    robot.inst.put_integer("/FMSInfo/MatchType", 3);
    robot.inst.put_integer("/FMSInfo/MatchNumber", 12);
    robot.inst.put_integer("/FMSInfo/ReplayNumber", 2);
    robot.inst.put_integer("/FMSInfo/StationNumber", 3);
    robot.inst.put_bool("/FMSInfo/IsRedAlliance", true);
    robot.inst.put_string("/FMSInfo/EventName", "CASJ");
    let want = Fms {
        mode: RobotMode::Auto,
        match_label: "E12r2".into(),
        event: "CASJ".into(),
        red: true,
        station: 3,
        fms: true,
        ds: true,
    };
    wait("FMS info", || link.fms() == want);

    // SystemCore: auto, enabled, FMS and DS attached, with an op mode in the low bits.
    let word: u64 = 1 << 56 | 1 << 58 | 1 << 60 | 1 << 61 | 0x1234;
    robot.inst.put_integer("/DriverStation/MatchType", 2);
    robot.inst.put_integer("/DriverStation/MatchNumber", 7);
    robot.inst.put_raw(
        "/DriverStation/ControlWord",
        "struct:ControlWord",
        &word.to_le_bytes(),
    );
    wait("SystemCore match info", || {
        let f = link.fms();
        f.fms && f.ds && f.mode == RobotMode::Auto && f.match_label == "Q7"
    });

    let publisher = robot
        .inst
        .publish_double_array("/lodestone/cam/robotPose", &POSE_PUB);
    let (mut poses, mut new) = (vec![(9.0, 9.0, 9.0, 9.0)], vec![]);
    link.robot_poses(&mut poses);
    assert_eq!(poses, vec![]);
    ffi::set_double_array(publisher, 0, &[1.0, 0.0, 0.0, 0.0, 0.0]); // the old field coordinates
    ffi::set_double_array(publisher, 0, &[2.0, 5e6, 0.0]); // too short
    for i in 0..10 {
        ffi::set_double_array(publisher, 0, &[2.0, 2e6, f64::from(i), 4.0, 0.5]);
    }
    robot.inst.flush();
    wait("robot poses", || {
        link.robot_poses(&mut new);
        poses.append(&mut new);
        poses.len() >= 10
    });
    let want: Vec<_> = (0..10).map(|i| (2.0, f64::from(i), 4.0, 0.5)).collect();
    assert_eq!(poses, want);
}

#[test]
fn offline_is_harmless() {
    let mut link = Link::new(&Options {
        name: "cam".into(),
        udp_port: 5809,
        ..Options::default()
    })
    .unwrap();
    assert!(!link.publish_measurement(f64::NAN, &M));
    link.publish_status(0, 0.0, 0, f64::NAN);
    assert_eq!(link.udp_stats(), (0, 0, None));
    assert_eq!(link.server_offset_us(), None);
}

#[test]
fn udp_is_marked_expedited() {
    let udp = Udp::new("cam", 5809).unwrap().unwrap();
    assert_eq!(get_tos(&udp.socket), 0xB8);
    assert!(Udp::new("cam", 0).unwrap().is_none());
}

#[test]
fn bad_names() {
    for name in ["", "caméra"] {
        let options = Options {
            name: name.into(),
            ..Options::default()
        };
        assert!(matches!(Link::new(&options), Err(Error::Name(_))));
    }
}

#[test]
fn server_forms() {
    let parse = |s| Server::parse(s).unwrap();
    assert_eq!(parse(""), Server::Offline);
    assert_eq!(parse("254"), Server::Team(254));
    assert_eq!(parse("10.2.54.2"), Server::Host("10.2.54.2", 0));
    assert_eq!(parse("localhost:5811"), Server::Host("localhost", 5811));
    assert_eq!(parse("fe80::1"), Server::Host("fe80::1", 0));
    assert!(matches!(Server::parse("99999999999"), Err(Error::Team(_))));
}

#[test]
fn fms_labels_and_modes() {
    use RobotMode::*;
    for (ctl, mode) in [
        (0, Disabled),
        (1, Teleop),
        (3, Auto),
        (5, Test),
        (9, Estop),
        (2, Disabled),
    ] {
        assert_eq!(robot_mode(ctl), mode, "{ctl}");
    }
    for (word, mode) in [
        (0, Disabled),
        (1 << 56, Disabled),
        (1 << 58 | 1 << 56, Auto),
        (1 << 58 | 2 << 56, Teleop),
        (1 << 58 | 3 << 56, Test),
        (1 << 59 | 1 << 58, Estop),
    ] {
        assert_eq!(control_word_mode(word), mode, "{word:#x}");
    }
    assert_eq!(match_label(2, 7, 1), "Q7");
    assert_eq!(match_label(1, 7, 2), "P7r2");
    assert_eq!(match_label(0, 7, 1), "");
    assert_eq!(match_label(2, 0, 1), "");
}

/// The stand-in robot counts what a real link sends, and notices what's wrong with it.
#[test]
fn stand_in_robot() {
    let mut robot = stand_in::Robot::start("cam").unwrap();
    let mut link = link(robot.port, robot.udp_port);
    wait("connection", || link.connected());
    for _ in 0..2 {
        link.publish_status(1, 350.0, 0, 50.0); // the same twice still counts
        sleep(Duration::from_millis(100));
    }
    for i in 0..200 {
        let age = if i == 100 { 2.0 } else { 0.004 }; // one from two seconds ago
        let m = Measurement {
            x: f64::from(i),
            ..M
        };
        assert!(link.publish_measurement(ffi::mono() - age, &m));
        robot.poll();
        sleep(Duration::from_millis(2));
    }
    wait("everything", || {
        robot.poll();
        let r = robot.received();
        r.poses == 200 && r.udp_delays_ms.len() == 200 && r.statuses == 2
    });
    sleep(Duration::from_millis(600)); // for poses without a partner
    robot.poll();
    let r = robot.received();
    assert_eq!((r.lost, r.bad_times, r.mismatched), (0, 1, 0), "{r:?}");
    assert!(r.delays_ms.iter().all(|d| (4.0..100.0).contains(d)));

    link.seq += 3; // as if three never came
    assert!(link.publish_measurement(ffi::mono(), &M));
    wait("the pose after a gap", || {
        robot.poll();
        robot.received().poses == 201
    });
    assert_eq!(robot.received().lost, 3);

    // A UDP copy whose pose never comes over NT, as when the camera stops.
    let mut packet = wire::Packet::new("cam").unwrap();
    let late = packet.fill(&wire::measurement(link.seq, ffi::now() as f64, &M));
    let socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    socket.send_to(late, ("127.0.0.1", robot.udp_port)).unwrap();
    wait("the late copy", || {
        robot.poll();
        robot.udp_extra() == (0, 1)
    });
    assert_eq!(robot.received().udp_delays_ms.len(), 201);
}

#[test]
fn only_errors_are_logged() {
    assert!(ffi::is_error(40, "anything"));
    assert!(ffi::is_error(
        20,
        "NT4 server socket error: address already in use"
    ));
    assert!(!ffi::is_error(20, "NT4 socket error: operation canceled"));
    assert!(!ffi::is_error(20, "CONNECTED NT4 client 'cam@1'"));
}
