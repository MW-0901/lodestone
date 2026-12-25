//! OpenCV's pinhole camera model with lens distortion, without the tilted-sensor terms.
//!
//! Ported from OpenCV 5.0.0 (`undistortPoints`, `projectPoints`); see `licenses/opencv/CALIB`.

use std::fmt;

use nalgebra::{Matrix2x3, Vector2, Vector3};

/// `undistortPoints`' default iteration count. NAPA's solvers get their points from it, so more
/// iterations would give other poses on a strongly distorted lens.
const UNDISTORT_ITERATIONS: usize = 5;

/// A calibrated camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    fx: f64,
    fy: f64,
    cx: f64,
    cy: f64,
    /// k1, k2, p1, p2, k3, k4, k5, k6, s1, s2, s3, s4
    k: [f64; 12],
}

/// Why a calibration was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CameraError(&'static str);

impl fmt::Display for CameraError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid camera calibration: {}", self.0)
    }
}

impl std::error::Error for CameraError {}

impl Camera {
    /// Focal lengths and principal point in pixels, and OpenCV distortion coefficients
    /// (k1, k2, p1, p2\[, k3\[, k4, k5, k6\[, s1, s2, s3, s4\]\]\]) or none.
    pub fn new(
        [fx, fy]: [f64; 2],
        [cx, cy]: [f64; 2],
        distortion: &[f64],
    ) -> Result<Self, CameraError> {
        if !matches!(distortion.len(), 0 | 4 | 5 | 8 | 12) {
            return Err(CameraError(
                "distortion must have 0, 4, 5, 8 or 12 coefficients",
            ));
        }
        if ![fx, fy, cx, cy]
            .iter()
            .chain(distortion)
            .all(|v| v.is_finite())
        {
            return Err(CameraError("every value must be finite"));
        }
        if fx <= 0.0 || fy <= 0.0 {
            return Err(CameraError("focal lengths must be positive"));
        }
        let mut k = [0.0; 12];
        k[..distortion.len()].copy_from_slice(distortion);
        Ok(Self { fx, fy, cx, cy, k })
    }

    /// The undistorted ray through a pixel, as `[x / z, y / z]`.
    pub fn undistort(&self, [u, v]: [f64; 2]) -> [f64; 2] {
        let k = &self.k;
        let x0 = (u - self.cx) * (1.0 / self.fx);
        let y0 = (v - self.cy) * (1.0 / self.fy);
        if k.iter().all(|&c| c == 0.0) {
            return [x0, y0];
        }
        let (mut x, mut y) = (x0, y0);
        for _ in 0..UNDISTORT_ITERATIONS {
            let r2 = x * x + y * y;
            let scale = (1.0 + ((k[7] * r2 + k[6]) * r2 + k[5]) * r2)
                / (1.0 + ((k[4] * r2 + k[1]) * r2 + k[0]) * r2);
            if scale < 0.0 {
                return [x0, y0]; // outside the model's range
            }
            let dx = 2.0 * k[2] * x * y + k[3] * (r2 + 2.0 * x * x) + k[8] * r2 + k[9] * r2 * r2;
            let dy = k[2] * (r2 + 2.0 * y * y) + 2.0 * k[3] * x * y + k[10] * r2 + k[11] * r2 * r2;
            (x, y) = ((x0 - dx) * scale, (y0 - dy) * scale);
        }
        [x, y]
    }

    /// The pixel of a point in the OpenCV camera frame. Meaningless for points behind it.
    pub fn project(&self, p: &Vector3<f64>) -> Vector2<f64> {
        let z = if p.z != 0.0 { 1.0 / p.z } else { 1.0 };
        let (x, y) = (p.x * z, p.y * z);
        let k = &self.k;
        let r2 = x * x + y * y;
        let (r4, r6) = (r2 * r2, r2 * r2 * r2);
        let (a1, a2, a3) = (2.0 * x * y, r2 + 2.0 * x * x, r2 + 2.0 * y * y);
        let radial = (1.0 + k[0] * r2 + k[1] * r4 + k[4] * r6)
            * (1.0 / (1.0 + k[5] * r2 + k[6] * r4 + k[7] * r6));
        let xd = x * radial + k[2] * a1 + k[3] * a2 + k[8] * r2 + k[9] * r4;
        let yd = y * radial + k[2] * a3 + k[3] * a1 + k[10] * r2 + k[11] * r4;
        Vector2::new(xd * self.fx + self.cx, yd * self.fy + self.cy)
    }

    /// `project`, and the pixel's derivative with respect to the point.
    pub fn project_with_jacobian(&self, p: &Vector3<f64>) -> (Vector2<f64>, Matrix2x3<f64>) {
        let z = if p.z != 0.0 { 1.0 / p.z } else { 1.0 };
        let (x, y) = (p.x * z, p.y * z);
        let k = &self.k;
        let r2 = x * x + y * y;
        let r4 = r2 * r2;
        let num = 1.0 + k[0] * r2 + k[1] * r4 + k[4] * r4 * r2;
        let inv = 1.0 / (1.0 + k[5] * r2 + k[6] * r4 + k[7] * r4 * r2);
        let radial = num * inv;
        // d(radial)/d(r2)
        let slope = (k[0] + 2.0 * k[1] * r2 + 3.0 * k[4] * r4) * inv
            - num * inv * inv * (k[5] + 2.0 * k[6] * r2 + 3.0 * k[7] * r4);
        let (sx, sy) = (k[8] + 2.0 * r2 * k[9], k[10] + 2.0 * r2 * k[11]);

        // Derivatives of the distorted ray with respect to x and y.
        let xx = radial + 2.0 * x * x * slope + 2.0 * k[2] * y + 6.0 * k[3] * x + 2.0 * x * sx;
        let xy = 2.0 * x * y * slope + 2.0 * k[2] * x + 2.0 * k[3] * y + 2.0 * y * sx;
        let yx = 2.0 * x * y * slope + 2.0 * k[2] * x + 2.0 * k[3] * y + 2.0 * x * sy;
        let yy = radial + 2.0 * y * y * slope + 6.0 * k[2] * y + 2.0 * k[3] * x + 2.0 * y * sy;
        let (fx, fy) = (self.fx * z, self.fy * z);
        let jacobian = Matrix2x3::new(
            fx * xx,
            fx * xy,
            -fx * (xx * x + xy * y),
            fy * yx,
            fy * yy,
            -fy * (yx * x + yy * y),
        );
        (self.project(p), jacobian)
    }
}
