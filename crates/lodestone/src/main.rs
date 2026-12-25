//! The Lodestone camera program.
use lodestone::{
    camera, doctor, fov_test, lens_calibration, mount_calibration, record, recovery_test, run,
    serve, strip_test,
};

use lodestone_common::config_folder::ConfigFolder;
use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Duration;

const HELP: &str = "\
lodestone: AprilTag localization camera

  lodestone run [options]         find tags and send poses; run --help lists the options
  lodestone serve [options]       host the camera's web page, which runs the pipeline too;
                                  serve --help lists the options
  lodestone doctor [--json]       check that this device is ready; changes nothing
  lodestone setup [--full]        configure the camera for the strip, or the full frame
  lodestone check-config FOLDER   check a lodestone-config folder, or the repository that has
                                  one; for CI too, see docs/config-sync.md
  lodestone version               print the version
  lodestone licenses              print the licenses of Lodestone and everything built into it
  lodestone capture [--json] [--full] [--seconds N] [--sweep] [--save FILE.pgm]
                                  configure, stream and measure frame rate and drops;
                                  --sweep keeps moving the strip while it runs,
                                  --strip-y ROW holds its top at that image row (0-500)
  lodestone strip-timing [--json]
                                  check that each frame's strip position is known; the
                                  camera must look at something still, with some detail
  lodestone field-of-view [--json]
                                  roughly check the lens calibration, for up to 25 s, with
                                  a tag tilted about 45 degrees left, right, up and down
  lodestone tag-recovery [--json]
                                  blind the camera again and again, and time how long a
                                  tag in front of it takes to be found again
  lodestone calibrate-lens [--json] [--views N] [--pictures FOLDER]
  lodestone calibrate-mount RIG.json [--json] [--frames N]
                                  work out where the camera sits on the robot, from tags at
                                  measured places in front of it
  lodestone recordings            list the recorded runs
  lodestone report [RUN]          say how a recorded run went, the latest if none is given
  lodestone events [RUN]          print a recorded run's events; report --help lists the
                                  options of these three
  Camera options: [--vblank ROWS] [--exposure ROWS] [--gain N]
";

#[derive(Default)]
struct Args {
    json: bool,
    full: bool,
    sweep: bool,
    seconds: Option<f64>,
    vblank: Option<i32>,
    exposure: Option<i32>,
    gain: Option<i32>,
    strip_y: Option<i32>,
    save: Option<String>,
}

fn parse(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args::default();
    while let Some(k) = it.next() {
        let mut val = || it.next().ok_or(format!("{k} needs a value"));
        fn num<T: std::str::FromStr>(k: &str, v: String) -> Result<T, String> {
            v.parse().map_err(|_| format!("{k}: '{v}' is not a number"))
        }
        match k.as_str() {
            "--json" => a.json = true,
            "--full" => a.full = true,
            "--sweep" => a.sweep = true,
            "--seconds" => a.seconds = Some(num(&k, val()?)?),
            "--vblank" => a.vblank = Some(num(&k, val()?)?),
            "--exposure" => a.exposure = Some(num(&k, val()?)?),
            "--gain" => a.gain = Some(num(&k, val()?)?),
            "--strip-y" => a.strip_y = Some(num(&k, val()?)?),
            "--save" => a.save = Some(val()?),
            _ => return Err(format!("unknown option '{k}'")),
        }
    }
    Ok(a)
}

fn setup(a: &Args) -> io::Result<(camera::Nodes, u32)> {
    let height = if a.full {
        camera::SENSOR_H
    } else {
        camera::STRIP_H
    };
    let vblank = a.vblank.unwrap_or(if a.full { 110 } else { 54 });
    let nodes = camera::setup(height, vblank, a.exposure.unwrap_or(100))?;
    if !a.json {
        println!("{} ready: 1280x{height} on {}", nodes.sensor, nodes.video);
    }
    Ok((nodes, height))
}

fn capture(a: &Args) -> io::Result<bool> {
    let (nodes, height) = setup(a)?;
    let mut cap = camera::Capture::start(&nodes, height)?;
    if let Some(g) = a.gain {
        camera::set_control(&cap.sensor, camera::CID_GAIN, g)?;
    }
    if let (Some(y), false) = (a.strip_y, a.full) {
        cap.set_strip(y)?;
    }
    let mut img = vec![0u8; (camera::SENSOR_W * height) as usize];
    let (mut n, mut skipped, mut errors, mut moves) = (0u32, 0u32, 0u32, 0u32);
    let (mut first, mut last, mut max_gap) = (None, 0.0, 0.0f64);
    let seconds = a.seconds.unwrap_or(5.0);
    // Longest gap between frames in each slice of the run, for a graph.
    let mut gaps = vec![0.0f64; 120];
    loop {
        let Some(f) = cap.next_frame(&mut img, Duration::from_millis(1000))? else {
            eprintln!("no frame for 1 s");
            return Ok(false);
        };
        if first.is_some() {
            max_gap = max_gap.max(f.ts - last);
        }
        let t0 = *first.get_or_insert(f.ts);
        if f.ts > t0 {
            let i = ((f.ts - t0) / seconds * gaps.len() as f64) as usize;
            let i = i.min(gaps.len() - 1);
            gaps[i] = gaps[i].max(f.ts - last);
        }
        last = f.ts;
        n += 1;
        skipped += f.skipped;
        errors += f.error as u32;
        if f.ts - t0 >= seconds {
            break;
        }
        if a.sweep && !a.full && n.is_multiple_of(10) {
            cap.set_strip((moves as i32 % 5) * 125)?;
            moves += 1;
        }
    }
    let fps = (n - 1 + skipped) as f64 / (last - first.unwrap_or(last)).max(1e-9);
    let mean = img.iter().map(|&p| p as u64).sum::<u64>() as f64 / img.len() as f64;
    if a.json {
        let gaps: Vec<String> = gaps.iter().map(|g| format!("{:.3}", g * 1e3)).collect();
        println!(
            "{{\"frames\":{n},\"fps\":{fps:.2},\"skipped\":{skipped},\"damaged\":{errors},\
             \"max_gap_ms\":{:.3},\"moves\":{moves},\"mean\":{mean:.1},\"gaps_ms\":[{}]}}",
            max_gap * 1e3,
            gaps.join(",")
        );
        return Ok(errors == 0);
    }
    println!(
        "{n} frames, {fps:.2} fps, {skipped} skipped, {errors} damaged, longest gap {:.2} ms, \
         {moves} strip moves, last frame mean {mean:.0}/255",
        max_gap * 1e3
    );
    if let Some(p) = &a.save {
        let mut o = std::fs::File::create(p)?;
        write!(o, "P5\n{} {height}\n255\n", camera::SENSOR_W)?;
        o.write_all(&img)?;
    }
    Ok(errors == 0)
}

fn run_command(args: impl Iterator<Item = String>) -> ExitCode {
    let args: Vec<String> = args.collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{}", run::HELP);
        return ExitCode::SUCCESS;
    }
    let options = match run::Options::parse(args.into_iter()) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("lodestone: {e}\n\n{}", run::HELP);
            return ExitCode::from(2);
        }
    };
    match run::run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("lodestone: {e}");
            ExitCode::FAILURE
        }
    }
}

fn serve_command(args: impl Iterator<Item = String>) -> ExitCode {
    let args: Vec<String> = args.collect();
    let ours = args.iter().take_while(|a| *a != "--");
    if ours.into_iter().any(|a| a == "--help" || a == "-h") {
        print!("{}", serve::HELP);
        return ExitCode::SUCCESS;
    }
    match serve::run(args.into_iter()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("lodestone: {e}");
            ExitCode::FAILURE
        }
    }
}

fn check_config(folder: &std::path::Path) -> ExitCode {
    let files = match ConfigFolder::read(folder) {
        Ok(files) => files,
        Err(e) => {
            eprintln!("lodestone: {}: {e}", folder.display());
            return ExitCode::FAILURE;
        }
    };
    match ConfigFolder::parse(&files) {
        Ok(config) => {
            for note in config.missing() {
                println!("note: {note}");
            }
            let names: Vec<_> = config.cameras.keys().map(String::as_str).collect();
            println!("OK, {} cameras: {}", names.len(), names.join(", "));
            ExitCode::SUCCESS
        }
        Err(problems) => {
            for problem in problems {
                eprintln!("error: {problem}");
            }
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let mut it = std::env::args().skip(1);
    let cmd = it.next().unwrap_or_default();
    if cmd == "licenses" {
        // Not print!, which panics when a pager closes early
        let _ = io::stdout().write_all(lodestone::LICENSES.as_bytes());
        return ExitCode::SUCCESS;
    }
    if cmd == "run" {
        return run_command(it);
    }
    if cmd == "serve" {
        return serve_command(it);
    }
    if let "strip-timing" | "tag-recovery" | "field-of-view" | "calibrate-lens"
    | "calibrate-mount" = cmd.as_str()
    {
        let result = match cmd.as_str() {
            "strip-timing" => strip_test::run(it),
            "tag-recovery" => recovery_test::run(it),
            "calibrate-lens" => lens_calibration::run(it),
            "calibrate-mount" => mount_calibration::run(it),
            _ => fov_test::run(it),
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("lodestone: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if cmd == "check-config" {
        return match (it.next(), it.next()) {
            (Some(folder), None) => check_config(folder.as_ref()),
            _ => {
                eprintln!("usage: lodestone check-config FOLDER");
                ExitCode::from(2)
            }
        };
    }
    if let "recordings" | "report" | "events" = cmd.as_str() {
        return match record::report::run(&cmd, it) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("lodestone: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let args = match parse(it) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("lodestone: {e}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    let r = match cmd.as_str() {
        "doctor" => Ok(doctor::run(args.json)),
        "setup" => setup(&args).map(|_| true),
        "capture" => capture(&args),
        "version" | "--version" => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(true)
        }
        "" | "help" | "--help" | "-h" => {
            print!("{HELP}");
            Ok(true)
        }
        _ => {
            eprintln!("lodestone: unknown command '{cmd}'\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("lodestone: {e}");
            ExitCode::FAILURE
        }
    }
}
