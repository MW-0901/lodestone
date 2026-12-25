//! Roughly checks the lens calibration, with nothing but a tag tilted by hand.
//!
//! A tag is square. Seen at an angle, its corners only fit a square for one focal length, so each
//! tilted view gives one. The distortion is taken from the calibration being checked. This tells
//! a wrong lens or calibration from a right one; it doesn't replace calibrating.

use std::error::Error;
use std::time::Duration;

use lodestone_common::config::Config;
use lodestone_napa::{Camera, Detector, GrayImage};
use nalgebra::Vector3;
use serde_json::json;

use crate::camera::{self, CID_GAIN, Capture, SENSOR_H, SENSOR_W};
use crate::run::Options;
use crate::system::mono;

const SECONDS: f64 = 25.0;
const VBLANK_ROWS: i32 = 110;
/// Closer to head-on, a view says almost nothing about the focal length.
const MIN_TILT_DEG: f64 = 25.0;
/// Views wanted for each direction of tilt: enough to stop early.
const VIEWS_EACH_WAY: usize = 60;
/// Fewer than this in one direction don't count.
const MIN_VIEWS: usize = 10;

/// What one tilted view says.
#[derive(Clone, Copy, Debug)]
struct View {
    /// The real focal length divided by the calibrated one.
    scale: f64,
    tilt_deg: f64,
    /// Which edge of the tag is nearer: left, right, top or bottom.
    way: usize,
}

/// From a tag's corners, in order around it, as undistorted rays through the calibrated lens.
fn view(c: [[f64; 2]; 4]) -> Option<View> {
    // The homography from a unit square to the corners. Its first two columns are the tag's axes.
    let [[x0, y0], [x1, y1], [x2, y2], [x3, y3]] = c;
    let (dx1, dy1, dx2, dy2) = (x1 - x2, y1 - y2, x3 - x2, y3 - y2);
    let (sx, sy) = (x0 - x1 + x2 - x3, y0 - y1 + y2 - y3);
    let det = dx1 * dy2 - dy1 * dx2;
    let g = (sx * dy2 - sy * dx2) / det;
    let h = (dx1 * sy - dy1 * sx) / det;
    let a = Vector3::new(x1 - x0 + g * x1, y1 - y0 + g * y1, g);
    let b = Vector3::new(x3 - x0 + h * x3, y3 - y0 + h * y3, h);

    // With the focal length `scale` times as long, x and y shrink by it. The axes must then be
    // equally long and at right angles: two equations, linear in u = 1 / scale^2.
    let (ab, aa_bb) = (
        a.xy().dot(&b.xy()),
        a.xy().norm_squared() - b.xy().norm_squared(),
    );
    let (zz, zz2) = (a.z * b.z, a.z * a.z - b.z * b.z);
    let u = -(ab * zz + aa_bb * zz2) / (ab * ab + aa_bb * aa_bb);
    if !(u.is_finite() && u > 0.0) {
        return None;
    }
    let k = u.sqrt();
    let normal = |k: f64| {
        let axis = |v: Vector3<f64>| Vector3::new(v.x * k, v.y * k, v.z);
        let n = axis(a).cross(&axis(b)).normalize();
        if n.z < 0.0 { -n } else { n }
    };
    let tilt_deg = |n: Vector3<f64>| n.z.min(1.0).acos().to_degrees();
    // Noise in a head-on view can look like a steep tilt through an absurd lens, so the tag
    // must look tilted through the calibrated one too.
    let tilt_deg = tilt_deg(normal(k)).min(tilt_deg(normal(1.0)));
    let normal = normal(k);
    let way = if normal.x.abs() > normal.y.abs() {
        usize::from(normal.x > 0.0)
    } else {
        2 + usize::from(normal.y > 0.0)
    };
    Some(View {
        scale: 1.0 / k,
        tilt_deg,
        way,
    })
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_unstable_by(f64::total_cmp);
    v[v.len() / 2]
}

/// The middle of each direction with enough views. Small errors, such as a bent tag, push
/// opposite tilts opposite ways, so each direction counts the same however many views it has.
fn each_way(views: &[View]) -> Vec<f64> {
    (0..4)
        .map(|way| views.iter().filter(move |v| v.way == way).map(|v| v.scale))
        .map(Iterator::collect::<Vec<_>>)
        .filter(|v| v.len() >= MIN_VIEWS)
        .map(median)
        .collect()
}

fn width_deg(focal_px: f64) -> f64 {
    2.0 * (f64::from(SENSOR_W) / 2.0 / focal_px).atan().to_degrees()
}

pub fn run(args: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let mut args: Vec<String> = args.collect();
    let before = args.len();
    args.retain(|a| a != "--json");
    let as_json = args.len() < before;
    let s = Options::parse(args.into_iter())?.settings;
    let cfg = Config::from_settings(&s);
    let lens = Camera::new([s.fx, s.fy], [s.cx, s.cy], &cfg.distortion)?;
    let mut detector = Detector::new(Default::default())?;

    let nodes = camera::setup(SENSOR_H, VBLANK_ROWS, s.exposure_lines as i32)?;
    let mut capture = Capture::start(&nodes, SENSOR_H)?;
    camera::set_control(&capture.sensor, CID_GAIN, s.analog_gain as i32)?;
    let (width, height) = (SENSOR_W as usize, SENSOR_H as usize);
    let mut image = vec![0; width * height];
    let (mut views, mut with_tag) = (Vec::new(), 0u32);
    let start = mono();
    while mono() - start < SECONDS {
        let frame = capture.next_frame(&mut image, Duration::from_secs(1))?;
        if frame
            .ok_or("The camera sent no picture for a second.")?
            .error
        {
            continue;
        }
        let tags = detector.detect(GrayImage::new(&image, width, height, width)?)?;
        with_tag += u32::from(!tags.is_empty());
        let seen = tags
            .iter()
            .filter_map(|t| view(t.corners.map(|c| lens.undistort(c))));
        views.extend(seen.filter(|v| v.tilt_deg >= MIN_TILT_DEG));
        if (0..4).all(|w| views.iter().filter(|v| v.way == w).count() >= VIEWS_EACH_WAY) {
            break;
        }
    }

    let ways = each_way(&views);
    let scale = (!ways.is_empty()).then(|| ways.iter().sum::<f64>() / ways.len() as f64);
    let calibrated = width_deg(s.fx);
    let measured = scale.map(|k| width_deg(s.fx * k));
    if as_json {
        println!(
            "{}",
            json!({"with_tag": with_tag, "views": views.len(), "ways": ways.len(),
                   "scale": scale, "measured_deg": measured, "calibrated_deg": calibrated,
                   "calibrated": s.intrinsics_calibrated})
        );
        return Ok(());
    }
    println!(
        "{with_tag} frames with a tag, {} tilted enough, in {} of 4 directions",
        views.len(),
        ways.len()
    );
    match (scale, measured) {
        (Some(k), Some(m)) => println!(
            "the camera sees about {m:.0} degrees across; {calibrated:.0} by its settings \
             (focal length {:+.1}%)",
            (k - 1.0) * 100.0
        ),
        _ => println!("not enough: tilt the tag further, about 45 degrees, each way"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nalgebra::Rotation3;

    /// A tag 1 m away, turned about x and y (degrees), seen by a lens whose focal length is
    /// `scale` times the calibrated one, with up to `noise` px of error on every corner.
    fn corners(turn: [f64; 2], scale: f64, noise: f64, random: &mut u64) -> [[f64; 2]; 4] {
        let r = Rotation3::from_euler_angles(turn[0].to_radians(), turn[1].to_radians(), 0.2);
        [[-1.0, 1.0], [1.0, 1.0], [1.0, -1.0], [-1.0, -1.0]].map(|[x, y]| {
            let p = r * Vector3::new(x * 0.08, y * 0.08, 0.0) + Vector3::new(0.1, -0.05, 1.0);
            [p.x, p.y].map(|v| {
                *random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                let error = (*random >> 33) as f64 / f64::from(1u32 << 30) - 1.0;
                v / p.z * scale + error * noise / 950.0
            })
        })
    }

    #[test]
    fn finds_the_focal_length() {
        let mut random = 1;
        for scale in [0.7, 1.0, 1.25] {
            for turn in [[40.0, 0.0], [-40.0, 5.0], [3.0, 50.0], [20.0, -35.0]] {
                let v = view(corners(turn, scale, 0.0, &mut random)).unwrap();
                assert!((v.scale - scale).abs() < 1e-9, "{turn:?} {v:?}");
                assert!(v.tilt_deg > 28.0 && v.tilt_deg < 55.0, "{turn:?} {v:?}");
            }
        }
    }

    #[test]
    fn averages_out_noise() {
        let mut random = 1;
        for scale in [0.8, 1.0, 1.2] {
            let mut views = Vec::new();
            for i in 0..240 {
                let tilt = 35.0 + f64::from(i % 20);
                let turn = [[tilt, 0.0], [-tilt, 0.0], [0.0, tilt], [0.0, -tilt]][i as usize % 4];
                views.extend(view(corners(turn, scale, 0.3, &mut random)));
            }
            let ways = each_way(&views);
            assert_eq!(ways.len(), 4);
            let mean = ways.iter().sum::<f64>() / 4.0;
            assert!((mean / scale - 1.0).abs() < 0.03, "{scale}: {ways:?}");
        }
    }

    #[test]
    fn head_on_views_do_not_count() {
        let mut random = 1;
        for _ in 0..100 {
            let v = view(corners([4.0, 3.0], 1.0, 0.0, &mut random)).unwrap();
            assert!(v.tilt_deg < MIN_TILT_DEG);
        }
        // Nor with noise, whatever lens would explain it
        for i in 0..2000 {
            let turn = [f64::from(i % 9) - 4.0, f64::from(i % 7) - 3.0];
            if let Some(v) = view(corners(turn, 1.0, 0.5, &mut random)) {
                assert!(v.tilt_deg < MIN_TILT_DEG, "{turn:?} {v:?}");
            }
        }
        assert!(each_way(&[]).is_empty());
        assert!((width_deg(951.747) - 67.8).abs() < 0.1);
    }
}
