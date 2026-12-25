//! Stands in for the robot for 15 s and prints what a camera sent.
//! Usage: stand_in CAMERA_NAME, then point the camera at the port it prints.
use std::time::{Duration, Instant};

fn main() -> std::io::Result<()> {
    let name = std::env::args().nth(1).unwrap_or("lodestone".into());
    let mut robot = lodestone_nt::stand_in::Robot::start(&name)?;
    println!("{} {}", robot.port, robot.udp_port);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        robot.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut r = robot.received();
    println!(
        "UDP only, (at the start, at the end): {:?}",
        robot.udp_extra()
    );
    for (name, delays) in [("NT", &mut r.delays_ms), ("UDP", &mut r.udp_delays_ms)] {
        delays.sort_unstable_by(f64::total_cmp);
        let at = |q: usize| delays.get(delays.len() * q / 100).copied();
        let n = delays.len();
        println!(
            "{name}: {n} poses, delay p50 {:?} p99 {:?} ms",
            at(50),
            at(99)
        );
        delays.clear();
    }
    println!("{r:?}");
    Ok(())
}
