//! Works out what board is in a picture from its markers alone.
//!
//! Markers are numbered row by row, so how the numbers of neighbors differ gives the number of
//! columns. Every number of columns is tried, and the one where the most markers fit together
//! wins, but only by a clear margin. The size in mm can't be known: a small board close by looks
//! like a big one far away.
use super::find::{Marker, Picture, find_markers, place, quads};
use super::{Board, MARKERS, SET};
use std::collections::HashMap;
use std::sync::LazyLock;

/// A board, as far as a picture shows. More rows may be out of view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    pub cols: usize,
    pub rows: usize,
    pub cells: usize,
    pub legacy: bool,
    /// A marker's side as a part of a square's.
    pub marker: f64,
}

impl Found {
    /// Whether both can be the same board. The marker's size is only an estimate.
    pub fn agrees(&self, other: &Self) -> bool {
        let known = |f: &Self| (f.cols, f.rows, f.cells, f.legacy);
        known(self) == known(other)
    }
}

const CELLS: [usize; 3] = [4, 5, 6];
const MOST: usize = 30;
const MIN_MARKERS: usize = 6;
/// The best guess must fit this many more markers than any other.
const MARGIN: usize = 2;

/// Every marker's number by its code, for each of `CELLS`.
static NUMBERS: LazyLock<[HashMap<u64, usize>; 3]> = LazyLock::new(|| {
    CELLS.map(|cells| {
        let (codes, _) = MARKERS[(cells - 4) * SET * 8..][..SET * 8].as_chunks();
        let codes = codes.iter().map(|c| u64::from_le_bytes(*c));
        codes.enumerate().map(|(id, code)| (code, id)).collect()
    })
});

pub fn detect(pixels: &[u8], width: usize) -> Option<Found> {
    let picture = Picture::new(pixels, width);
    let quads = quads(&picture);
    // How many markers fit, and with what board
    let mut guesses: Vec<(usize, Found)> = Vec::new();
    for (cells, numbers) in CELLS.into_iter().zip(&*NUMBERS) {
        // Only perfectly read ones: among 1000 markers, a few wrong cells make another one
        let known = |codes: &[u64; 4]| {
            let mut turns = codes.iter().enumerate();
            turns.find_map(|(turn, code)| Some((*numbers.get(code)?, turn)))
        };
        let markers = find_markers(&picture, &quads, cells, &known);
        let Some(marker) = marker_size(&markers) else {
            continue;
        };
        for cols in 3..=MOST {
            for legacy in [false, true] {
                let board = Board {
                    cols,
                    rows: MOST,
                    square_mm: 1.0,
                    marker_mm: marker,
                    cells,
                    dict: String::new(),
                    fixes: 0,
                    codes: Vec::new(),
                    legacy,
                };
                let placed = place(&board, &markers);
                let last = placed.iter().map(|p| p.square[1]).max().unwrap_or(0);
                let found = Found {
                    cols,
                    rows: last + 1,
                    cells,
                    legacy,
                    marker,
                };
                guesses.push((placed.len(), found));
            }
        }
    }
    guesses.sort_by_key(|g| std::cmp::Reverse(g.0));
    let [(most, best), (next, _), ..] = guesses[..] else {
        return None;
    };
    // The older layout only differs on boards with an even number of rows
    let whole = best.rows >= 3 && !(best.legacy && best.rows % 2 == 1);
    (most >= MIN_MARKERS && most >= next + MARGIN && whole).then_some(best)
}

/// As a part of a square's side. Markers with numbers in a row are next to each other, two
/// squares apart, whatever the board, unless a new row starts between them.
fn marker_size(markers: &[Marker]) -> Option<f64> {
    if markers.len() < MIN_MARKERS {
        return None;
    }
    let mut apart: Vec<f64> = Vec::new();
    for a in markers {
        for b in markers.iter().filter(|b| b.id == a.id + 1) {
            // Halfway between what either marker says, so that perspective cancels out
            let (Some(to), Some(back)) = (a.sides_to(b), b.sides_to(a)) else {
                continue;
            };
            let level = to.y.abs() < 0.3 && back.y.abs() < 0.3;
            if level && to.x > 2.0 && back.x < -2.0 {
                apart.push((to.x * -back.x).sqrt());
            }
        }
    }
    apart.sort_unstable_by(f64::total_cmp);
    let middle = apart.get(apart.len() / 2)?;
    let size = 2.0 / middle;
    (0.3..0.97).contains(&size).then_some(size)
}

#[cfg(test)]
mod tests {
    use super::super::render::Renderer;
    use super::*;
    use crate::camera::{SENSOR_H, SENSOR_W};
    use lodestone_napa::Camera;
    use nalgebra::Vector3;

    fn board(cols: usize, rows: usize, sizes: [f64; 2], dict: &str, legacy: bool) -> Board {
        let mut b = Board::new(cols, rows, sizes[0], sizes[1], dict).unwrap();
        b.legacy = legacy;
        b
    }

    #[test]
    fn tells_boards_apart() {
        let lens = Camera::new([800.0, 802.0], [652.0, 391.0], &[-0.3, 0.1, 0.0, 0.0]).unwrap();
        for b in [
            board(11, 8, [24.0, 18.0], "DICT_5X5_250", false),
            board(11, 8, [24.0, 18.0], "DICT_6X6_100", true),
            board(10, 8, [24.0, 17.0], "DICT_4X4_50", false),
            board(12, 9, [22.0, 17.6], "DICT_5X5_100", false),
            board(19, 13, [19.0, 14.0], "DICT_4X4_250", false),
        ] {
            let mut renderer = Renderer::new(&b, &lens);
            for (turn, x) in [([0.0, 0.0, 4.0], 0.0), ([25.0, -20.0, 190.0], 10.0)] {
                let image = renderer.picture(turn, Vector3::new(x, 0.0, 430.0));
                let what = format!("{}x{} {} {turn:?}", b.cols, b.rows, b.cells);
                let f = detect(&image, SENSOR_W as usize).expect(&what);
                let want = Found {
                    cols: b.cols,
                    rows: b.rows,
                    cells: b.cells,
                    legacy: b.legacy,
                    marker: b.marker_mm / b.square_mm,
                };
                assert!(f.agrees(&want), "{what}: {f:?}");
                assert!((f.marker - want.marker).abs() < 0.03, "{what}: {f:?}");
            }
            // Too little of it to be sure of anything but its rows, at most
            let image = renderer.picture([0.0; 3], Vector3::new(-330.0, 0.0, 330.0));
            if let Some(f) = detect(&image, SENSOR_W as usize) {
                assert_eq!((f.cols, f.legacy), (b.cols, b.legacy), "{f:?}");
            }
        }
    }

    #[test]
    fn no_board() {
        let mut seed = 7u32;
        let noise = std::iter::repeat_with(|| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        });
        let image: Vec<u8> = noise.take((SENSOR_W * SENSOR_H) as usize).collect();
        assert_eq!(detect(&image, SENSOR_W as usize), None);
        assert_eq!(detect(&vec![90; image.len()], SENSOR_W as usize), None);
    }
}
