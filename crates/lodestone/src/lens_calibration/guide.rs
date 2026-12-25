//! Where to hold the board next.
use super::fit::Pose;
use crate::camera::{SENSOR_H, SENSOR_W};
use crate::charuco::Corner;

/// The picture's ninths: column and row, each 0 to 2. The corners come first, since they say the
/// most about the lens and are the easiest to miss.
const PLACES: [([usize; 2], &str); 9] = [
    ([0, 0], "top left"),
    ([2, 0], "top right"),
    ([0, 2], "bottom left"),
    ([2, 2], "bottom right"),
    ([0, 1], "left"),
    ([2, 1], "right"),
    ([1, 0], "top"),
    ([1, 2], "bottom"),
    ([1, 1], "middle"),
];
/// Sides that can be closer to the camera, as in the picture.
const SIDES: [&str; 4] = ["left", "right", "top", "bottom"];
/// Views tilted each way that are enough.
const ENOUGH: usize = 4;
const TILTED_DEG: f64 = 15.0;
/// Corners that make a view count for a ninth.
const MIN_CORNERS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Next {
    place: usize,
    closer: Option<usize>,
}

/// Only depends on the views so far, so that it doesn't change while someone follows it.
pub fn next(views: &[Vec<Corner>], poses: &[Option<Pose>]) -> Next {
    let mut seen = [0; PLACES.len()];
    for view in views {
        for (n, (at, _)) in seen.iter_mut().zip(PLACES) {
            let inside = |c: &&Corner| {
                let ninth = |v: f64, size: u32| ((v / f64::from(size) * 3.0) as usize).min(2);
                [ninth(c.at[0], SENSOR_W), ninth(c.at[1], SENSOR_H)] == at
            };
            *n += usize::from(view.iter().filter(inside).count() >= MIN_CORNERS);
        }
    }
    let mut tilted = [0; SIDES.len()];
    for pose in poses
        .iter()
        .flatten()
        .filter(|p| p.tilt_deg() >= TILTED_DEG)
    {
        let [right, bottom] = pose.lean();
        let side = match right.abs() > bottom.abs() {
            true => usize::from(right > 0.0),
            false => 2 + usize::from(bottom > 0.0),
        };
        tilted[side] += 1;
    }
    let least = |counts: &[usize]| (0..counts.len()).min_by_key(|&i| counts[i]).unwrap_or(0);
    let side = least(&tilted);
    Next {
        place: least(&seen),
        closer: (tilted[side] < ENOUGH).then_some(side),
    }
}

impl Next {
    pub fn text(&self) -> String {
        let place = PLACES[self.place].1;
        match self.closer {
            Some(side) => {
                let side = SIDES[side];
                format!("Next: {place} of the picture, with the board's {side} side tilted closer")
            }
            None => format!("Next: {place} of the picture, at any tilt"),
        }
    }

    /// Left, top, right and bottom in the picture.
    pub fn area(&self) -> [usize; 4] {
        let [x, y] = PLACES[self.place].0;
        let (w, h) = (SENSOR_W as usize, SENSOR_H as usize);
        [x * w / 3, y * h / 3, (x + 1) * w / 3, (y + 1) * h / 3]
    }
}

#[cfg(test)]
mod tests {
    use super::super::fit::{View, pose};
    use super::*;
    use lodestone_napa::Camera;
    use nalgebra::{Rotation3, Vector3};

    #[test]
    fn asks_for_what_is_missing() {
        let first = next(&[], &[]);
        assert_eq!(
            first.text(),
            "Next: top left of the picture, with the board's left side tilted closer"
        );
        assert_eq!(first.area(), [0, 0, 426, 266]);

        // Turned so that its left side is closer
        let lens = [800.0, 800.0, 640.0, 400.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let camera = Camera::new([800.0, 800.0], [640.0, 400.0], &lens[4..]).unwrap();
        let r = Rotation3::from_axis_angle(&Vector3::y_axis(), -0.5);
        let at = |x: f64, y: f64| r * Vector3::new(x, y, 0.0) + Vector3::new(-300.0, -180.0, 500.0);
        assert!(at(-50.0, 0.0).z < at(50.0, 0.0).z);
        let board: Vec<[f64; 2]> = (0..25)
            .map(|i| {
                [
                    f64::from(i % 5) * 20.0 - 40.0,
                    f64::from(i / 5) * 20.0 - 40.0,
                ]
            })
            .collect();
        let project = |b: &[f64; 2]| camera.project(&at(b[0], b[1])).into();
        let seen: Vec<[f64; 2]> = board.iter().map(project).collect();
        let corners = seen.iter().enumerate();
        let corners: Vec<Corner> = corners.map(|(id, &at)| Corner { id, at }).collect();
        let tilted = pose(&View { board, seen }, &lens);
        assert_eq!(
            next(&[corners], &[tilted]).text(),
            "Next: top right of the picture, with the board's right side tilted closer"
        );
        assert_eq!(
            next(&[], &[None, tilted, tilted]).closer,
            Some(1),
            "the left was closer twice"
        );
    }
}
