//! Which tags can be seen from where on the field, and where a robot fits.
use crate::field_model::{Field, Triangle, bounds};
use crate::parallel::parallel;
use lodestone_common::field::Tag;
use nalgebra::{Vector2, Vector3};
use serde::Serialize;

type Point = Vector3<f32>;
/// Between the places that are looked at, in m.
const CELL: f64 = 0.05;
/// Between heights, at most.
const LEVEL: f64 = 0.06;
/// A sight line ends this far in front of a tag, so that the tag's own plate isn't in the way.
const IN_FRONT: f64 = 0.02;
/// Robots drive over anything lower.
const STEP_M: f32 = 0.2;
/// A smaller space that robots fit in is closed off, such as the inside of a goal.
const SMALLEST_SPACE_M2: f64 = 1.5;
const LEAF: usize = 4;

/// Triangles in boxes in boxes, to quickly find whether one is in the way.
pub(crate) struct Scene {
    pub triangles: Vec<Triangle>,
    boxes: Vec<Box>,
}

struct Box {
    low: Point,
    high: Point,
    /// The first of its triangles, or its second half. Its first half comes right after it.
    next: u32,
    /// How many triangles. 0 if it has two halves.
    count: u32,
}

impl Scene {
    pub fn new(mut triangles: Vec<Triangle>) -> Self {
        let mut boxes = Vec::new();
        if !triangles.is_empty() {
            Self::split(&mut triangles, 0, &mut boxes);
        }
        Self { triangles, boxes }
    }

    fn split(all: &mut [Triangle], start: usize, boxes: &mut Vec<Box>) {
        let (low, high) = bounds(all.iter().flatten());
        let me = boxes.len();
        let (next, count) = (start as u32, all.len() as u32);
        boxes.push(Box {
            low,
            high,
            next,
            count,
        });
        if all.len() <= LEAF {
            return;
        }
        let middles = all.iter().map(|t| t[0] + t[1] + t[2]);
        let middles: Vec<Point> = middles.collect();
        let (low, high) = bounds(middles.iter());
        let axis = (high - low).imax();
        let half = all.len() / 2;
        all.select_nth_unstable_by(half, |a, b| {
            let at = |t: &Triangle| t[0][axis] + t[1][axis] + t[2][axis];
            at(a).total_cmp(&at(b))
        });
        let (first, second) = all.split_at_mut(half);
        Self::split(first, start, boxes);
        boxes[me].next = boxes.len() as u32;
        boxes[me].count = 0;
        Self::split(second, start + half, boxes);
    }

    /// Whether nothing is between them.
    fn is_clear(&self, from: Point, to: Point) -> bool {
        let way = to - from;
        let inverse = way.map(|v| 1.0 / v);
        let mut stack = [0u32; 64];
        let mut n = usize::from(!self.boxes.is_empty());
        while n > 0 {
            n -= 1;
            let i = stack[n];
            let b = &self.boxes[i as usize];
            let (mut enter, mut leave) = (0.0f32, 1.0f32);
            for k in 0..3 {
                let (a, c) = (
                    (b.low[k] - from[k]) * inverse[k],
                    (b.high[k] - from[k]) * inverse[k],
                );
                enter = enter.max(a.min(c));
                leave = leave.min(a.max(c));
            }
            if enter > leave {
                continue;
            }
            if b.count == 0 {
                // Every split halves them, so there are never more than 64
                stack[n] = b.next;
                stack[n + 1] = i + 1;
                n += 2;
                continue;
            }
            let here = b.next as usize..(b.next + b.count) as usize;
            if self.triangles[here].iter().any(|t| crosses(t, from, way)) {
                return false;
            }
        }
        true
    }
}

/// Möller and Trumbore's way.
fn crosses([a, b, c]: &Triangle, from: Point, way: Point) -> bool {
    let (ab, ac) = (b - a, c - a);
    let p = way.cross(&ac);
    let size = ab.dot(&p);
    if size.abs() < 1e-12 {
        return false;
    }
    let s = from - a;
    let u = s.dot(&p) / size;
    let q = s.cross(&ab);
    let v = way.dot(&q) / size;
    let t = ac.dot(&q) / size;
    u >= 0.0 && v >= 0.0 && u + v <= 1.0 && (0.0..=1.0).contains(&t)
}

/// Tags by their place in the layout.
pub(crate) type Tags = u64;

/// Worked out once for all of the field, since looking it up is much faster.
pub(crate) struct Sight {
    size: [f64; 2],
    cells: [usize; 2],
    lowest: f64,
    level: f64,
    levels: usize,
    tags: Vec<Tags>,
    /// Where the middle of a robot can be.
    fits: Vec<bool>,
}

impl Sight {
    /// For lenses at these heights that see tags up to `far` away and `slant` (a cosine) from
    /// straight on, on a robot that's `radius` around its middle and `height` tall.
    pub fn new(
        field: &Field,
        [lowest, highest]: [f64; 2],
        height: f64,
        far: f64,
        slant: f64,
        tag_size: f64,
        radius: f64,
    ) -> Self {
        let cells = field.size.map(|s| (s / CELL).ceil() as usize);
        let steps = ((highest - lowest) / LEVEL).ceil();
        let mut sight = Self {
            size: field.size,
            cells,
            lowest,
            level: (highest - lowest) / steps.max(1.0),
            levels: steps as usize + 1,
            tags: vec![],
            fits: sight_fits(field, cells, height as f32, radius),
        };
        let columns: Vec<usize> = (0..cells[0]).collect();
        let tags = field.layout.tags();
        sight.tags = parallel(&columns, |&i| {
            let mut all = Vec::with_capacity(cells[1] * sight.levels);
            for j in 0..cells[1] {
                for level in 0..sight.levels {
                    let up = sight.lowest + sight.level * level as f64;
                    let [x, y] = sight.middle(i, j);
                    let from = Vector3::new(x, y, up);
                    let sees = |t: &Tag| sees(&field.scene, t, from, far, slant, tag_size);
                    let bits = tags.iter().enumerate();
                    all.push(bits.fold(0, |b, (n, t)| b | Tags::from(sees(t)) << n));
                }
            }
            all
        })
        .concat();
        sight
    }

    fn middle(&self, i: usize, j: usize) -> [f64; 2] {
        let at = |i: usize, k: usize| (i as f64 + 0.5) * CELL - self.size[k] / 2.0;
        [at(i, 0), at(j, 1)]
    }

    fn cell(&self, x: f64, y: f64) -> Option<usize> {
        let at = |v: f64, k: usize| {
            let i = ((v + self.size[k] / 2.0) / CELL).floor();
            (i >= 0.0 && i < self.cells[k] as f64).then_some(i as usize)
        };
        Some(at(x, 0)? * self.cells[1] + at(y, 1)?)
    }

    /// The tags with nothing between them and a lens there, whichever way it points.
    pub fn from(&self, lens: Vector3<f64>) -> Tags {
        let level = ((lens.z - self.lowest) / self.level.max(1e-9)).round();
        let level = (level.max(0.0) as usize).min(self.levels - 1);
        self.cell(lens.x, lens.y)
            .map_or(0, |c| self.tags[c * self.levels + level])
    }

    /// Whether a robot can be there.
    pub fn fits(&self, at: Vector2<f64>) -> bool {
        self.cell(at.x, at.y).is_some_and(|c| self.fits[c])
    }
}

fn sees(scene: &Scene, tag: &Tag, from: Vector3<f64>, far: f64, slant: f64, tag_size: f64) -> bool {
    let way = from - tag.position();
    let distance = way.norm();
    if distance > far + CELL || tag.normal().dot(&way) < slant * distance - CELL {
        return false;
    }
    let ahead = tag.normal() * IN_FRONT;
    let corners = tag.corners_field(tag_size);
    let points = corners.iter().copied().chain([tag.position()]);
    points
        .map(|p| (p + ahead).cast())
        .all(|p| scene.is_clear(from.cast(), p))
}

/// The highest thing in each cell of the field, in steps of 1 cm, for drawing it. Its columns go
/// along y, from the smallest x.
#[derive(Debug, Serialize)]
pub struct Tops {
    /// Across a cell, in m.
    pub cell: f64,
    pub columns: usize,
    pub heights: Vec<u8>,
}

impl Tops {
    pub(crate) fn of(field: &Field) -> Self {
        let cells = field.size.map(|s| (s / CELL).ceil() as usize);
        let mut heights = vec![0u8; cells[0] * cells[1]];
        each_cell(field, cells, [0.03, 2.5], |cell, z| {
            heights[cell] = heights[cell].max((z * 100.0) as u8);
        });
        Self {
            cell: CELL,
            columns: cells[0],
            heights,
        }
    }
}

/// Calls `found` with every cell that has something between these heights, and how high.
fn each_cell(
    field: &Field,
    cells: [usize; 2],
    [lowest, highest]: [f32; 2],
    mut found: impl FnMut(usize, f32),
) {
    let half = field.size.map(|s| s as f32 / 2.0);
    let cell = CELL as f32;
    let mut parts: Vec<Triangle> = Vec::new();
    for t in &field.scene.triangles {
        parts.push(*t);
        while let Some([a, b, c]) = parts.pop() {
            let (low, high) = bounds([a, b, c].iter());
            let outside = (0..2).any(|k| high[k] < -half[k] || low[k] > half[k]);
            if outside || high.z < lowest || low.z > highest {
                continue;
            }
            // Halves of the longest side, until it fits in a cell
            let sides = [(b - a).norm(), (c - b).norm(), (a - c).norm()];
            if sides.iter().any(|s| *s > cell) {
                let (a, b, c) = match sides.iter().copied().fold(0.0, f32::max) {
                    s if s == sides[0] => (a, b, c),
                    s if s == sides[1] => (b, c, a),
                    _ => (c, a, b),
                };
                let middle = (a + b) / 2.0;
                parts.extend([[a, middle, c], [middle, b, c]]);
                continue;
            }
            for p in [a, b, c] {
                let i = ((p.x + half[0]) / cell).floor();
                let j = ((p.y + half[1]) / cell).floor();
                if i >= 0.0 && j >= 0.0 && i < cells[0] as f32 && j < cells[1] as f32 {
                    found(i as usize * cells[1] + j as usize, p.z.min(highest));
                }
            }
        }
    }
}

/// The cells where the middle of a robot can be.
fn sight_fits(field: &Field, cells: [usize; 2], height: f32, radius: f64) -> Vec<bool> {
    let mut taken = vec![false; cells[0] * cells[1]];
    each_cell(field, cells, [STEP_M, height.max(STEP_M)], |cell, _| {
        taken[cell] = true;
    });
    let reach = (radius / CELL).ceil() as isize;
    let near = |i: isize, j: isize| ((i * i + j * j) as f64).sqrt() * CELL < radius;
    let round: Vec<_> = (-reach..=reach)
        .flat_map(|i| (-reach..=reach).map(move |j| (i, j)))
        .filter(|&(i, j)| near(i, j))
        .collect();
    let mut fits = vec![false; taken.len()];
    let index = |i: isize, j: isize| {
        let inside = i >= 0 && j >= 0 && i < cells[0] as isize && j < cells[1] as isize;
        inside.then(|| i as usize * cells[1] + j as usize)
    };
    for i in 0..cells[0] as isize {
        for j in 0..cells[1] as isize {
            let free = |(a, b): &(isize, isize)| index(i + a, j + b).is_some_and(|c| !taken[c]);
            fits[i as usize * cells[1] + j as usize] = round.iter().all(free);
        }
    }
    drop_small_spaces(&mut fits, cells[1]);
    fits
}

fn drop_small_spaces(fits: &mut [bool], wide: usize) {
    let mut seen = vec![false; fits.len()];
    for start in 0..fits.len() {
        if !fits[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        let mut space = vec![start];
        let mut i = 0;
        while let Some(&c) = space.get(i) {
            i += 1;
            let sides = [
                (c % wide > 0).then(|| c - 1),
                (c % wide + 1 < wide).then_some(c + 1),
                c.checked_sub(wide),
                (c + wide < fits.len()).then_some(c + wide),
            ];
            for n in sides.into_iter().flatten() {
                if fits[n] && !seen[n] {
                    seen[n] = true;
                    space.push(n);
                }
            }
        }
        if space.len() as f64 * CELL * CELL < SMALLEST_SPACE_M2 {
            space.iter().for_each(|&c| fits[c] = false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lodestone_common::field::{DEFAULT_LAYOUT, resolve_layout};

    fn wall(x: f32, y: [f32; 2], z: [f32; 2]) -> Vec<Triangle> {
        let p = |i: usize, j: usize| Point::new(x, y[i], z[j]);
        vec![[p(0, 0), p(1, 0), p(1, 1)], [p(0, 0), p(1, 1), p(0, 1)]]
    }

    #[test]
    fn finds_what_is_in_the_way() {
        // Many small walls along x = 0, with a gap at y = 0
        let mut all = Vec::new();
        for i in -50..50 {
            let y = i as f32 * 0.1;
            if i != 0 {
                all.extend(wall(0.0, [y, y + 0.1], [0.0, 1.0]));
            }
        }
        let scene = Scene::new(all);
        let clear =
            |y: f32, z: f32, x: f32| scene.is_clear(Point::new(-1.0, y, z), Point::new(x, y, z));
        assert!(clear(0.05, 0.5, 1.0), "through the gap");
        assert!(!clear(0.15, 0.5, 1.0) && !clear(-3.21, 0.2, 1.0));
        assert!(clear(0.15, 1.1, 1.0), "over it");
        assert!(clear(0.15, 0.5, -0.1), "ends before it");
        assert!(Scene::new(vec![]).is_clear(Point::zeros(), Point::x()));
    }

    #[test]
    fn robots_fit_around_walls() {
        let layout = resolve_layout(DEFAULT_LAYOUT, &[])
            .unwrap()
            .load()
            .unwrap()
            .0;
        let mut field = Field::empty(layout);
        let mut all = wall(1.0, [-5.0, 0.0], [0.0, 0.5]);
        all.extend(wall(-3.0, [-5.0, 5.0], [0.0, 0.15])); // a bump
        all.extend(wall(-5.0, [-5.0, 5.0], [0.6, 2.0])); // to drive under
        field.scene = Scene::new(all);
        let s = Sight::new(&field, [0.2, 0.5], 0.5, 6.0, 0.26, 0.1651, 0.35);
        let fits = |x, y| s.fits(Vector2::new(x, y));
        assert!(!fits(1.0, -2.0) && !fits(1.3, -2.0) && fits(1.45, -2.0) && fits(1.0, 0.5));
        assert!(fits(-3.0, 0.0) && fits(-5.0, 0.0));
        assert!(!fits(8.1, 0.0) && !fits(20.0, 0.0) && !fits(0.0, 3.8));
    }
}
