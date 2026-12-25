//! Each tag's own pose, from its four corners.
//!
//! Ported from Lodestone's `_LeanSingle`, which gives the results of NAPA's
//! `SingleTagPoseSolver.solve_many`.

use nalgebra::{Matrix4, Vector2, Vector3};

use crate::geometry::{Pose, invert_transform};
use crate::{Camera, Detection, ippe};

/// A square tag's two possible poses, best fit first.
///
/// Seen nearly head-on or from far away the two fit about equally well, so which comes first is
/// decided by corner noise. Pick by something else, such as the robot's heading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SingleTagPose {
    pub tag_id: i32,
    /// OpenCV camera from tag. Tag axes: +X right, +Y up, +Z out of the face.
    pub pose: Pose,
    /// RMS reprojection error per image axis, in pixels, as OpenCV reports it.
    pub error: f64,
    /// The mirror solution and its error. `None` if it lies behind the camera.
    pub alternative: Option<(Pose, f64)>,
    /// Camera to tag center, in meters.
    pub distance: f64,
}

impl SingleTagPose {
    /// The camera's pose in the field (WPILib axes) for each solution, best fit first, given
    /// where the tag is.
    pub fn field_to_camera(
        &self,
        field_to_tag: &Matrix4<f64>,
    ) -> (Matrix4<f64>, Option<Matrix4<f64>>) {
        let place = |pose: &Pose| field_to_tag * invert_transform(&pose.to_wpilib());
        (
            place(&self.pose),
            self.alternative.as_ref().map(|(pose, _)| place(pose)),
        )
    }
}

/// Solves tags one at a time.
#[derive(Clone, Copy, Debug)]
pub struct SingleTagSolver {
    tag_size: f64,
    max_error: f64,
}

impl SingleTagSolver {
    /// `tag_size` is the side of the black square in meters. Tags that fit worse than
    /// `max_error` pixels are refused; Lodestone uses 5.
    pub fn new(tag_size: f64, max_error: f64) -> Self {
        Self {
            tag_size,
            max_error,
        }
    }

    /// `None` if no solution is in front of the camera and within the error limit.
    pub fn solve(&self, detection: &Detection, camera: &Camera) -> Option<SingleTagPose> {
        let corners = &detection.corners;
        if !corners.as_flattened().iter().all(|v| v.is_finite()) {
            return None;
        }
        let half = self.tag_size / 2.0;
        let rays = corners.map(|c| Vector2::from(camera.undistort(c)));
        let mut solutions = ippe::solve_square(&rays, half)?.map(|pose| {
            let error = square_error(&pose, half, corners, camera);
            let ok = pose.is_finite() && error.is_finite() && pose.translation.z > 0.0;
            ok.then_some((pose, error))
        });
        let better = match &solutions {
            [Some((_, a)), Some((_, b))] => b < a,
            [first, _] => first.is_none(),
        };
        if better {
            solutions.swap(0, 1);
        }
        let [best, alternative] = solutions;
        let (pose, error) = best.filter(|(_, error)| *error <= self.max_error)?;
        Some(SingleTagPose {
            tag_id: detection.id,
            pose,
            error,
            alternative,
            distance: pose.translation.norm(),
        })
    }
}

fn square_error(pose: &Pose, half: f64, corners: &[[f64; 2]; 4], camera: &Camera) -> f64 {
    let square = [[-half, half], [half, half], [half, -half], [-half, -half]];
    let sum: f64 = square
        .iter()
        .zip(corners)
        .map(|(&[x, y], &corner)| {
            let pixel = camera.project(&pose.apply(&Vector3::new(x, y, 0.0)));
            (pixel - Vector2::from(corner)).norm_squared()
        })
        .sum();
    (sum / 8.0).sqrt()
}
