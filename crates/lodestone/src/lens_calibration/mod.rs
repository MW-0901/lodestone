//! Calibrates the lens with a ChArUco board, held still at many spots and angles.
//!
//! The camera switches to its full image. First it works out what board it sees. Then a view is
//! kept once the board has been still for a moment, and if it differs enough from those kept
//! before, so whoever holds the board needs no free hand. Tilt is what tells the focal length from
//! the distance.
mod fit;
mod guide;

use crate::camera::{self, CID_GAIN, Capture, SENSOR_H, SENSOR_W};
use crate::charuco::{self, Board, Corner, Finder, Found};
use crate::run::Options;
use crate::system::{self, mono};
use fit::{Pose, VALUES, View};
use lodestone_common::config::ROW_TIME_S;
use lodestone_common::settings::Settings;
use serde_json::{Value, json};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const HELP: &str = "\
lodestone calibrate-lens: work out the lens from a ChArUco board

Works out what board it is once the whole board is in view. Then hold it still for a moment
at each spot, tilted 20 to 45 degrees in different directions, and cover the whole image.
Ctrl-C works out the result from the views so far. Doesn't change the settings.
  --settings-board     use the board in the settings
  --views N            stop after this many views (default 40, at least 12)
  --json               print progress and the result as JSON
  --pictures FOLDER    use saved 1280x800 pictures (.pgm, by name) instead of the camera,
                       with the board in the settings
";

/// Pictures for the page to show while calibrating go here.
pub const PICTURE: [&str; 2] = ["LODESTONE_LENS_PICTURE", "/tmp/lodestone-lens.jpg"];

const MIN_VIEWS: usize = 12;
const MIN_CORNERS: usize = 12;
const TIME_LIMIT_S: f64 = 900.0;
/// The board must not have moved for this long.
const STILL_S: f64 = 0.15;
/// What board it is has to be clear this many times in a row, over this long.
const SURE: usize = 5;
const SURE_S: f64 = 0.4;
/// Coverage is counted in this many cells.
const ACROSS: usize = 8;
const DOWN: usize = 5;
/// Rows after the full image. The exposure can be up to `EXPOSURE_MARGIN` rows short of a frame.
const VBLANK_ROWS: i64 = 110;
const EXPOSURE_MARGIN: i64 = 25;

/// Corners per cell, by row.
type Coverage = [[u32; ACROSS]; DOWN];

fn coverage(views: &[Vec<Corner>]) -> Coverage {
    let mut cells = Coverage::default();
    for c in views.iter().flatten() {
        let cell = |v: f64, size: u32, n: usize| {
            ((v / f64::from(size) * n as f64).max(0.0) as usize).min(n - 1)
        };
        cells[cell(c.at[1], SENSOR_H, DOWN)][cell(c.at[0], SENSOR_W, ACROSS)] += 1;
    }
    cells
}

/// The part of the cells that has corners, of all and of those along the edge.
fn covered(cells: &Coverage) -> [f64; 2] {
    let (mut all, mut edge, mut edges) = (0, 0, 0);
    for (y, row) in cells.iter().enumerate() {
        for (x, &n) in row.iter().enumerate() {
            let at_edge = x == 0 || y == 0 || x == ACROSS - 1 || y == DOWN - 1;
            all += u32::from(n > 0);
            edge += u32::from(n > 0 && at_edge);
            edges += u32::from(at_edge);
        }
    }
    [
        f64::from(all) / (ACROSS * DOWN) as f64,
        f64::from(edge) / f64::from(edges),
    ]
}

/// How far each corner that is in both views moved, in order of distance. None if the views
/// have too few in common.
fn moved(a: &[Corner], b: &[Corner], common: f64) -> Option<Vec<f64>> {
    let other = |c: &Corner| {
        let i = b.binary_search_by_key(&c.id, |c| c.id).ok()?;
        Some((c.at[0] - b[i].at[0]).hypot(c.at[1] - b[i].at[1]))
    };
    let mut d: Vec<f64> = a.iter().filter_map(other).collect();
    d.sort_unstable_by(f64::total_cmp);
    let enough = !d.is_empty() && d.len() as f64 >= common * a.len().min(b.len()) as f64;
    enough.then_some(d)
}

fn is_still(a: &[Corner], b: &[Corner]) -> bool {
    moved(a, b, 0.8).is_some_and(|d| d[d.len() / 2] <= 0.5 && d[d.len() - 1] <= 1.5)
}

fn is_new(view: &[Corner], kept: &[Vec<Corner>]) -> bool {
    kept.iter()
        .all(|k| moved(view, k, 0.5).is_none_or(|d| d[d.len() / 2] >= 30.0))
}

/// What a picture led to.
struct Look {
    found: Vec<Corner>,
    /// For the person holding the board.
    message: String,
    /// The view was kept.
    kept: bool,
}

struct Session {
    /// None until it's clear what board it is.
    finder: Option<Finder>,
    settings: Settings,
    /// What board it was in the last pictures, and since when.
    guesses: Option<(f64, usize, Found)>,
    /// Good enough to tell tilt: the settings' at first, then fitted to the views so far.
    lens: [f64; VALUES],
    views: Vec<Vec<Corner>>,
    poses: Vec<Option<Pose>>,
    /// Where the board was, and since when.
    resting: Option<(f64, Vec<Corner>)>,
}

impl Session {
    fn new(s: &Settings, detect: bool) -> Result<Self, String> {
        let finder = match detect {
            true => None,
            false => Some(Finder::new(Board::from_settings(s)?, MIN_CORNERS)),
        };
        Ok(Self {
            finder,
            settings: s.clone(),
            guesses: None,
            lens: [
                s.fx, s.fy, s.cx, s.cy, s.dist_k1, s.dist_k2, s.dist_p1, s.dist_p2, s.dist_k3,
            ],
            views: Vec::new(),
            poses: Vec::new(),
            resting: None,
        })
    }

    fn board(&self) -> Option<&Board> {
        self.finder.as_ref().map(Finder::board)
    }

    fn view(&self, corners: &[Corner]) -> View {
        let place = |c: &Corner| self.board().map(|b| b.corner_mm(c.id));
        View {
            board: corners.iter().filter_map(place).collect(),
            seen: corners.iter().map(|c| c.at).collect(),
        }
    }

    /// Each view's tilt.
    fn tilts(&self) -> impl Iterator<Item = f64> {
        let tilt = |p: &Option<Pose>| p.map_or(0.0, |p| p.tilt_deg());
        self.poses.iter().map(tilt)
    }

    /// Tries to tell what board is in a picture.
    fn detect(&mut self, image: &[u8], t: f64) -> Result<String, String> {
        let show = "show the whole board, facing the camera";
        let Some(now) = charuco::detect(image, SENSOR_W as usize) else {
            self.guesses = None;
            return Ok(show.into());
        };
        let (since, times) = match self.guesses {
            Some((since, times, before)) if before.agrees(&now) => (since, times + 1),
            _ => (t, 1),
        };
        self.guesses = Some((since, times, now));
        if times < SURE || t - since < SURE_S {
            return Ok(show.into());
        }
        let mut board = the_board(&now, &self.settings)?;
        board.legacy = now.legacy;
        let message = format!("found your board: {}", describe(&board));
        self.finder = Some(Finder::sure(board, MIN_CORNERS));
        Ok(message)
    }

    /// Looks at a picture taken at time `t`.
    fn look(&mut self, image: &[u8], t: f64) -> Result<Look, String> {
        let look = |found, message: &str, kept| Look {
            found,
            message: message.into(),
            kept,
        };
        let Some(finder) = &mut self.finder else {
            return Ok(look(Vec::new(), &self.detect(image, t)?, false));
        };
        let found = finder.find(image, SENSOR_W as usize);
        if found.is_empty() {
            self.resting = None;
            return Ok(look(found, "no board", false));
        }
        let since = match &self.resting {
            Some((since, at)) if is_still(&found, at) => *since,
            _ => {
                self.resting = Some((t, found.clone()));
                t
            }
        };
        if t - since < STILL_S {
            return Ok(look(found, "hold still", false));
        }
        if !is_new(&found, &self.views) {
            return Ok(look(found, "move to a new spot", false));
        }
        self.views.push(found.clone());
        let kept = self.views.len();
        if kept >= 8 && kept.is_multiple_of(4) {
            let views: Vec<View> = self.views.iter().map(|v| self.view(v)).collect();
            if let Some(f) = fit::fit(&views, self.lens, false) {
                self.lens = f.lens;
                self.poses = f.poses.into_iter().map(Some).collect();
                self.poses.pop();
            }
        }
        let pose = fit::pose(&self.view(&found), &self.lens);
        self.poses.push(pose);
        Ok(look(found, &format!("got view {kept}"), true))
    }

    fn progress(&self, target: usize, message: &str) -> Value {
        let cells = coverage(&self.views);
        let next = self
            .board()
            .map(|_| guide::next(&self.views, &self.poses).text());
        json!({
            "views": self.views.len(), "target": target, "coverage": cells,
            "coverage_frac": covered(&cells)[0],
            "tilted": self.tilts().filter(|&t| t >= 15.0).count(), "msg": message,
            "next": next, "board": self.board().map(describe),
        })
    }

    fn result(&self) -> Value {
        let n = self.views.len();
        if n < MIN_VIEWS {
            let error = format!("only {n} views captured; need at least {MIN_VIEWS}");
            return json!({"ok": false, "error": error, "views": n});
        }
        let cells = coverage(&self.views);
        let [all_covered, edge_covered] = covered(&cells);
        // Without corners near the edge, k3 runs wild there. Leaving it out has a price too, if
        // the lens has strong distortion.
        let with_k3 = edge_covered >= 0.5;
        let mut views: Vec<View> = self.views.iter().map(|v| self.view(v)).collect();
        // From an ordinary lens, not from the settings', which may be far off
        let middle = |size: u32| f64::from(size - 1) / 2.0;
        let mut start = [0.0; VALUES];
        let usual = Settings::default();
        start[..4].copy_from_slice(&[usual.fx, usual.fy, middle(SENSOR_W), middle(SENSOR_H)]);
        let Some(mut f) = fit::fit(&views, start, with_k3) else {
            let error = "the views don't fit together; check the board's size in the settings";
            return json!({"ok": false, "error": error, "views": n});
        };
        // Leave out views that stand out: the board moved, or was bent
        let mut sorted = f.view_rms.clone();
        sorted.sort_unstable_by(f64::total_cmp);
        let limit = (3.0 * sorted[n / 2]).max(1.0);
        let good: Vec<View> = (views.iter().zip(&f.view_rms))
            .filter(|(_, e)| **e <= limit)
            .map(|(v, _)| v.clone())
            .collect();
        if good.len() < n
            && good.len() >= 8
            && let Some(again) = fit::fit(&good, start, with_k3)
        {
            (f, views) = (again, good);
        }
        let [fx, fy, cx, cy, k1, k2, p1, p2, k3] = f.lens;
        let tilted = f.poses.iter().filter(|p| p.tilt_deg() >= 15.0).count();
        let mut r = json!({
            "ok": true, "fx": fx, "fy": fy, "cx": cx, "cy": cy,
            "k1": k1, "k2": k2, "p1": p1, "p2": p2, "k3": k3, "rms": f.rms,
            "views": views.len(), "dropped": n - views.len(), "k3_fitted": with_k3,
            "std": {"fx": f.std[0], "fy": f.std[1], "cx": f.std[2], "cy": f.std[3]},
            "coverage": cells, "coverage_frac": all_covered, "border_frac": edge_covered,
            "tilted_views": tilted, "board": self.board().map(as_settings),
            "hfov_deg": 2.0 * (f64::from(SENSOR_W) / 2.0 / fx).atan().to_degrees(),
        });
        let mut warnings = Vec::new();
        let mut warn = |yes: bool, what: String| {
            if yes {
                warnings.push(what);
            }
        };
        let percent = |v: f64| (v * 100.0).round();
        warn(
            f.rms > 0.6,
            format!(
                "the corners are off by {:.2} px on average (expect less than 0.5): the board may \
                 not be flat, its size may be wrong, or it moved",
                f.rms
            ),
        );
        warn(
            all_covered < 0.7,
            format!(
                "only {}% of the image was covered; move the board into the empty areas, corners \
                 especially",
                percent(all_covered)
            ),
        );
        warn(
            !with_k3,
            format!(
                "only {}% of the image's edge was covered, so k3 was held at 0; with a wide lens \
                 that skews the other values. Add views with the board at the edges and corners",
                percent(edge_covered)
            ),
        );
        warn(
            tilted < 6,
            format!(
                "only {tilted} views were tilted 15 degrees or more; tilt the board more, which \
                 is what fixes the focal length"
            ),
        );
        warn(
            f.std[0] > 0.005 * fx,
            format!(
                "the focal length is uncertain (±{:.1} px); add more tilted views",
                f.std[0]
            ),
        );
        warn(
            (fx - fy).abs() > 0.02 * fx,
            "fx and fy differ by more than 2%, but this camera has square pixels: a bad fit".into(),
        );
        warn(
            (cx - middle(SENSOR_W)).abs() > 80.0 || (cy - middle(SENSOR_H)).abs() > 80.0,
            "the principal point is more than 80 px from the image's center; check the fit".into(),
        );
        r["warnings"] = warnings.into();
        r
    }
}

/// The board that was found, with the square's size from the settings, since pictures can't tell
/// it. It makes no difference to the lens.
fn the_board(f: &Found, s: &Settings) -> Result<Board, String> {
    let markers = f.cols * f.rows / 2;
    let prefix = format!("DICT_{0}X{0}_", f.cells);
    let same = s.charuco_dict.strip_prefix(&prefix);
    let same = same.and_then(|size| size.parse::<usize>().ok());
    // The smaller sets are the first part of the bigger ones, so any that's big enough will do
    let size = same.filter(|&size| size >= markers).or_else(|| {
        let sizes = [50, 100, 250, 1000];
        sizes.into_iter().find(|&size| size >= markers)
    });
    let size = size.ok_or("the board has too many markers")?;
    let square = s.charuco_square_mm;
    let known = s.charuco_marker_mm / square;
    let marker = match (known - f.marker).abs() < 0.04 {
        true => s.charuco_marker_mm,
        false => (f.marker * square * 10.0).round() / 10.0,
    };
    Board::new(f.cols, f.rows, square, marker, &format!("{prefix}{size}"))
}

fn describe(b: &Board) -> String {
    let (cols, rows, cells) = (b.cols, b.rows, b.cells);
    let older = if b.legacy { ", older layout" } else { "" };
    format!("{cols}x{rows} squares, {cells}x{cells} markers{older}")
}

/// For the page to put in the settings.
fn as_settings(b: &Board) -> Value {
    json!({
        "charuco_cols": b.cols, "charuco_rows": b.rows, "charuco_square_mm": b.square_mm,
        "charuco_marker_mm": b.marker_mm, "charuco_dict": b.dict,
    })
}

/// The picture for the page, with the covered cells and the corners marked, and a frame around
/// where the board should go next.
fn save_picture(
    image: &[u8],
    found: &[Corner],
    views: &[Vec<Corner>],
    next: Option<[usize; 4]>,
) -> Result<(), Box<dyn Error>> {
    let (w, h) = (SENSOR_W as usize, SENSOR_H as usize);
    let cells = coverage(views);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for (i, &v) in image.iter().enumerate() {
        let (x, y) = (i % w, i / w);
        if cells[y * DOWN / h][x * ACROSS / w] > 0 {
            let mix = |to: u16| ((u16::from(v) * 3 + to) / 4) as u8;
            rgb.extend([mix(110), mix(160), mix(90)]);
        } else {
            rgb.extend([v; 3]);
        }
    }
    for c in found {
        let (cx, cy) = (c.at[0].round() as i64, c.at[1].round() as i64);
        for (dx, dy) in (-4..=4).flat_map(|dy| (-4..=4).map(move |dx| (dx, dy))) {
            let (x, y) = (cx + dx, cy + dy);
            if dx * dx + dy * dy <= 17 && (0..w as i64).contains(&x) && (0..h as i64).contains(&y) {
                let i = (y as usize * w + x as usize) * 3;
                rgb[i..i + 3].copy_from_slice(&[242, 197, 74]);
            }
        }
    }
    if let Some([left, top, right, bottom]) = next {
        for y in top..bottom {
            for x in left..right {
                let edge = (x - left)
                    .min(right - 1 - x)
                    .min(y - top)
                    .min(bottom - 1 - y);
                if edge < 6 {
                    rgb[(y * w + x) * 3..][..3].copy_from_slice(&[242, 197, 74]);
                }
            }
        }
    }
    let mut jpeg = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut jpeg, 75);
    encoder.encode(&rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)?;
    let path = picture_path();
    let new = path.with_extension("new");
    std::fs::write(&new, jpeg)?;
    std::fs::rename(new, path)?;
    Ok(())
}

pub fn picture_path() -> PathBuf {
    std::env::var_os(PICTURE[0]).map_or_else(|| PICTURE[1].into(), PathBuf::from)
}

enum Source {
    Camera(Box<Capture>),
    /// The files left, last first.
    Pictures(Vec<PathBuf>),
}

impl Source {
    fn camera(s: &Settings) -> Result<Self, Box<dyn Error>> {
        let exposure = match s.calib_exposure_lines {
            0 => s.exposure_lines,
            n => n,
        };
        let vblank = VBLANK_ROWS.max(exposure + EXPOSURE_MARGIN - i64::from(SENSOR_H));
        let nodes = camera::setup(SENSOR_H, vblank as i32, exposure as i32)?;
        let capture = Capture::start(&nodes, SENSOR_H)?;
        camera::set_control(&capture.sensor, CID_GAIN, s.analog_gain as i32)?;
        eprintln!(
            "lodestone: full image, exposure {:.1} ms",
            exposure as f64 * ROW_TIME_S * 1e3
        );
        Ok(Self::Camera(Box::new(capture)))
    }

    fn pictures(folder: &Path) -> Result<Self, Box<dyn Error>> {
        let files = std::fs::read_dir(folder)?.flatten().map(|f| f.path());
        let mut files: Vec<_> = files
            .filter(|p| p.extension().is_some_and(|e| e == "pgm"))
            .collect();
        files.sort_unstable();
        files.reverse();
        Ok(Self::Pictures(files))
    }

    /// The next picture. False when there are no more.
    fn next(&mut self, image: &mut [u8]) -> Result<bool, Box<dyn Error>> {
        match self {
            Self::Camera(c) => {
                for _ in 0..20 {
                    let frame = c.next_frame(image, Duration::from_secs(1))?;
                    if system::stop_signal().is_some() {
                        return Ok(true);
                    }
                    if !frame
                        .ok_or("The camera sent no picture for a second.")?
                        .error
                    {
                        return Ok(true);
                    }
                }
                Err("The camera only sends damaged pictures.".into())
            }
            Self::Pictures(files) => {
                let Some(path) = files.pop() else {
                    return Ok(false);
                };
                let file = std::fs::read(&path)?;
                let header = format!("P5\n{SENSOR_W} {SENSOR_H}\n255\n");
                let pixels = file.strip_prefix(header.as_bytes());
                let pixels = pixels.filter(|p| p.len() == image.len());
                let wrong = || format!("{} isn't a 1280x800 PGM", path.display());
                image.copy_from_slice(pixels.ok_or_else(wrong)?);
                Ok(true)
            }
        }
    }
}

pub fn run(args: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let (mut rest, mut as_json, mut target, mut folder) = (Vec::new(), false, 40, None);
    let mut detect = true;
    let mut args = args;
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--json" => as_json = true,
            "--settings-board" => detect = false,
            "--views" => target = value()?.parse::<usize>()?.clamp(MIN_VIEWS, 80),
            "--pictures" => folder = Some(PathBuf::from(value()?)),
            _ => rest.push(a),
        }
    }
    let s = Options::parse(rest.into_iter())?.settings;
    let mut session = Session::new(&s, detect && folder.is_none())?;
    system::catch_stop_signals();
    let mut source = match &folder {
        Some(f) => Source::pictures(f)?,
        None => Source::camera(&s)?,
    };
    let mut image = vec![0; (SENSOR_W * SENSOR_H) as usize];
    let (start, mut next_report) = (mono(), 0.0);
    let mut saved_time = 0.0;
    while session.views.len() < target
        && system::stop_signal().is_none()
        && mono() - start < TIME_LIMIT_S
        && source.next(&mut image)?
    {
        // Saved pictures count as held still
        let unknown = session.finder.is_none();
        let look = match folder {
            None => session.look(&image, mono())?,
            Some(_) => {
                saved_time += 1.0;
                session.look(&image, saved_time)?;
                session.look(&image, saved_time + 2.0 * STILL_S)?
            }
        };
        if look.kept {
            let tilt = session.tilts().last().unwrap_or(0.0);
            let n = look.found.len();
            println!("{}: {n} corners, tilt {tilt:.0}°", look.message);
        } else if unknown && session.finder.is_some() {
            println!("{}", look.message);
        }
        let now = mono();
        if as_json && (look.kept || now >= next_report) {
            next_report = now + 0.25;
            println!("PROGRESS {}", session.progress(target, &look.message));
            let next = session.board();
            let next = next.map(|_| guide::next(&session.views, &session.poses).area());
            save_picture(&image, &look.found, &session.views, next)?;
        }
    }
    drop(source);
    if system::stop_signal() == Some("SIGTERM") {
        return Err("canceled; no calibration computed".into());
    }
    println!("computing from {} views ...", session.views.len());
    let r = session.result();
    if as_json {
        println!("{r}");
    } else if r["ok"] == true {
        for (name, digits) in [
            ("fx", 2),
            ("fy", 2),
            ("cx", 2),
            ("cy", 2),
            ("k1", 5),
            ("k2", 5),
            ("p1", 6),
            ("p2", 6),
            ("k3", 5),
            ("rms", 3),
            ("hfov_deg", 1),
        ] {
            println!(
                "  {name:8} {:.digits$}",
                r[name].as_f64().unwrap_or(f64::NAN)
            );
        }
    }
    for w in r["warnings"].as_array().into_iter().flatten() {
        println!("warning: {}", w.as_str().unwrap_or_default());
    }
    match r["error"].as_str() {
        Some(e) => Err(e.into()),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::charuco::render::Renderer;
    use lodestone_napa::Camera;
    use nalgebra::Vector3;

    #[test]
    fn recovers_the_lens() {
        let s = Settings::default();
        let board = Board::from_settings(&s).unwrap();
        let truth = [
            800.0, 802.0, 652.0, 391.0, -0.3, 0.1, 0.0004, -0.0003, -0.015,
        ];
        let lens = Camera::new([truth[0], truth[1]], [truth[2], truth[3]], &truth[4..]).unwrap();
        let mut renderer = Renderer::new(&board, &lens);
        let mut session = Session::new(&s, true).unwrap();
        // Face on until it knows the board
        let whole = renderer.picture([0.0, 0.0, 3.0], Vector3::new(0.0, 0.0, 420.0));
        for i in 0..5 {
            assert!(session.finder.is_none());
            session.look(&whole, f64::from(i) / 8.0).unwrap();
        }
        assert_eq!(
            describe(session.board().unwrap()),
            "11x8 squares, 5x5 markers"
        );
        assert_eq!(
            as_settings(session.board().unwrap())["charuco_marker_mm"],
            18.0
        );
        let mut t = 1.0;
        let mut kept = 0;
        for i in 0..15 {
            // Five spots across and three down, each tilted another way
            let (x, y) = (f64::from(i % 5 - 2), f64::from(i / 5 - 1));
            let way = f64::from(i) * 2.4;
            let turn = [35.0 * way.sin(), 35.0 * way.cos(), 8.0 * way.sin()];
            let far = 420.0;
            let image = renderer.picture(turn, Vector3::new(x * 95.0, y * 85.0, far));
            assert!(!session.look(&image, t).unwrap().kept, "just arrived");
            kept += u32::from(session.look(&image, t + 0.2).unwrap().kept);
            if i == 0 {
                let again = session.look(&image, t + 0.4).unwrap();
                assert!(!again.kept, "{}", again.message);
            }
            t += 1.0;
        }
        assert!(kept >= 13, "{kept}");
        let r = session.result();
        assert_eq!(
            (&r["ok"], &r["k3_fitted"]),
            (&json!(true), &json!(true)),
            "{r}"
        );
        for (name, truth, limit) in [
            ("fx", 800.0, 1.0),
            ("fy", 802.0, 1.0),
            ("cx", 652.0, 2.5),
            ("cy", 391.0, 2.5),
            ("k1", -0.3, 0.01),
        ] {
            let got = r[name].as_f64().unwrap();
            assert!((got - truth).abs() < limit, "{name} {got}: {r}");
        }
        assert!(r["rms"].as_f64().unwrap() < 0.2, "{r}");
    }

    #[test]
    fn too_few_views_give_no_lens() {
        let mut session = Session::new(&Settings::default(), false).unwrap();
        let gray = vec![90; (SENSOR_W * SENSOR_H) as usize];
        assert_eq!(session.look(&gray, 0.0).unwrap().message, "no board");
        assert_eq!(session.result()["ok"], false);
    }
}
