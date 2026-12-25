//! Finds a board's corners in a picture: dark shapes that are markers, then the chessboard
//! corners next to them, then each corner's exact spot.
// `!(a >= b)` also refuses NaN, which `a < b` would let through.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use super::Board;
use nalgebra::{Matrix2, SMatrix, SVector, Vector2};

type Point = Vector2<f64>;

/// A chessboard corner. `id` is its number on the board.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Corner {
    pub id: usize,
    pub at: [f64; 2],
}

/// Dark means this much darker than the surroundings.
const DARKER: i64 = 7;
/// Sizes of those surroundings: small markers need a small one, and the other way around.
const AROUND: [usize; 3] = [4, 12, 40];
const MIN_SIDE: usize = 10;
/// Between a corner's black and white squares, in gray levels.
const MIN_CONTRAST: f64 = 15.0;

pub(super) struct Picture<'a> {
    pixels: &'a [u8],
    width: usize,
    height: usize,
}

impl<'a> Picture<'a> {
    pub(super) fn new(pixels: &'a [u8], width: usize) -> Self {
        Self {
            pixels,
            width,
            height: pixels.len() / width,
        }
    }

    /// Between pixels. None outside.
    fn at(&self, p: Point) -> Option<f64> {
        let (x, y) = (p.x.floor(), p.y.floor());
        let inside =
            x >= 0.0 && y >= 0.0 && x + 1.0 < self.width as f64 && y + 1.0 < self.height as f64;
        if !inside {
            return None;
        }
        let (fx, fy) = (p.x - x, p.y - y);
        let i = y as usize * self.width + x as usize;
        let v = |i: usize| f64::from(self.pixels[i]);
        let row = |i: usize| v(i) * (1.0 - fx) + v(i + 1) * fx;
        Some(row(i) * (1.0 - fy) + row(i + self.width) * fy)
    }
}

/// Maps one plane to another.
struct Homography(SMatrix<f64, 3, 3>);

impl Homography {
    /// From at least four points, by least squares if there are more.
    fn new(from: &[Point], to: &[Point]) -> Option<Self> {
        let mut a = SMatrix::<f64, 8, 8>::zeros();
        let mut b = SVector::<f64, 8>::zeros();
        // Around the middle, so that the numbers stay small
        let middle = from.iter().sum::<Point>() / from.len() as f64;
        for (f, t) in from.iter().zip(to) {
            let f = f - middle;
            for (row, v) in [
                ([f.x, f.y, 1.0, 0.0, 0.0, 0.0, -t.x * f.x, -t.x * f.y], t.x),
                ([0.0, 0.0, 0.0, f.x, f.y, 1.0, -t.y * f.x, -t.y * f.y], t.y),
            ] {
                let row = SVector::<f64, 8>::from(row);
                a += row * row.transpose();
                b += row * v;
            }
        }
        let h = a.lu().solve(&b)?;
        let h = SMatrix::<f64, 3, 3>::new(h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], 1.0);
        let shift =
            SMatrix::<f64, 3, 3>::new(1.0, 0.0, -middle.x, 0.0, 1.0, -middle.y, 0.0, 0.0, 1.0);
        Some(Self(h * shift))
    }

    fn map(&self, x: f64, y: f64) -> Point {
        let p = self.0 * SVector::<f64, 3>::new(x, y, 1.0);
        Point::new(p.x / p.z, p.y / p.z)
    }
}

/// A marker in the picture: its corners from the marker's own top left, clockwise.
pub(super) struct Marker {
    pub(super) id: usize,
    corners: [Point; 4],
}

impl Marker {
    /// Where the middle of another marker is from the middle of this one, in sides of this one.
    pub(super) fn sides_to(&self, other: &Self) -> Option<Point> {
        let square = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]].map(Point::from);
        let middle = Homography::new(&square, &other.corners)?.map(0.0, 0.0);
        Some(Homography::new(&self.corners, &square)?.map(middle.x, middle.y))
    }
}

pub struct Finder {
    board: Board,
    /// Until a picture shows which layout the board has.
    older: Option<Board>,
    settled: bool,
    min_corners: usize,
}

impl Finder {
    pub fn new(board: Board, min_corners: usize) -> Self {
        Self {
            older: board.older(),
            settled: false,
            board,
            min_corners,
        }
    }

    /// For a board whose layout is known.
    pub fn sure(board: Board, min_corners: usize) -> Self {
        Self {
            older: None,
            settled: true,
            board,
            min_corners,
        }
    }

    pub fn board(&self) -> &Board {
        &self.board
    }

    /// The corners in view, in order of their numbers. Empty if there are too few.
    pub fn find(&mut self, pixels: &[u8], width: usize) -> Vec<Corner> {
        let picture = Picture::new(pixels, width);
        let markers = self.board.read(&picture);
        let mut corners = find_corners(&picture, &self.board, &markers);
        if let Some(older) = self.older.as_ref().filter(|_| !self.settled) {
            let other = find_corners(&picture, older, &markers);
            if other.len() > corners.len() && other.len() >= self.min_corners {
                self.board = older.clone();
                corners = other;
            }
        }
        if corners.len() < self.min_corners {
            return Vec::new();
        }
        self.settled = true;
        corners
    }
}

impl Board {
    fn read(&self, picture: &Picture) -> Vec<Marker> {
        let closest = |codes: &[u64; 4]| {
            let mut best: Option<(u32, usize, usize)> = None;
            for (turn, code) in codes.iter().enumerate() {
                for (id, known) in self.codes.iter().enumerate() {
                    let off = (code ^ known).count_ones();
                    if off <= self.fixes && best.is_none_or(|b| off < b.0) {
                        best = Some((off, id, turn));
                    }
                }
            }
            best.map(|(_, id, turn)| (id, turn))
        };
        find_markers(picture, &quads(picture), self.cells, &closest)
    }
}

/// Everything that could be a marker. Some are in there more than once.
pub(super) fn quads(picture: &Picture) -> Vec<[Point; 4]> {
    let sums = sums(picture);
    let all = AROUND.into_iter();
    all.flat_map(|around| dark_quads(picture, &sums, around))
        .collect()
}

/// Gives a marker's number, and how often it is turned, from its code read from each side.
pub(super) type Known<'a> = dyn Fn(&[u64; 4]) -> Option<(usize, usize)> + 'a;

pub(super) fn find_markers(
    picture: &Picture,
    quads: &[[Point; 4]],
    cells: usize,
    known: &Known,
) -> Vec<Marker> {
    let mut found: Vec<Marker> = Vec::new();
    for quad in quads {
        let read = read_codes(picture, cells, quad);
        if let Some((id, turn)) = read.and_then(|codes| known(&codes)) {
            let corners = [0, 1, 2, 3].map(|i| quad[(i + turn) % 4]);
            if (found.iter()).all(|f| (f.corners[0] - corners[0]).norm() > 5.0) {
                found.push(Marker { id, corners });
            }
        }
    }
    found
}

/// Sums of everything above and to the left, so that the mean of any rectangle is quick.
fn sums(p: &Picture) -> Vec<u32> {
    let across = p.width + 1;
    let mut out = vec![0; across * (p.height + 1)];
    for y in 0..p.height {
        let mut row = 0;
        for x in 0..p.width {
            row += u32::from(p.pixels[y * p.width + x]);
            out[(y + 1) * across + x + 1] = out[y * across + x + 1] + row;
        }
    }
    out
}

/// Outlines of connected dark areas that have four corners.
fn dark_quads(p: &Picture, sums: &[u32], around: usize) -> Vec<[Point; 4]> {
    let (w, h) = (p.width, p.height);
    let mut dark = vec![false; w * h];
    for y in 0..h {
        let (top, bottom) = (y.saturating_sub(around), (y + around + 1).min(h));
        let (above, below) = (&sums[top * (w + 1)..], &sums[bottom * (w + 1)..]);
        for x in 0..w {
            let (left, right) = (x.saturating_sub(around), (x + around + 1).min(w));
            let sum = i64::from(below[right]) + i64::from(above[left])
                - i64::from(below[left])
                - i64::from(above[right]);
            let area = ((bottom - top) * (right - left)) as i64;
            dark[y * w + x] = (i64::from(p.pixels[y * w + x]) + DARKER) * area < sum;
        }
    }
    let mut quads = Vec::new();
    let mut todo = Vec::new();
    // For each row of the area, its leftmost and rightmost pixel
    let mut rows: Vec<(usize, usize)> = Vec::new();
    for start in 0..w * h {
        if !std::mem::take(&mut dark[start]) {
            continue;
        }
        rows.clear();
        let top = start / w;
        let (mut left, mut right, mut touches_edge) = (w, 0, false);
        todo.push(start);
        while let Some(i) = todo.pop() {
            let (x, y) = (i % w, i / w);
            if y - top >= rows.len() {
                rows.resize(y - top + 1, (w, 0));
            }
            let row = &mut rows[y - top];
            *row = (row.0.min(x), row.1.max(x));
            (left, right) = (left.min(x), right.max(x));
            if x == 0 || y == 0 || x + 1 == w || y + 1 == h {
                touches_edge = true;
                continue;
            }
            for next in [i - 1, i + 1, i - w, i + w] {
                if std::mem::take(&mut dark[next]) {
                    todo.push(next);
                }
            }
        }
        let big = rows.len() >= MIN_SIDE && right >= left + MIN_SIDE;
        if big && !touches_edge {
            quads.extend(quad(&rows, top));
        }
    }
    quads
}

/// The four corners of an area, clockwise, if it is about a quadrilateral.
fn quad(rows: &[(usize, usize)], top: usize) -> Option<[Point; 4]> {
    let point = |x: usize, y: usize| Point::new(x as f64, (y + top) as f64);
    // The convex hull: down the right side and up the left. Rows are in order already.
    let cross = |o: Point, a: Point, b: Point| (a - o).perp(&(b - o));
    let mut hull: Vec<Point> = Vec::new();
    let mut side = |points: &mut dyn Iterator<Item = Point>| {
        let start = hull.len();
        for p in points {
            while hull.len() >= start + 2
                && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0
            {
                hull.pop();
            }
            hull.push(p);
        }
    };
    side(&mut rows.iter().enumerate().map(|(y, r)| point(r.1, y)));
    side(&mut rows.iter().enumerate().rev().map(|(y, r)| point(r.0, y)));

    let farthest = |from: &dyn Fn(Point) -> f64| {
        let best = |a: &&Point, b: &&Point| from(**a).total_cmp(&from(**b));
        hull.iter().max_by(best).copied()
    };
    let middle = hull.iter().sum::<Point>() / hull.len() as f64;
    let a = farthest(&|p| (p - middle).norm())?;
    let c = farthest(&|p| (p - a).norm())?;
    let b = farthest(&|p| cross(a, c, p))?;
    let d = farthest(&|p| -cross(a, c, p))?;
    // The y axis points down, so this order is clockwise
    let corners = [a, d, c, b];
    let area = |p: &[Point]| {
        let next = p.iter().cycle().skip(1);
        p.iter().zip(next).map(|(a, b)| a.perp(b)).sum::<f64>() / 2.0
    };
    let (whole, four) = (area(&hull).abs(), area(&corners).abs());
    let shortest = (0..4)
        .map(|i| (corners[i] - corners[(i + 1) % 4]).norm())
        .fold(f64::INFINITY, f64::min);
    if four < 0.85 * whole || shortest < 0.7 * MIN_SIDE as f64 {
        return None;
    }
    // These are the middles of the outermost pixels; the edge is half a pixel further out
    let middle = corners.iter().sum::<Point>() / 4.0;
    let grow = 1.0 + 1.0 / four.sqrt();
    Some(corners.map(|p| middle + (p - middle) * grow))
}

/// The code of a marker of `k` by `k` cells, with each of its corners taken as the top left.
fn read_codes(picture: &Picture, k: usize, quad: &[Point; 4]) -> Option<[u64; 4]> {
    let n = k + 2;
    let size = n as f64;
    let square = [[0.0, 0.0], [size, 0.0], [size, size], [0.0, size]].map(Point::from);
    let h = Homography::new(&square, quad)?;
    let mut cells = Vec::with_capacity(n * n);
    for y in 0..n {
        for x in 0..n {
            let mut sum = 0.0;
            for dy in [0.3, 0.5, 0.7] {
                for dx in [0.3, 0.5, 0.7] {
                    sum += picture.at(h.map(x as f64 + dx, y as f64 + dy))?;
                }
            }
            cells.push(sum / 9.0);
        }
    }
    // Between the two groups of cells
    let mean = |v: &mut dyn Iterator<Item = f64>| {
        let (sum, n) = v.fold((0.0, 0u32), |(s, n), v| (s + v, n + 1));
        sum / f64::from(n)
    };
    let mut limit = mean(&mut cells.iter().copied());
    for _ in 0..8 {
        let low = mean(&mut cells.iter().copied().filter(|&v| v < limit));
        let high = mean(&mut cells.iter().copied().filter(|&v| v >= limit));
        if !(high - low >= MIN_CONTRAST) {
            return None;
        }
        limit = (low + high) / 2.0;
    }
    let white = |x: usize, y: usize| cells[y * n + x] >= limit;
    let border = |i: usize| i == 0 || i == n - 1;
    let all = (0..n).flat_map(|y| (0..n).map(move |x| (x, y)));
    let wrong = all
        .filter(|&(x, y)| (border(x) || border(y)) && white(x, y))
        .count();
    if wrong > 2 {
        return None;
    }
    Some([0, 1, 2, 3].map(|turn| {
        let mut code = 0u64;
        for y in 0..k {
            for x in 0..k {
                // Where the marker's cell is when its top left corner is the quad's `turn`th
                let (cx, cy) = match turn {
                    0 => (x, y),
                    1 => (k - 1 - y, x),
                    2 => (k - 1 - x, k - 1 - y),
                    _ => (y, k - 1 - x),
                };
                code = code << 1 | u64::from(white(cx + 1, cy + 1));
            }
        }
        code
    }))
}

/// A marker that fits its neighbors, as a map from the board, in squares, to the picture.
pub(super) struct Placed {
    pub(super) square: [usize; 2],
    to_picture: Homography,
}

/// Misread markers don't fit the ones around them.
pub(super) fn place(board: &Board, markers: &[Marker]) -> Vec<Placed> {
    let squares = board.marker_squares();
    let half = board.marker_mm / board.square_mm / 2.0;
    let placed: Vec<(Placed, Point)> = markers
        .iter()
        .filter_map(|m| {
            let square = *squares.get(m.id)?;
            let [x, y] = square.map(|v| v as f64 + 0.5);
            let around = [[-half, -half], [half, -half], [half, half], [-half, half]];
            let from = around.map(|[dx, dy]| Point::new(x + dx, y + dy));
            let to_picture = Homography::new(&from, &m.corners)?;
            let middle = to_picture.map(x, y);
            Some((Placed { square, to_picture }, middle))
        })
        .collect();
    let fits = |a: &(Placed, Point), b: &(Placed, Point)| {
        let far = [0, 1].map(|i| a.0.square[i].abs_diff(b.0.square[i]));
        let [x, y] = b.0.square.map(|v| v as f64 + 0.5);
        let side = (a.0.to_picture.map(x + 0.5, y) - a.0.to_picture.map(x - 0.5, y)).norm();
        far != [0, 0]
            && far[0] <= 2
            && far[1] <= 2
            && (a.0.to_picture.map(x, y) - b.1).norm() < 0.35 * side
    };
    let friends: Vec<Vec<usize>> = placed
        .iter()
        .map(|a| {
            let near = placed.iter().enumerate();
            near.filter(|(_, b)| fits(a, b) && fits(b, a))
                .map(|(i, _)| i)
                .collect()
        })
        .collect();
    // The biggest group that hangs together
    let mut group = vec![usize::MAX; placed.len()];
    let mut sizes = Vec::new();
    for start in 0..placed.len() {
        if group[start] != usize::MAX {
            continue;
        }
        let (mut todo, mut size) = (vec![start], 0);
        group[start] = sizes.len();
        while let Some(i) = todo.pop() {
            size += 1;
            for &j in &friends[i] {
                if group[j] == usize::MAX {
                    group[j] = sizes.len();
                    todo.push(j);
                }
            }
        }
        sizes.push(size);
    }
    let biggest = (0..sizes.len()).max_by_key(|&g| sizes[g]);
    let biggest = biggest.filter(|&g| sizes[g] >= 2);
    let kept = placed.into_iter().zip(group);
    kept.filter(|(_, g)| Some(*g) == biggest)
        .map(|((p, _), _)| p)
        .collect()
}

fn find_corners(picture: &Picture, board: &Board, markers: &[Marker]) -> Vec<Corner> {
    let placed = place(board, markers);
    let across = board.corners_across();
    let total = across * (board.rows - 1);
    let place_of = |id: usize| (id % across + 1, id / across + 1);
    let mut found: Vec<Option<Point>> = (0..total)
        .map(|id| {
            let (col, row) = place_of(id);
            let next_to = |m: &&Placed| {
                let [c, r] = m.square;
                (c == col || c + 1 == col) && (r == row || r + 1 == row)
            };
            let near: Vec<&Placed> = placed.iter().filter(next_to).collect();
            let (x, y) = (col as f64, row as f64);
            let guess = near.iter().map(|m| m.to_picture.map(x, y)).sum::<Point>();
            corner_at(
                picture,
                board,
                col,
                row,
                guess / near.len() as f64,
                &near.first()?.to_picture,
            )
        })
        .collect();
    // Corners whose markers couldn't be read are where the corners around them say
    loop {
        let before = found.clone();
        for id in 0..total {
            if before[id].is_some() {
                continue;
            }
            let (col, row) = place_of(id);
            let (mut on_board, mut in_picture) = (Vec::new(), Vec::new());
            for r in row.saturating_sub(2).max(1)..=(row + 2).min(board.rows - 1) {
                for c in col.saturating_sub(2).max(1)..=(col + 2).min(across) {
                    if let Some(p) = before[(r - 1) * across + c - 1] {
                        on_board.push(Point::new(c as f64, r as f64));
                        in_picture.push(p);
                    }
                }
            }
            // Six can't all be on one line
            if on_board.len() >= 6
                && let Some(h) = Homography::new(&on_board, &in_picture)
            {
                let guess = h.map(col as f64, row as f64);
                found[id] = corner_at(picture, board, col, row, guess, &h);
            }
        }
        if found == before {
            break;
        }
    }
    let corner = |(id, at): (usize, Option<Point>)| at.map(|p| Corner { id, at: [p.x, p.y] });
    found.into_iter().enumerate().filter_map(corner).collect()
}

/// The exact corner near a guess, if it looks like one. `h` maps the board around it.
fn corner_at(
    picture: &Picture,
    board: &Board,
    col: usize,
    row: usize,
    guess: Point,
    h: &Homography,
) -> Option<Point> {
    let (x, y) = (col as f64, row as f64);
    // Its four squares, as close by as the markers are
    let step = 0.4 * (1.0 - board.marker_mm / board.square_mm);
    let arms = [[-step, -step], [step, -step], [step, step], [-step, step]]
        .map(|[dx, dy]| h.map(x + dx, y + dy) - h.map(x, y));
    let reach = arms.iter().map(|a| a.x.abs().max(a.y.abs()));
    let reach = reach.fold(f64::INFINITY, f64::min);
    let at = refine(picture, guess, (reach as i32).clamp(2, 7))?;
    let light = arms.map(|a| picture.at(at + a));
    let [a, b, c, d] = light.map(|v| v.unwrap_or(f64::NAN));
    let (white, black) = match board.is_white(col, row) {
        true => (a.min(c), b.max(d)),
        false => (b.min(d), a.max(c)),
    };
    (white - black >= MIN_CONTRAST).then_some(at)
}

/// The exact corner near a guess. At every point around it, the brightness only changes at right
/// angles to the direction of the corner, as in OpenCV's cornerSubPix.
fn refine(picture: &Picture, guess: Point, half: i32) -> Option<Point> {
    let mut at = guess;
    let side = (2 * half + 3) as usize;
    let mut patch = vec![0.0; side * side];
    for _ in 0..40 {
        for (i, v) in patch.iter_mut().enumerate() {
            let (x, y) = ((i % side) as i32 - half - 1, (i / side) as i32 - half - 1);
            *v = picture.at(at + Point::new(f64::from(x), f64::from(y)))?;
        }
        let (mut a, mut b) = (Matrix2::<f64>::zeros(), Point::zeros());
        for y in -half..=half {
            for x in -half..=half {
                let i = (y + half + 1) as usize * side + (x + half + 1) as usize;
                let slope = Point::new(
                    patch[i + 1] - patch[i - 1],
                    patch[i + side] - patch[i - side],
                );
                let p = Point::new(f64::from(x), f64::from(y));
                let weight = (-p.norm_squared() / f64::from(half * half)).exp();
                let g = slope * slope.transpose() * weight;
                a += g;
                b += g * p;
            }
        }
        let step = a.lu().solve(&b)?;
        at += step;
        if !((at - guess).norm() <= f64::from(half)) {
            return None; // no corner here
        }
        if step.norm() < 0.002 {
            return Some(at);
        }
    }
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::super::render::Renderer;
    use super::*;
    use crate::camera::SENSOR_W;
    use lodestone_common::settings::Settings;
    use lodestone_napa::Camera;
    use nalgebra::Vector3;

    /// How far the corners found are from where they were drawn. The board is turned a little:
    /// edges along the pixel rows would all be drawn off by the same part of a pixel.
    fn check(s: &Settings, legacy: bool, least: usize) {
        let mut board = Board::from_settings(s).unwrap();
        if legacy {
            board = board.older().unwrap();
        }
        let lens = Camera::new([800.0, 802.0], [652.0, 391.0], &[-0.1, 0.02, 0.0, 0.0]).unwrap();
        let (turn, at) = (12.0f64, Vector3::new(-20.0, 10.0, 700.0));
        let image = Renderer::new(&board, &lens).picture([0.0, 0.0, turn], at);
        let mut finder = Finder::new(Board::from_settings(s).unwrap(), 12);
        let found = finder.find(&image, SENSOR_W as usize);
        assert_eq!(finder.board().legacy, legacy);
        assert!(found.len() >= least, "{} corners", found.len());
        let (sin, cos) = turn.to_radians().sin_cos();
        let mut off: Vec<f64> = Vec::new();
        for c in found {
            let [x, y] = board.corner_mm(c.id);
            let x = x - board.cols as f64 * board.square_mm / 2.0;
            let y = y - board.rows as f64 * board.square_mm / 2.0;
            let p = at + Vector3::new(cos * x - sin * y, sin * x + cos * y, 0.0);
            off.push((lens.project(&p) - Point::from(c.at)).norm());
        }
        off.sort_unstable_by(f64::total_cmp);
        let (middle, worst) = (off[off.len() / 2], off[off.len() - 1]);
        // Mostly from drawing with 2x2 samples a pixel. With 8x8 it's 0.06, like OpenCV's.
        assert!(
            middle < 0.2 && worst < 0.35,
            "off by {middle}, at most {worst} px"
        );
    }

    #[test]
    fn finds_every_corner() {
        let mut s = Settings::default();
        check(&s, false, 70);
        check(&s, true, 70);
        // The big board with small markers
        (s.charuco_cols, s.charuco_rows) = (19, 13);
        (s.charuco_square_mm, s.charuco_marker_mm) = (30.0, 22.0);
        s.charuco_dict = "DICT_4X4_250".into();
        check(&s, false, 216);
    }

    #[test]
    fn finds_nothing_in_noise() {
        let mut finder = Finder::new(Board::from_settings(&Settings::default()).unwrap(), 12);
        let mut seed = 7u32;
        let noise = std::iter::repeat_with(|| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        });
        let image: Vec<u8> = noise.take(640 * 400).collect();
        assert!(finder.find(&image, 640).is_empty());
    }
}
