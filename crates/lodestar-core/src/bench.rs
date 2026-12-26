//! Bench tests: run one on a device and judge the result.
use crate::Result;
use crate::device::{Device, PROGRAM};
use crate::ssh::Session;
use crate::store::Store;
use lodestone_nt::stand_in::{Received, Robot};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Measure {
    pub name: String,
    pub value: String,
    /// What it had to be, in words; empty if it isn't judged.
    pub limit: String,
    pub ok: bool,
}

/// One finished test.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub test: String,
    pub device: String,
    pub version: String,
    /// Milliseconds since 1970.
    pub when: u64,
    pub passed: bool,
    pub measures: Vec<Measure>,
    #[serde(default)]
    pub delays: Vec<Delays>,
}

/// How long poses took to arrive one way.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Delays {
    pub path: String,
    /// How many took 0 to 1 ms, 1 to 2 ms and so on. The last also has the rest.
    pub bins: Vec<u32>,
}

/// The measures, and the delays if the test has them.
type Judged = (Vec<Measure>, Vec<Delays>);

#[derive(Deserialize)]
struct Check {
    name: String,
    level: String,
    detail: String,
}

#[derive(Deserialize)]
struct Capture {
    fps: f64,
    skipped: u32,
    damaged: u32,
    max_gap_ms: f64,
    moves: u32,
}

const MIN_FPS: f64 = 350.0;
/// One frame lasts 2.83 ms; a gap past this means one arrived late.
const MAX_GAP_MS: f64 = 3.5;

/// Camera name for the robot connection test: topics don't mix with a real camera's.
const NT_NAME: &str = "lodestar-test";
const NT_SECONDS: u32 = 10;
/// Exposure, readout, solving and an ordinary Wi-Fi hop.
const MAX_DELAY_MS: f64 = 25.0;
const DELAY_BINS: usize = 41;
/// Searching the whole sensor takes five frames, 14 ms; then come exposure and solving.
const MAX_RECOVERY_MS: f64 = 30.0;
/// Tilting a tag by hand isn't more exact than this.
const MAX_FOCAL_ERROR: f64 = 0.1;

fn health(out: &str) -> Result<Judged> {
    let checks: Vec<Check> =
        serde_json::from_str(out).map_err(|e| format!("Can't read the health check: {e}"))?;
    let measures = checks.into_iter().map(|c| Measure {
        ok: c.level != "bad",
        limit: if c.level == "warn" {
            "Worth a look".into()
        } else {
            String::new()
        },
        name: capitalize(&c.name),
        value: c.detail,
    });
    Ok((measures.collect(), Vec::new()))
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// What `strip-timing --json` prints. Times are from the end of a move's write, in us.
#[derive(Deserialize)]
struct StripTiming {
    moves: u32,
    checked: u32,
    wrong: u32,
    torn: u32,
    unclear: u32,
    misplaced_any_time: u32,
    checked_any_time: u32,
    old_us: f64,
    new_us: f64,
    used_us: f64,
    guard_us: f64,
}

fn strip_timing(out: &str) -> Result<Judged> {
    let t: StripTiming =
        serde_json::from_str(out).map_err(|e| format!("Can't read the strip timing test: {e}"))?;
    let m = |name: &str, value: String, limit: &str, ok| Measure {
        name: name.into(),
        value,
        limit: limit.into(),
        ok,
    };
    let look = |fine| if fine { "" } else { "Worth a look" };
    let zero = |name, n: u32| m(name, n.to_string(), "must be 0", n == 0);
    let effect = 0.5 * (t.old_us + t.new_us);
    Ok((
        vec![
            m(
                "Strip moves",
                t.moves.to_string(),
                "at least 1",
                t.moves > 0,
            ),
            m(
                "Frames checked",
                t.checked.to_string(),
                "at least 1",
                t.checked > 0,
            ),
            zero("At the wrong position", t.wrong),
            zero("Torn between two", t.torn),
            m("Unclear", t.unclear.to_string(), look(t.unclear == 0), true),
            m(
                "Moves take effect",
                format!("{effect:.0} µs after the write, {:.0} assumed", t.used_us),
                look((effect - t.used_us).abs() <= t.guard_us),
                true,
            ),
            m(
                "If a move is badly timed",
                format!(
                    "{} of {} frames misplaced",
                    t.misplaced_any_time, t.checked_any_time
                ),
                look(t.misplaced_any_time == 0),
                true,
            ),
        ],
        Vec::new(),
    ))
}

/// What `tag-recovery --json` prints.
#[derive(Deserialize)]
struct Recovery {
    blinks: usize,
    found_ms: Vec<f64>,
    dropped: u32,
}

fn recovery(out: &str) -> Result<Judged> {
    let mut r: Recovery =
        serde_json::from_str(out).map_err(|e| format!("Can't read the tag recovery test: {e}"))?;
    let m = |name: &str, value: String, limit: String, ok| Measure {
        name: name.into(),
        value,
        limit,
        ok,
    };
    let found = r.found_ms.len();
    let mut measures = vec![m(
        "Tag found again",
        format!("{found} of {} times", r.blinks),
        "every time".into(),
        found > 0 && found == r.blinks,
    )];
    r.found_ms.sort_unstable_by(f64::total_cmp);
    if let (Some(&typical), Some(slowest)) = (r.found_ms.get(found / 2), r.found_ms.last()) {
        measures.push(m(
            "Typical time to a pose",
            format!("{typical:.1} ms"),
            format!("at most {MAX_RECOVERY_MS} ms"),
            typical <= MAX_RECOVERY_MS,
        ));
        measures.push(m(
            "Slowest",
            format!("{slowest:.1} ms"),
            String::new(),
            true,
        ));
    }
    let look = if r.dropped == 0 { "" } else { "Worth a look" };
    measures.push(m(
        "Lost again right after",
        format!("{} frames", r.dropped),
        look.into(),
        true,
    ));
    Ok((measures, Vec::new()))
}

/// What `field-of-view --json` prints.
#[derive(Deserialize)]
struct FieldOfView {
    with_tag: u32,
    ways: u32,
    /// Missing when no direction had enough views.
    scale: Option<f64>,
    measured_deg: Option<f64>,
    calibrated_deg: f64,
    calibrated: bool,
}

fn field_of_view(out: &str) -> Result<Judged> {
    let f: FieldOfView =
        serde_json::from_str(out).map_err(|e| format!("Can't read the field of view test: {e}"))?;
    let m = |name: &str, value: String, limit: String, ok| Measure {
        name: name.into(),
        value,
        limit,
        ok,
    };
    let mut measures = vec![
        m(
            "Frames with a tag",
            f.with_tag.to_string(),
            "at least 1".into(),
            f.with_tag > 0,
        ),
        m(
            "Ways the tag was tilted",
            format!("{} of 4", f.ways),
            "at least 3".into(),
            f.ways >= 3,
        ),
    ];
    if let (Some(scale), Some(degrees)) = (f.scale, f.measured_deg) {
        let look = if f.calibrated { "" } else { "Worth a look" };
        let source = if f.calibrated {
            format!("{:.0}°", f.calibrated_deg)
        } else {
            format!("{:.0}°, a guess: not calibrated yet", f.calibrated_deg)
        };
        measures.push(m(
            "Width it sees",
            format!("about {degrees:.0}°"),
            String::new(),
            true,
        ));
        measures.push(m("Width by its calibration", source, look.into(), true));
        measures.push(m(
            "Focal length",
            format!("{:+.1}% from the calibration", (scale - 1.0) * 100.0),
            format!("within {:.0}%", MAX_FOCAL_ERROR * 100.0),
            (scale - 1.0).abs() <= MAX_FOCAL_ERROR,
        ));
    }
    Ok((measures, Vec::new()))
}

fn capture(out: &str) -> Result<Judged> {
    let c: Capture =
        serde_json::from_str(out).map_err(|e| format!("Can't read the speed test: {e}"))?;
    let m = |name: &str, value: String, limit: String, ok| Measure {
        name: name.into(),
        value,
        limit,
        ok,
    };
    let zero = || "must be 0".to_string();
    Ok((
        vec![
            m(
                "Frame rate",
                format!("{:.1} fps", c.fps),
                format!("at least {MIN_FPS}"),
                c.fps >= MIN_FPS,
            ),
            m(
                "Frames missed",
                c.skipped.to_string(),
                zero(),
                c.skipped == 0,
            ),
            m(
                "Frames damaged",
                c.damaged.to_string(),
                zero(),
                c.damaged == 0,
            ),
            m(
                "Longest gap",
                format!("{:.2} ms", c.max_gap_ms),
                format!("at most {MAX_GAP_MS} ms"),
                c.max_gap_ms <= MAX_GAP_MS,
            ),
            m(
                "Strip moves",
                c.moves.to_string(),
                "at least 1".into(),
                c.moves > 0,
            ),
        ],
        Vec::new(),
    ))
}

/// Runs the device's own program and judges what it prints.
async fn judge_output(
    ssh: &Session,
    args: &str,
    judge: impl Fn(&str) -> Result<Judged>,
) -> Result<Judged> {
    let command = format!("\"$HOME/{PROGRAM}\" {args}");
    let out = ssh.run(&command, b"", Duration::from_secs(40)).await?;
    // A failed check also exits with an error, but still reports what it found.
    match judge(&out.stdout) {
        Ok(r) => Ok(r),
        Err(e) if out.code == Some(0) => Err(e),
        Err(_) => Err(out.ok("The test").err().unwrap_or_default()),
    }
}

/// This computer's address, as the device sees it.
async fn own_address(device: &Device) -> Result<Ipv4Addr> {
    let lost = || {
        format!(
            "Can't tell which of this computer's addresses {} can reach.",
            device.title()
        )
    };
    let found = tokio::net::lookup_host((device.host.as_str(), device.port)).await;
    let there: SocketAddr = found
        .map_err(|_| lost())?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(lost)?;
    // Connecting a UDP socket sends nothing: it only picks the way there.
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|_| lost())?;
    socket.connect(there).map_err(|_| lost())?;
    match socket.local_addr().map(|a| a.ip()) {
        Ok(IpAddr::V4(ip)) => Ok(ip),
        _ => Err(lost()),
    }
}

/// Stands in for the robot while the device sends it poses. In bench mode, so any tag will do.
async fn robot_connection(device: &Device, ssh: &Session) -> Result<Judged> {
    let address = own_address(device).await?;
    let mut robot =
        Robot::start(NT_NAME).map_err(|e| format!("Can't stand in for the robot: {e}"))?;
    let port = robot.port;
    let command = format!(
        "\"$HOME/{PROGRAM}\" run --bench --no-web --seconds {NT_SECONDS} --name {NT_NAME} \
         --server {address}:{port} --udp-port {}",
        robot.udp_port
    );
    let done = Arc::new(AtomicBool::new(false));
    let listening = std::thread::spawn({
        let done = done.clone();
        move || {
            while !done.load(Ordering::Relaxed) {
                robot.poll();
                std::thread::sleep(Duration::from_millis(1));
            }
            robot.received()
        }
    });
    let out = ssh.run(&command, b"", Duration::from_secs(40)).await;
    done.store(true, Ordering::Relaxed);
    let received = listening.join();
    out?.ok("The test")?;
    let received = received.map_err(|_| "Standing in for the robot failed.")?;
    if received.statuses == 0 {
        return Err(format!(
            "{} ran, but couldn't reach this computer at {address}. A firewall here may be \
             blocking port {port}.",
            device.title()
        ));
    }
    if received.other_version {
        return Err(format!(
            "The Lodestone on {} doesn't match this Lodestar. Replace it from Software, then run \
             this again.",
            device.title()
        ));
    }
    Ok(judge_connection(&received))
}

fn judge_connection(r: &Received) -> Judged {
    let m = |name: &str, value: String, limit: &str, ok| Measure {
        name: name.into(),
        value,
        limit: limit.into(),
        ok,
    };
    let none = |name, n: u32| m(name, n.to_string(), "must be 0", n == 0);
    let mut out = vec![m("Connection", "Connected".into(), "", true)];
    if r.poses == 0 {
        let seen = "None. Is a tag in view, in enough light?";
        out.push(m("Poses received", seen.into(), "at least 1", false));
        return (out, Vec::new());
    }
    out.push(m("Poses received", r.poses.to_string(), "at least 1", true));
    out.push(none("Poses lost", r.lost));
    out.push(none("Wrong times", r.bad_times));
    out.push(none("Pose2d copies that differ", r.mismatched));
    // The robot uses whichever copy arrives first. UDP is quicker, but it works without.
    let udp = r.udp_delays_ms.len();
    let limit = if udp >= r.poses as usize / 2 {
        ""
    } else {
        "Worth a look"
    };
    let count = format!("{udp} of {}", r.poses);
    out.push(m("UDP copies received", count, limit, true));

    let limit = format!("typical at most {MAX_DELAY_MS} ms");
    let mut delays = Vec::new();
    for (path, ms, limit) in [
        ("NetworkTables", &r.delays_ms, limit.as_str()),
        ("UDP", &r.udp_delays_ms, ""),
    ] {
        if ms.is_empty() {
            continue;
        }
        let mut sorted = ms.clone();
        sorted.sort_unstable_by(f64::total_cmp);
        let at = |q: f64| sorted[((q * ms.len() as f64) as usize).min(ms.len() - 1)];
        let (p50, p99) = (at(0.5), at(0.99));
        let value = format!("{p50:.1} ms, slowest 1% {p99:.1} ms");
        let ok = limit.is_empty() || p50 <= MAX_DELAY_MS;
        out.push(m(&format!("{path} delay"), value, limit, ok));
        let mut bins = vec![0; DELAY_BINS];
        for &d in ms {
            bins[(d.max(0.0) as usize).min(DELAY_BINS - 1)] += 1;
        }
        delays.push(Delays {
            path: path.into(),
            bins,
        });
    }
    (out, delays)
}

/// Runs a test on the device and saves the result.
pub async fn run(store: &Store, device: &Device, test: &str) -> Result<Run> {
    type Judge = fn(&str) -> Result<Judged>;
    let on_device: Option<(&str, Judge)> = match test {
        "health" => Some(("doctor --json", health)),
        "capture" => Some(("capture --json --sweep --seconds 5", capture)),
        "latch" => Some(("strip-timing --json", strip_timing)),
        "fov" => Some(("field-of-view --json", field_of_view)),
        "recovery" => Some(("tag-recovery --json", recovery)),
        "nt" => None,
        _ => return Err(format!("There's no test called {test}.")),
    };
    let status = device.status(store).await?;
    let version = status
        .version
        .ok_or("Lodestone isn't installed on this device. Install it from Software.")?;
    if test != "health" && status.running {
        return Err("Lodestone is using the camera. Stop it first, then run this again.".into());
    }
    let ssh = device.connect(store).await?;
    let result = match on_device {
        Some((args, judge)) => judge_output(&ssh, args, judge).await,
        None => robot_connection(device, &ssh).await,
    };
    ssh.close().await;
    let (measures, delays) = result?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let run = Run {
        test: test.into(),
        device: device.name.clone(),
        version,
        when: now.map_or(0, |d| d.as_millis() as u64),
        passed: !measures.is_empty() && measures.iter().all(|m| m.ok),
        measures,
        delays,
    };
    store.add_run(&run)?;
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_limits() {
        let j = |fps: f64, skipped: u32, gap: f64| {
            format!(
                r#"{{"frames":9,"fps":{fps},"skipped":{skipped},"damaged":0,"max_gap_ms":{gap},"moves":5,"mean":1.0,"gaps_ms":[2.8,2.9]}}"#
            )
        };
        let bad = |s: String| {
            let m = capture(&s).unwrap().0;
            m.into_iter()
                .filter(|m| !m.ok)
                .map(|m| m.name)
                .collect::<Vec<_>>()
        };
        assert!(bad(j(353.6, 0, 2.83)).is_empty());
        assert_eq!(bad(j(248.0, 0, 2.83)), ["Frame rate"]);
        assert_eq!(bad(j(353.6, 2, 8.5)), ["Frames missed", "Longest gap"]);
        assert!(capture("no camera").is_err());
    }

    #[test]
    fn strip_timing_limits() {
        let judge = |wrong: u32, effect: f64, any_time: u32| {
            let out = format!(
                r#"{{"moves":150,"checked":1800,"wrong":{wrong},"torn":0,"unclear":0,"unsure":0,
                "misplaced_any_time":{any_time},"checked_any_time":1700,"old_us":{},"new_us":{},
                "used_us":-373.0,"guard_us":150.0}}"#,
                effect - 20.0,
                effect + 20.0
            );
            strip_timing(&out).unwrap().0
        };
        let failed = |m: Vec<Measure>| m.iter().filter(|m| !m.ok).count();
        let warned = |m: Vec<Measure>| m.iter().filter(|m| m.limit == "Worth a look").count();
        assert_eq!(
            (failed(judge(0, -380.0, 0)), warned(judge(0, -380.0, 0))),
            (0, 0)
        );
        assert_eq!((failed(judge(0, 0.0, 9)), warned(judge(0, 0.0, 9))), (0, 2));
        assert_eq!(failed(judge(1, -380.0, 0)), 1);
        assert!(strip_timing("the camera is busy").is_err());
    }

    #[test]
    fn field_of_view_limits() {
        let judge = |ways: u32, rest: &str| {
            let out = format!(
                r#"{{"with_tag":900,"views":400,"ways":{ways},"calibrated_deg":67.8,{rest}}}"#
            );
            let m = field_of_view(&out).unwrap().0.into_iter();
            m.filter(|m| !m.ok).map(|m| m.name).collect::<Vec<_>>()
        };
        let good = r#""scale":1.02,"measured_deg":66.7,"calibrated":true"#;
        assert!(judge(4, good).is_empty());
        assert_eq!(judge(2, good), ["Ways the tag was tilted"]);
        let wrong = r#""scale":0.7,"measured_deg":87.7,"calibrated":true"#;
        assert_eq!(judge(4, wrong), ["Focal length"]);
        let none = r#""scale":null,"measured_deg":null,"calibrated":false"#;
        assert_eq!(judge(0, none), ["Ways the tag was tilted"]);
        assert!(field_of_view("no camera").is_err());
    }

    #[test]
    fn recovery_limits() {
        let bad = |out: &str| {
            let m = recovery(out).unwrap().0.into_iter();
            m.filter(|m| !m.ok).map(|m| m.name).collect::<Vec<_>>()
        };
        let good = r#"{"blinks":3,"found_ms":[90.0,12.5,18.0],"dropped":0}"#;
        assert!(bad(good).is_empty());
        let slow = r#"{"blinks":3,"found_ms":[45.0,31.0],"dropped":2}"#;
        assert_eq!(bad(slow), ["Tag found again", "Typical time to a pose"]);
        let never = r#"{"blinks":3,"found_ms":[],"dropped":0}"#;
        assert_eq!(bad(never), ["Tag found again"]);
        assert!(recovery("no tag").is_err());
    }

    #[test]
    fn connection_limits() {
        let bad = |r: &Received| {
            let m = judge_connection(r).0.into_iter();
            m.filter(|m| !m.ok).map(|m| m.name).collect::<Vec<_>>()
        };
        let good = Received {
            statuses: 90,
            poses: 1000,
            udp_delays_ms: vec![2.0; 1000],
            delays_ms: vec![5.0; 1000],
            ..Received::default()
        };
        assert!(bad(&good).is_empty());
        let spread = Received {
            delays_ms: vec![-1.0, 5.0, 5.9, 39.9, 40.0, 300.0],
            ..good.clone()
        };
        let delays = judge_connection(&spread).1.remove(0).bins;
        assert_eq!([0, 5, 39, 40].map(|i| delays[i]), [1, 2, 1, 2]);
        assert_eq!(bad(&Received::default()), ["Poses received"]);
        let lost = Received {
            lost: 2,
            delays_ms: vec![40.0; 1000],
            ..good
        };
        assert_eq!(bad(&lost), ["Poses lost", "NetworkTables delay"]);
    }

    #[test]
    fn health_levels() {
        let s = r#"[{"name":"driver","level":"bad","detail":"x"},{"name":"t","level":"warn","detail":"y"}]"#;
        let m = health(s).unwrap().0;
        assert_eq!((m[0].ok, m[1].ok), (false, true));
    }
}
