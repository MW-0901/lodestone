//! ChArUco boards: a chessboard with a numbered marker in each white square, so that every
//! corner can be told apart even if only part of the board is in view. The same boards as
//! OpenCV's, whose marker codes are in `markers.bin`.
mod detect;
mod find;

pub use detect::{Found, detect};
pub use find::{Corner, Finder};

use lodestone_common::settings::Settings;

/// 1000 codes each of 4x4, 5x5 and 6x6 cells, as little-endian u64s, white = 1, the first cell in
/// the highest bit. From OpenCV 5.0.0 (Apache-2.0, see crates/napa/licenses/opencv). Its smaller sets are the first of these.
static MARKERS: &[u8] = include_bytes!("markers.bin");
const SET: usize = 1000;

#[derive(Clone, Debug)]
pub struct Board {
    /// Squares.
    pub cols: usize,
    pub rows: usize,
    pub square_mm: f64,
    pub marker_mm: f64,
    /// Cells along a marker's side, without its black border.
    pub cells: usize,
    /// OpenCV's name for the set of markers.
    pub dict: String,
    /// Wrong cells that can be corrected.
    pub fixes: u32,
    codes: Vec<u64>,
    /// Boards with an even number of rows, made before OpenCV 4.6: they start with a white
    /// square.
    pub legacy: bool,
}

impl Board {
    pub fn from_settings(s: &Settings) -> Result<Self, String> {
        let (cols, rows) = (s.charuco_cols as usize, s.charuco_rows as usize);
        let sizes = (s.charuco_square_mm, s.charuco_marker_mm);
        Self::new(cols, rows, sizes.0, sizes.1, &s.charuco_dict)
    }

    /// `name` is OpenCV's for the set of markers, such as DICT_5X5_250.
    pub fn new(
        cols: usize,
        rows: usize,
        square_mm: f64,
        marker_mm: f64,
        name: &str,
    ) -> Result<Self, String> {
        let unknown = || format!("unknown marker dictionary {name}");
        let (cells, size) = name
            .strip_prefix("DICT_")
            .and_then(|n| n.split_once('_'))
            .ok_or_else(unknown)?;
        // As in OpenCV
        let (cells, fixes) = match (cells, size) {
            ("4X4", "1000") => (4, 0),
            ("4X4", _) => (4, 1),
            ("5X5", "50" | "100") => (5, 3),
            ("5X5", _) => (5, 2),
            ("6X6", "50") => (6, 6),
            ("6X6", "1000") => (6, 4),
            ("6X6", _) => (6, 5),
            _ => return Err(unknown()),
        };
        let size: usize = size.parse().map_err(|_| unknown())?;
        let markers = cols * rows / 2;
        if markers > size {
            return Err(format!(
                "a {cols}x{rows} board needs {markers} markers, but {name} only has {size}"
            ));
        }
        if marker_mm >= square_mm {
            return Err("the markers must be smaller than the squares".into());
        }
        let (codes, _) = MARKERS[(cells - 4) * SET * 8..][..markers * 8].as_chunks();
        Ok(Self {
            cols,
            rows,
            square_mm,
            marker_mm,
            cells,
            dict: name.into(),
            fixes,
            codes: codes.iter().map(|c| u64::from_le_bytes(*c)).collect(),
            legacy: false,
        })
    }

    /// The same board in the older layout, if that's any different.
    pub fn older(&self) -> Option<Self> {
        self.rows.is_multiple_of(2).then(|| Self {
            legacy: true,
            ..self.clone()
        })
    }

    fn is_white(&self, col: usize, row: usize) -> bool {
        (col + row) % 2 == usize::from(!self.legacy)
    }

    /// Column and row of each marker's square, by number.
    fn marker_squares(&self) -> Vec<[usize; 2]> {
        let all = (0..self.rows).flat_map(|r| (0..self.cols).map(move |c| [c, r]));
        all.filter(|&[c, r]| self.is_white(c, r)).collect()
    }

    /// Inner corners across. They are numbered row by row.
    fn corners_across(&self) -> usize {
        self.cols - 1
    }

    /// Where a corner is on the board, in mm.
    pub fn corner_mm(&self, id: usize) -> [f64; 2] {
        let across = self.corners_across();
        [id % across + 1, id / across + 1].map(|n| n as f64 * self.square_mm)
    }

    /// Whether a point is black. In squares from the board's top left corner.
    fn is_black(&self, x: f64, y: f64) -> bool {
        if x < 0.0 || y < 0.0 || x >= self.cols as f64 || y >= self.rows as f64 {
            return false;
        }
        let (col, row) = (x as usize, y as usize);
        if !self.is_white(col, row) {
            return true;
        }
        let n = self.cells + 2;
        let size = self.marker_mm / self.square_mm;
        let cell = |v: f64| ((v.fract() - 0.5) / size + 0.5) * n as f64;
        let (cx, cy) = (cell(x), cell(y));
        if cx < 0.0 || cy < 0.0 || cx >= n as f64 || cy >= n as f64 {
            return false;
        }
        let (cx, cy) = (cx as usize, cy as usize);
        if cx == 0 || cy == 0 || cx == n - 1 || cy == n - 1 {
            return true;
        }
        let id = (row * self.cols + col) / 2;
        let bit = (cy - 1) * self.cells + cx - 1;
        self.codes[id] >> (self.cells * self.cells - 1 - bit) & 1 == 0
    }

    /// The board to print at a scale, with a white margin: width, height and gray pixels.
    pub fn draw(&self, px_per_mm: f64, margin_mm: f64) -> (u32, u32, Vec<u8>) {
        let side = |squares: usize| {
            ((squares as f64 * self.square_mm + 2.0 * margin_mm) * px_per_mm).round() as usize
        };
        let (width, height) = (side(self.cols), side(self.rows));
        let at = |px: usize| ((px as f64 + 0.5) / px_per_mm - margin_mm) / self.square_mm;
        let mut out = Vec::with_capacity(width * height);
        for y in 0..height {
            out.extend((0..width).map(|x| if self.is_black(at(x), at(y)) { 0 } else { 255 }));
        }
        (width as u32, height as u32, out)
    }

    /// For the page: a PNG that prints at its real size.
    pub fn png(&self) -> Result<Vec<u8>, png::EncodingError> {
        let px_per_mm = 10; // 254 dpi
        let (width, height, pixels) = self.draw(f64::from(px_per_mm), 5.0);
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_pixel_dims(Some(png::PixelDimensions {
            xppu: px_per_mm * 1000,
            yppu: px_per_mm * 1000,
            unit: png::Unit::Meter,
        }));
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&pixels)?;
        writer.finish()?;
        Ok(out)
    }
}

/// Boards seen through a known lens, for the tests.
#[cfg(test)]
pub(crate) mod render {
    use super::*;
    use crate::camera::{SENSOR_H, SENSOR_W};
    use lodestone_napa::Camera;
    use nalgebra::{Matrix3, Rotation3, Vector3};

    pub struct Renderer {
        board: Board,
        rays: Vec<Vector3<f64>>,
        noise: u32,
    }

    const SUB: [f64; 2] = [-0.25, 0.25];

    impl Renderer {
        pub fn new(board: &Board, lens: &Camera) -> Self {
            // The lens model run backwards, to a millionth of a pixel
            let ray = |u: f64, v: f64| {
                let mut aim = [u, v];
                let mut r = [0.0; 2];
                for _ in 0..12 {
                    r = lens.undistort(aim);
                    let p = lens.project(&Vector3::new(r[0], r[1], 1.0));
                    let off = [u - p.x, v - p.y];
                    if off[0].abs().max(off[1].abs()) < 1e-6 {
                        break;
                    }
                    aim = [aim[0] + off[0], aim[1] + off[1]];
                }
                Vector3::new(r[0], r[1], 1.0)
            };
            let mut rays = Vec::new();
            for y in 0..SENSOR_H {
                for x in 0..SENSOR_W {
                    for dy in SUB {
                        for dx in SUB {
                            rays.push(ray(f64::from(x) + dx, f64::from(y) + dy));
                        }
                    }
                }
            }
            Self {
                board: board.clone(),
                rays,
                noise: 1,
            }
        }

        /// The board turned by (x, y, z) degrees, its middle at `at` in mm.
        pub fn picture(&mut self, turn: [f64; 3], at: Vector3<f64>) -> Vec<u8> {
            let [a, b, c] = turn.map(f64::to_radians);
            let r: Matrix3<f64> = (Rotation3::from_axis_angle(&Vector3::x_axis(), a)
                * Rotation3::from_axis_angle(&Vector3::y_axis(), b)
                * Rotation3::from_axis_angle(&Vector3::z_axis(), c))
            .into_inner();
            let b = &self.board;
            let middle = Vector3::new(b.cols as f64, b.rows as f64, 0.0) * b.square_mm / 2.0;
            let corner = at - r * middle;
            let normal = r.column(2).into_owned();
            let back = r.transpose();
            let light = |ray: &Vector3<f64>| {
                let far = normal.dot(&corner) / normal.dot(ray);
                let p = back * (ray * far - corner) / b.square_mm;
                let margin = 0.3;
                let on = p.x > -margin
                    && p.y > -margin
                    && p.x < b.cols as f64 + margin
                    && p.y < b.rows as f64 + margin;
                match on {
                    false => 95.0,
                    true if b.is_black(p.x, p.y) => 30.0,
                    true => 210.0,
                }
            };
            let mut out = Vec::with_capacity(self.rays.len() / 4);
            for four in self.rays.as_chunks::<4>().0 {
                let mean = four.iter().map(light).sum::<f64>() / 4.0;
                // xorshift: -3 to 3 gray levels
                self.noise ^= self.noise << 13;
                self.noise ^= self.noise >> 17;
                self.noise ^= self.noise << 5;
                out.push((mean + f64::from(self.noise % 7) - 3.0) as u8);
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boards_come_from_the_settings() {
        let mut s = Settings::default();
        let b = Board::from_settings(&s).unwrap();
        assert_eq!((b.codes.len(), b.marker_squares()[5]), (44, [0, 1]));
        assert_eq!(b.older().unwrap().marker_squares()[..2], [[0, 0], [2, 0]]);
        assert_eq!(b.corner_mm(11), [48.0, 48.0]);
        s.charuco_rows = 9;
        assert!(Board::from_settings(&s).unwrap().older().is_none());
        s.charuco_dict = "DICT_4X4_50".into();
        (s.charuco_cols, s.charuco_rows) = (12, 9);
        assert!(Board::from_settings(&s).unwrap_err().contains("54 markers"));
        (s.charuco_cols, s.charuco_marker_mm) = (5, 24.0);
        assert!(Board::from_settings(&s).unwrap_err().contains("smaller"));
    }
}
