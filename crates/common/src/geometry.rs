//! Rotations and rigid transforms (WPILib axes: x forward, y left, z up).

use std::f64::consts::PI;

use nalgebra::{Matrix3, Matrix4, Vector3};

/// Robot pose on the field: meters and radians, in WPILib 2027's coordinates: from the
/// center of the field, with +X toward the blue alliance.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose2d {
    pub x: f64,
    pub y: f64,
    pub theta: f64,
}

impl Pose2d {
    pub fn new(x: f64, y: f64, theta: f64) -> Self {
        Self { x, y, theta }
    }

    pub fn to_matrix(self) -> Matrix4<f64> {
        transform(&rot_z(self.theta), &Vector3::new(self.x, self.y, 0.0))
    }

    /// This pose followed by the robot-frame motion `d`.
    pub fn compose(self, d: Pose2d) -> Pose2d {
        let (s, c) = self.theta.sin_cos();
        Pose2d {
            x: self.x + c * d.x - s * d.y,
            y: self.y + s * d.x + c * d.y,
            theta: wrap(self.theta + d.theta),
        }
    }

    /// The motion `d` for which `self.compose(d) == b`.
    pub fn relative_to(self, b: Pose2d) -> Pose2d {
        let (s, c) = self.theta.sin_cos();
        let (dx, dy) = (b.x - self.x, b.y - self.y);
        Pose2d {
            x: c * dx + s * dy,
            y: -s * dx + c * dy,
            theta: wrap(b.theta - self.theta),
        }
    }
}

/// Angle wrapped to [-pi, pi).
pub fn wrap(a: f64) -> f64 {
    (a + PI).rem_euclid(2.0 * PI) - PI
}

pub fn rot_x(a: f64) -> Matrix3<f64> {
    let (s, c) = a.sin_cos();
    Matrix3::new(1.0, 0.0, 0.0, 0.0, c, -s, 0.0, s, c)
}

pub fn rot_y(a: f64) -> Matrix3<f64> {
    let (s, c) = a.sin_cos();
    Matrix3::new(c, 0.0, s, 0.0, 1.0, 0.0, -s, 0.0, c)
}

pub fn rot_z(a: f64) -> Matrix3<f64> {
    let (s, c) = a.sin_cos();
    Matrix3::new(c, -s, 0.0, s, c, 0.0, 0.0, 0.0, 1.0)
}

pub fn transform(r: &Matrix3<f64>, t: &Vector3<f64>) -> Matrix4<f64> {
    let mut m = Matrix4::identity();
    m.fixed_view_mut::<3, 3>(0, 0).copy_from(r);
    m.fixed_view_mut::<3, 1>(0, 3).copy_from(t);
    m
}

pub fn rotation(t: &Matrix4<f64>) -> Matrix3<f64> {
    t.fixed_view::<3, 3>(0, 0).into_owned()
}

pub fn translation(t: &Matrix4<f64>) -> Vector3<f64> {
    t.fixed_view::<3, 1>(0, 3).into_owned()
}

/// Inverse of a rotation + translation.
pub fn rigid_inverse(t: &Matrix4<f64>) -> Matrix4<f64> {
    let r = rotation(t).transpose();
    transform(&r, &(-r * translation(t)))
}

/// Robot-to-camera 4x4 transform (WPILib axes) from Limelight-style mount values.
///
/// Limelight convention: +right, +pitch up. WPILib: +Y left, +pitch down.
/// VERIFY: yaw is taken as counter-clockwise positive (same as WPILib).
pub fn limelight_mount_to_robot_to_camera(
    forward: f64,
    right: f64,
    up: f64,
    roll_deg: f64,
    pitch_up_deg: f64,
    yaw_deg: f64,
) -> Matrix4<f64> {
    let r = rot_z(yaw_deg.to_radians())
        * rot_y((-pitch_up_deg).to_radians())
        * rot_x(roll_deg.to_radians());
    transform(&r, &Vector3::new(forward, -right, up))
}
