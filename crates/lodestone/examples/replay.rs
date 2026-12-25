//! Print what the pipeline makes of recorded strips (see `strip_camera::read_strips`), with
//! made-up steady timing, so that runs can be compared exactly.
//!
//!     cargo run --release --example replay -- STRIPS [ROUNDS]
use lodestone::camera::SENSOR_W;
use lodestone::pipeline::{FrameTimes, Pipeline};
use lodestone::strip_camera::read_strips;
use lodestone_common::config::Config;
use lodestone_common::field::resolve_layout;
use lodestone_common::settings::SettingsStore;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let strips = read_strips(args.next().ok_or("which file?")?.as_ref())?;
    let rounds: usize = args.next().map_or(Ok(1), |n| n.parse())?;
    let store = SettingsStore::from_env();
    let settings = store.load();
    let cfg = Config::from_settings(&settings);
    let source = resolve_layout(&settings.field_layout, store.layout_dirs());
    let (layout, _) = source.ok_or("field layout not found")?.load()?;
    let period = cfg.frame_period_s;
    let mut p = Pipeline::new(cfg, &layout, settings.min_tag_px, false)?;
    for (k, (y, strip)) in strips
        .iter()
        .cycle()
        .take(strips.len() * rounds)
        .enumerate()
    {
        let ts = 100.0 + k as f64 * period;
        let times = FrameTimes {
            ts,
            capture: ts,
            capture_server: ts,
        };
        let found = p.solve(strip, SENSOR_W as usize, *y, times)?;
        p.finish(*y, times, found.as_ref());
        let (next, _) = p.next_strip(ts + 2.0 * period, ts + 2.0 * period);
        let ids: Vec<i32> = p.detections.iter().map(|d| d.id).collect();
        let gate = p.decision.map_or("", |d| d.as_str());
        print!(
            "{k} {ids:?} {} {gate} {} {next}",
            p.path.map_or("", |p| p.as_str()),
            p.tracker.state() as i32
        );
        if let Some(s) = found {
            let [a, b, c] = s.std_devs;
            let q = s.pose;
            print!(" {:.7} {:.7} {:.7} {a:.7} {b:.7} {c:.7}", q.x, q.y, q.theta);
        }
        println!();
    }
    Ok(())
}
