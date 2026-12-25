//! Behavior the Python reference can't check.

use lodestone_napa::{
    Camera, Detection, Detector, DetectorOptions, Error, GrayImage, NOTICES, SingleTagSolver,
};
use nalgebra::{Matrix3, Vector3};

fn camera(distortion: &[f64]) -> Camera {
    Camera::new([763.0, 763.0], [639.5, 399.5], distortion).unwrap()
}

#[test]
fn bad_input_is_refused() {
    assert!(GrayImage::new(&[0; 100], 10, 10, 10).is_ok());
    // The last row needn't be padded.
    assert!(GrayImage::new(&[0; 118], 10, 10, 12).is_ok());
    for (len, width, height, stride) in [
        (99, 10, 10, 10),
        (117, 10, 10, 12),
        (100, 10, 10, 9),
        (0, 0, 0, 0),
        (100, 10, 0, 10),
        (100, 10, 2, usize::MAX),
        (40_000, 40_000, 1, 40_000),
    ] {
        let image = GrayImage::new(&[0; 40_000][..len], width, height, stride);
        assert!(
            matches!(image, Err(Error::InvalidImage(_))),
            "{len} {width} {height} {stride}"
        );
    }
    for options in [
        DetectorOptions {
            min_tag_px: 7,
            ..Default::default()
        },
        DetectorOptions {
            max_hamming: 4,
            ..Default::default()
        },
        DetectorOptions {
            min_contrast: 0,
            ..Default::default()
        },
        DetectorOptions {
            min_border_cells: 29,
            ..Default::default()
        },
        DetectorOptions {
            sharpening: f64::NAN,
            ..Default::default()
        },
        DetectorOptions {
            max_detections: 0,
            ..Default::default()
        },
    ] {
        assert!(
            matches!(Detector::new(options), Err(Error::InvalidOption(_))),
            "{options:?}"
        );
    }
    assert!(Camera::new([700.0, 700.0], [1.0, 1.0], &[0.0; 3]).is_err());
    assert!(Camera::new([0.0, 700.0], [1.0, 1.0], &[]).is_err());
}

#[test]
fn tiny_and_blank_images_have_no_tags() {
    let mut detector = Detector::new(DetectorOptions {
        min_tag_px: 8,
        ..Default::default()
    })
    .unwrap();
    for (width, height) in [(1, 1), (15, 200), (16, 16), (17, 23), (640, 480)] {
        let pixels = vec![128; width * height];
        let image = GrayImage::new(&pixels, width, height, width).unwrap();
        assert_eq!(detector.detect(image).unwrap(), []);
    }
}

#[test]
fn a_detector_can_move_to_another_thread() {
    let mut detector = Detector::new(DetectorOptions::default()).unwrap();
    let image = [0; 32 * 32];
    std::thread::spawn(move || {
        assert!(
            detector
                .detect(GrayImage::new(&image, 32, 32, 32).unwrap())
                .unwrap()
                .is_empty()
        );
    })
    .join()
    .unwrap();
}

/// OpenCV returns NaN for some of these views, because of rounding.
#[test]
fn exactly_head_on_tags_are_solved() {
    let half = 0.0825;
    let solver = SingleTagSolver::new(2.0 * half, 5.0);
    for i in 0..2000 {
        let z = 0.3 + 0.004 * f64::from(i);
        let s = 763.0 * half / z;
        let corners = [[-s, -s], [s, -s], [s, s], [-s, s]].map(|[x, y]| [639.5 + x, 399.5 + y]);
        let detection = Detection {
            corners,
            ..Default::default()
        };
        let pose = solver.solve(&detection, &camera(&[])).unwrap();
        assert!(
            (pose.pose.translation - Vector3::new(0.0, 0.0, z)).norm() < 1e-7 * z,
            "{pose:?}"
        );
        assert!(pose.error < 1e-4 && pose.alternative.is_some(), "{pose:?}");
        // Facing the camera, the tag's x axis points right and its z axis back at the camera.
        // Rounding in 1 - |column|^2 leaves an error of about sqrt(epsilon).
        let facing = Matrix3::from_diagonal(&Vector3::new(1.0, -1.0, -1.0));
        assert!((pose.pose.rotation - facing).norm() < 3e-7, "{pose:?}");
    }
}

#[test]
fn unusable_corners_have_no_pose() {
    let solver = SingleTagSolver::new(0.165, 5.0);
    let line = [[1.0, 1.0], [2.0, 2.0], [3.0, 3.0], [4.0, 4.0]];
    let nan = [[f64::NAN, 1.0], [2.0, 1.0], [2.0, 2.0], [1.0, 2.0]];
    for corners in [[[0.0; 2]; 4], line, nan] {
        let detection = Detection {
            corners,
            ..Default::default()
        };
        assert_eq!(solver.solve(&detection, &camera(&[])), None);
    }
}

#[test]
fn undistort_inverts_project() {
    let camera = camera(&[0.05, -0.12, 0.0006, -0.0004, 0.04]);
    for (x, y) in [(0.0, 0.0), (0.3, -0.2), (-0.5, 0.4)] {
        let pixel = camera.project(&Vector3::new(2.0 * x, 2.0 * y, 2.0));
        let [u, v] = camera.undistort(pixel.into());
        // Five iterations, as OpenCV does.
        assert!(
            (u - x).abs() < 1e-4 && (v - y).abs() < 1e-4,
            "{x} {y}: {u} {v}"
        );
    }
}

#[test]
fn notices_name_every_source() {
    for name in [
        "Zachary Wilson",
        "University of Michigan",
        "Toby Collins",
        "George Terzakis",
        "Intel",
        "Apache",
    ] {
        assert!(NOTICES.contains(name), "{name}");
    }
}
