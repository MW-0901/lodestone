//! Publishes made-up poses like a tracking camera, to test against
//! the `stand_in` example or a robot.
//!
//!     publish <server> [--name lodestone] [--rate 350] [--seconds 10] [--udp-port 0]

use std::time::{Duration, Instant};
use std::{env, thread};

use lodestone_nt::{Link, Measurement, Options};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mut options = Options {
        name: "lodestone".into(),
        ..Options::default()
    };
    let (mut rate, mut seconds) = (350.0, 10.0);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--name" => options.name = value()?,
            "--rate" => rate = value()?.parse()?,
            "--seconds" => seconds = value()?.parse()?,
            "--udp-port" => options.udp_port = value()?.parse()?,
            _ => options.server = arg,
        }
    }

    let mut link = Link::new(&options)?;
    let period = Duration::from_secs_f64(1.0 / rate);
    let start = Instant::now();
    let (mut next, mut second) = (start, 0);
    let (mut sent, mut skipped) = (0u64, 0u64);
    let mut calls = Vec::with_capacity((rate * seconds) as usize + 1);
    let (mut poses, mut received) = (Vec::with_capacity(64), 0);
    while start.elapsed().as_secs_f64() < seconds {
        let t = start.elapsed().as_secs_f64();
        let m = Measurement {
            x: 8.0 + 3.0 * t.cos(),
            y: 4.0 + 2.0 * t.sin(),
            theta: t.sin(),
            std_devs: [0.01, 0.01, 0.005],
            tag_count: 2,
            frames: 1,
        };
        let capture = lodestone_nt::mono();
        let call = Instant::now();
        if link.publish_measurement(capture, &m) {
            calls.push(call.elapsed());
            sent += 1;
        } else {
            skipped += 1;
        }
        link.robot_poses(&mut poses);
        received += poses.len();
        if t as u64 > second {
            second = t as u64;
            link.publish_status(1, rate, 200, 50.0);
            println!(
                "{second} s: connected {}, server offset {:?} us, {:?}",
                link.connected(),
                link.server_offset_us(),
                link.fms()
            );
        }
        next += period;
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    // let ntcore send the last ones
    thread::sleep(Duration::from_millis(200));

    calls.sort();
    let pct = |q: f64| calls.get((q * calls.len() as f64) as usize);
    println!("{sent} poses sent, {skipped} skipped before connecting, {received} robot poses");
    println!(
        "publish call p50 {:?} p99 {:?} max {:?}",
        pct(0.5),
        pct(0.99),
        calls.last()
    );
    let (sent, errors, addr) = link.udp_stats();
    println!("UDP: {sent} sent, {errors} errors, to {addr:?}");
    Ok(())
}
