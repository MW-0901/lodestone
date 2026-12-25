//! `lodestone doctor`: is this device ready to run? Changes nothing.
use crate::camera::{self, sys};
use std::fs;
use std::path::Path;

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Ok,
    Warn,
    Bad,
}

struct Check {
    name: &'static str,
    level: Level,
    detail: String,
}

fn read(p: &str) -> Option<String> {
    fs::read_to_string(p)
        .ok()
        .map(|s| s.trim_end_matches(['\0', '\n']).to_string())
}

fn board() -> Check {
    let model = read("/proc/device-tree/model").unwrap_or_else(|| "unknown (not a Pi?)".into());
    let level = if model.contains("Compute Module 5") || model.contains("Raspberry Pi 5") {
        Level::Ok
    } else {
        Level::Bad
    };
    Check {
        name: "board",
        level,
        detail: model,
    }
}

fn driver() -> Check {
    let (level, detail) = if !Path::new("/sys/module/ov9282").exists() {
        (Level::Bad, "ov9282 driver not loaded".into())
    } else {
        // The stock driver out of the kernel tree has no "O" (out-of-tree) taint.
        let taint = read("/sys/module/ov9282/taint").unwrap_or_default();
        if taint.contains('O') {
            (Level::Ok, "Lodestone build loaded".into())
        } else {
            (
                Level::Bad,
                "the stock driver is loaded, not Lodestone's".into(),
            )
        }
    };
    Check {
        name: "driver",
        level,
        detail,
    }
}

fn sensor() -> Check {
    let r = camera::find().and_then(|(_, n)| {
        let sd = sys::open(&n.subdev, false)?;
        let strip = camera::get_control(&sd, camera::CID_STRIP_Y).is_ok();
        Ok((n, strip))
    });
    let (level, detail) = match r {
        Ok((n, true)) => (
            Level::Ok,
            format!("{} on {}, strip control present", n.sensor, n.video),
        ),
        Ok((n, false)) => (
            Level::Bad,
            format!("{} found, but no strip control: wrong driver", n.sensor),
        ),
        Err(e) => (Level::Bad, e.to_string()),
    };
    Check {
        name: "camera",
        level,
        detail,
    }
}

fn realtime() -> Check {
    let mut r = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: fills in one rlimit struct.
    unsafe { libc::getrlimit(libc::RLIMIT_RTPRIO, &mut r) };
    // SAFETY: no arguments, can't fail.
    let root = unsafe { libc::geteuid() } == 0;
    if root || r.rlim_cur >= 50 {
        Check {
            name: "real-time",
            level: Level::Ok,
            detail: "allowed".into(),
        }
    } else {
        Check {
            name: "real-time",
            level: Level::Warn,
            detail: format!(
                "not allowed (rtprio limit {}, need 50): expect dropped frames under load",
                r.rlim_cur
            ),
        }
    }
}

fn temperature() -> Check {
    match read("/sys/class/thermal/thermal_zone0/temp").and_then(|t| t.parse::<f64>().ok()) {
        Some(t) => {
            let c = t / 1000.0;
            // The Pi 5 starts throttling at 80 C (soft limit) and hard-limits at 85 C.
            let level = if c < 75.0 { Level::Ok } else { Level::Warn };
            Check {
                name: "temperature",
                level,
                detail: format!("{c:.0} C"),
            }
        }
        None => Check {
            name: "temperature",
            level: Level::Warn,
            detail: "can't read it".into(),
        },
    }
}

fn clock_speed() -> Check {
    let khz = read("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")
        .and_then(|s| s.parse::<u32>().ok());
    let (level, detail) = match khz {
        Some(k) if k > 2_400_000 => (
            Level::Warn,
            format!(
                "overclocked to {} MHz: this has caused wrong results and crashes",
                k / 1000
            ),
        ),
        Some(k) => (Level::Ok, format!("{} MHz", k / 1000)),
        None => (Level::Warn, "can't read it".into()),
    };
    Check {
        name: "CPU clock",
        level,
        detail,
    }
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => o.extend(['\\', c]),
            c if c < ' ' => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Prints the report; true if nothing is broken.
pub fn run(json: bool) -> bool {
    let checks = [
        board(),
        driver(),
        sensor(),
        realtime(),
        clock_speed(),
        temperature(),
    ];
    if json {
        let items: Vec<String> = checks
            .iter()
            .map(|c| {
                let l = ["ok", "warn", "bad"][c.level as usize];
                format!(
                    "{{\"name\":{},\"level\":\"{l}\",\"detail\":{}}}",
                    json_str(c.name),
                    json_str(&c.detail)
                )
            })
            .collect();
        println!("[{}]", items.join(","));
    } else {
        for c in &checks {
            let mark = ["ok  ", "warn", "BAD "][c.level as usize];
            println!("{mark}  {:<12} {}", c.name, c.detail);
        }
    }
    checks.iter().all(|c| c.level != Level::Bad)
}

#[cfg(test)]
mod tests {
    #[test]
    fn json_escapes() {
        assert_eq!(super::json_str("a\"b\\c\n"), "\"a\\\"b\\\\c\\u000a\"");
    }
}
