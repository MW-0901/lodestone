//! The settings schema: the single source of truth for every user-facing setting
//! (type, default, range, unit, whether it applies live or needs a pipeline restart,
//! and which UI page it's on).

use std::sync::LazyLock;

use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Float,
    Int,
    Bool,
    Str,
    IntList,
    Choice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Apply {
    /// The running pipeline picks it up.
    Live,
    /// Takes effect the next time the pipeline starts.
    Restart,
}

/// Which cameras a setting is for, and so where it goes in a repository of settings. See
/// [`crate::config_folder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Normally the same on every camera.
    Shared,
    /// Where this camera is and how its sensor behaves.
    Camera,
    /// Measured on this camera's lens.
    Lens,
    /// About the computer it runs on: never leaves it.
    Device,
}

fn scope(key: &str) -> Scope {
    match key {
        "video_device" | "subdev" | "data_dir" | "cpu_core" | "realtime" | "camera_backend"
        | "competition_lock" => Scope::Device,
        // The name of the camera's file, so it isn't in it
        "device_name" => Scope::Device,
        "fx" | "fy" | "cx" | "cy" | "intrinsics_calibrated" => Scope::Lens,
        "latch_offset_us" | "ts_offset_us" => Scope::Camera,
        _ if key.starts_with("dist_") => Scope::Lens,
        _ if key.starts_with("mount_") => Scope::Camera,
        _ => Scope::Shared,
    }
}

/// One schema entry; serializes to what the web UI reads.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Setting {
    pub key: &'static str,
    pub page: &'static str,
    pub section: &'static str,
    pub label: &'static str,
    pub default: Value,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub help: &'static str,
    pub unit: &'static str,
    // Numbers as JSON values: the UI shows 10 and 10.0 differently
    pub min: Option<Value>,
    pub max: Option<Value>,
    pub step: Option<Value>,
    pub apply: Apply,
    #[serde(rename = "adv")]
    pub advanced: bool,
    pub choices: Option<Vec<Value>>,
    pub scope: Scope,
}

/// Every setting, in the order the UI shows them.
pub fn schema() -> &'static [Setting] {
    static SCHEMA: LazyLock<Vec<Setting>> = LazyLock::new(build_schema);
    &SCHEMA
}

pub fn setting(key: &str) -> Option<&'static Setting> {
    schema().iter().find(|s| s.key == key)
}

/// Rust types a setting can have.
trait Field: Sized {
    fn to_value(&self) -> Value;
    fn from_value(v: Value) -> Option<Self>;
}

macro_rules! field_types {
    ($($t:ty),*) => {$(
        impl Field for $t {
            fn to_value(&self) -> Value {
                Value::from(self.clone())
            }
            fn from_value(v: Value) -> Option<Self> {
                serde_json::from_value(v).ok()
            }
        }
    )*};
}
field_types!(f64, i64, bool, String, Vec<i64>);

fn choices<const N: usize>(values: [impl Into<Value>; N]) -> Option<Vec<Value>> {
    Some(values.into_iter().map(Into::into).collect())
}

fn charuco_dicts() -> Option<Vec<Value>> {
    let name = |n, k| Value::from(format!("DICT_{n}X{n}_{k}"));
    Some(
        [4, 5, 6]
            .iter()
            .flat_map(|n| [50, 100, 250, 1000].map(|k| name(n, k)))
            .collect(),
    )
}

macro_rules! limit {
    () => {
        None
    };
    ($v:expr) => {
        Some(Value::from($v))
    };
}

macro_rules! is_advanced {
    (basic) => {
        false
    };
    (advanced) => {
        true
    };
}

/// `key: type = default, kind, apply, level, page, section, label, unit,
/// [min, max, step], choices, help;`
macro_rules! settings {
    ($($key:ident: $ty:ty = $default:expr, $kind:ident, $apply:ident, $level:ident,
       $page:literal, $section:literal, $label:literal, $unit:literal,
       [$($min:expr, $max:expr, $step:expr)?], $choices:expr, $help:literal;)*) => {
        /// A value for every setting; `default()` is the schema's defaults.
        #[derive(Clone, Debug, PartialEq)]
        pub struct Settings {
            $(#[doc = $label] pub $key: $ty,)*
        }

        impl Default for Settings {
            fn default() -> Self {
                Self { $($key: $default,)* }
            }
        }

        impl Settings {
            pub fn get(&self, key: &str) -> Option<Value> {
                match key {
                    $(stringify!($key) => Some(Field::to_value(&self.$key)),)*
                    _ => None,
                }
            }

            /// False if there's no such setting or `v` has the wrong type for it.
            pub(super) fn set_validated(&mut self, key: &str, v: Value) -> bool {
                match key {
                    $(stringify!($key) => match Field::from_value(v) {
                        Some(v) => {
                            self.$key = v;
                            true
                        }
                        None => false,
                    },)*
                    _ => false,
                }
            }
        }

        fn build_schema() -> Vec<Setting> {
            let defaults = Settings::default();
            vec![$(Setting {
                key: stringify!($key),
                page: $page,
                section: $section,
                label: $label,
                default: Field::to_value(&defaults.$key),
                kind: Kind::$kind,
                help: $help,
                unit: $unit,
                min: limit!($($min)?),
                max: limit!($($max)?),
                step: limit!($($step)?),
                apply: Apply::$apply,
                advanced: is_advanced!($level),
                choices: $choices,
                scope: scope(stringify!($key)),
            },)*]
        }
    };
}

settings! {
    // ---- Device ----
    video_device: String = "/dev/video0".into(),
        Str, Restart, basic, "cam", "Device", "Video capture node", "", [], None,
        "V4L2 capture device for the strip stream.";
    subdev: String = "/dev/v4l-subdev2".into(),
        Str, Restart, basic, "cam", "Device", "Sensor subdevice", "", [], None,
        "Sensor control node (strip position, exposure, gain).";

    // ---- Image ----
    exposure_lines: i64 = 100,
        Int, Live, basic, "cam", "Image", "Exposure", "lines", [10, 300, 1], None,
        "Sensor rows of exposure (7.99 µs each). Shorter = less motion blur, darker.";
    analog_gain: i64 = 16,
        Int, Live, basic, "cam", "Image", "Analog gain", "", [16, 248, 1], None,
        "Sensor analog gain register. 16 = 1×, 32 = 2×. Raise until tags read at range.";

    // ---- Strip ----
    strip_pin: bool = false,
        Bool, Live, basic, "cam", "Strip", "Pin strip", "", [], None,
        "Hold the strip at a fixed row instead of letting the tracker move it (sweep, \
         re-acquire, tracking), so the image stays put while tuning exposure and gain. Poses \
         are still computed when a tag is in the strip, but the strip won't follow it: turn \
         this off before driving.";
    strip_pin_y: i64 = 250,
        Int, Live, basic, "cam", "Strip", "Pinned strip top row", "rows", [0, 500, 1], None,
        "Top sensor row of the pinned strip (0 = top of the image, 250 = centered, 500 = \
         bottom).";

    // ---- Timing ----
    vblank_rows: i64 = 54,
        Int, Restart, advanced, "cam", "Timing", "Vertical blanking", "rows", [51, 400, 1], None,
        "Blank rows between frames. Sets the frame rate with the 300-row strip (54 = 353 \
         fps). The OV9281 needs at least 51: at 50 or less the image is crushed to black.";
    hold_mode: i64 = 2,
        Choice, Restart, advanced, "cam", "Timing", "Strip move hold mode", "", [], choices([0, 1, 2]),
        "How the driver applies strip moves. 2: group launch, 2.06 ms (default): \
         takes effect at the same moment on every camera tested. 0: plain write, 0.86 ms. \
         1: 0x3308 hold, 1.66 ms. With 0 and 1 the moment differs between cameras, so run the \
         latch test.";
    latch_offset_us: f64 = 0.0,
        Float, Restart, advanced, "cam", "Timing", "Latch offset", "µs", [-3000, 5000, 1], None,
        "Frame timestamp minus strip-write completion at which a move takes effect. 0 = the \
         measured value for the hold mode (-373 / -783 / +111 µs for hold 0 / 1 / 2). The \
         latch test measures it.";
    latch_guard_us: f64 = 150.0,
        Float, Restart, advanced, "cam", "Timing", "Latch guard", "µs", [50, 500, 1], None,
        "Frames this close to the latch boundary are dropped as ambiguous.";
    ts_offset_us: f64 = 0.0,
        Float, Restart, advanced, "cam", "Timing", "Timestamp offset", "µs", [-5000, 5000, 1], None,
        "Added to the V4L2 timestamp to get start of readout. -2300 if the driver stamps end \
         of frame.";

    // ---- Lens intrinsics ----
    fx: f64 = 762.722,
        Float, Restart, basic, "calib", "Lens intrinsics", "Focal length fx", "px", [300, 2000, 0.01], None,
        "Pixels. Nominal value is an 80° HFOV guess until calibrated.";
    fy: f64 = 762.722,
        Float, Restart, basic, "calib", "Lens intrinsics", "Focal length fy", "px", [300, 2000, 0.01], None,
        "";
    cx: f64 = 639.5,
        Float, Restart, basic, "calib", "Lens intrinsics", "Principal point cx", "px", [0, 1280, 0.01], None,
        "Full-sensor pixels.";
    cy: f64 = 399.5,
        Float, Restart, basic, "calib", "Lens intrinsics", "Principal point cy", "px", [0, 800, 0.01], None,
        "Full-sensor rows (not strip rows).";
    dist_k1: f64 = 0.0,
        Float, Restart, advanced, "calib", "Lens intrinsics", "Distortion k1", "", [-2, 2, 0.0001], None,
        "";
    dist_k2: f64 = 0.0,
        Float, Restart, advanced, "calib", "Lens intrinsics", "Distortion k2", "", [-2, 2, 0.0001], None,
        "";
    dist_p1: f64 = 0.0,
        Float, Restart, advanced, "calib", "Lens intrinsics", "Distortion p1", "", [-1, 1, 0.0001], None,
        "";
    dist_p2: f64 = 0.0,
        Float, Restart, advanced, "calib", "Lens intrinsics", "Distortion p2", "", [-1, 1, 0.0001], None,
        "";
    dist_k3: f64 = 0.0,
        Float, Restart, advanced, "calib", "Lens intrinsics", "Distortion k3", "", [-2, 2, 0.0001], None,
        "";
    intrinsics_calibrated: bool = false,
        Bool, Restart, basic, "calib", "Lens intrinsics", "Lens calibrated", "", [], None,
        "Turn on once real calibration values are entered. Clears the warning.";

    // ---- ChArUco board ----
    charuco_cols: i64 = 11,
        Int, Live, basic, "calib", "ChArUco board", "Squares across", "", [3, 30, 1], None,
        "Board size in squares, long side. Limelight's default board is 11 x 8.";
    charuco_rows: i64 = 8,
        Int, Live, basic, "calib", "ChArUco board", "Squares down", "", [3, 30, 1], None,
        "";
    charuco_square_mm: f64 = 24.0,
        Float, Live, basic, "calib", "ChArUco board", "Square size", "mm", [5, 300, 0.1], None,
        "Measure the printed board. Only the marker/square ratio matters for the lens; \
         absolute size doesn't change fx, fy, cx, cy or distortion.";
    charuco_marker_mm: f64 = 18.0,
        Float, Live, basic, "calib", "ChArUco board", "Marker size", "mm", [3, 250, 0.1], None,
        "Black ArUco marker inside a white square.";
    charuco_dict: String = "DICT_5X5_250".into(),
        Choice, Live, basic, "calib", "ChArUco board", "Marker dictionary", "", [], charuco_dicts(),
        "Limelight's default is 5x5, 250 markers.";
    calib_exposure_lines: i64 = 0,
        Int, Live, basic, "calib", "ChArUco board", "Calibration exposure", "lines", [0, 6000, 1], None,
        "Sensor rows (7.99 µs each) for lens calibration only; 0 = the pipeline's exposure. \
         The board is held still, so this can be much longer than the pipeline's 300-row \
         limit when the room is dim (e.g. 2500 = 20 ms; the full frame slows down to fit).";

    // ---- Translation ----
    mount_from_front: f64 = 0.3429,
        Float, Restart, basic, "mount", "Translation", "Behind front edge", "m", [-1, 2, 0.0001], None,
        "From the front of the frame, without bumpers, straight back to the lens. Negative if \
         the lens sticks out in front.";
    mount_from_left: f64 = 0.3429,
        Float, Restart, basic, "mount", "Translation", "From left edge", "m", [-1, 2, 0.0001], None,
        "From the left side of the frame, seen from behind the robot, straight across to the \
         lens. Negative if the lens sticks out on the left.";
    mount_up: f64 = 0.0,
        Float, Restart, basic, "mount", "Translation", "Up", "m", [0, 2, 0.0001], None,
        "From the floor to the lens, with the robot on its wheels.";

    // ---- Rotation ----
    mount_roll: f64 = 0.0,
        Float, Restart, basic, "mount", "Rotation", "Roll", "°", [-180, 180, 0.01], None,
        "";
    mount_pitch: f64 = 0.0,
        Float, Restart, basic, "mount", "Rotation", "Pitch up", "°", [-90, 90, 0.01], None,
        "";
    mount_yaw: f64 = 0.0,
        Float, Restart, basic, "mount", "Rotation", "Yaw", "°", [-180, 180, 0.01], None,
        "Counter-clockwise positive, from robot forward.";

    // ---- Robot frame: where its center is, seen from the edges ----
    robot_length_m: f64 = 0.6858,
        Float, Restart, basic, "mount", "Robot frame", "Frame length", "m", [0.3, 1.5, 0.0001], None,
        "Front to back, without bumpers. Half of any error here ends up in every pose.";
    robot_width_m: f64 = 0.6858,
        Float, Restart, basic, "mount", "Robot frame", "Frame width", "m", [0.3, 1.5, 0.0001], None,
        "Side to side, without bumpers. Half of any error here ends up in every pose.";
    robot_size_measured: bool = false,
        Bool, Live, basic, "mount", "Robot frame", "Frame size is measured", "", [], None,
        "Turn this on once the length and width are your robot's. Until then they're a typical \
         27 in.";

    // ---- Robot outline (3D view) ----
    bumper_thickness_m: f64 = 0.0826,
        Float, Live, advanced, "mount", "Robot outline (3D view)", "Bumper thickness", "m", [0.0, 0.2, 0.001], None,
        "Frame to bumper face (3.25 in is typical: 2.5 in noodles + 3/4 in plywood).";
    bumper_height_m: f64 = 0.127,
        Float, Live, advanced, "mount", "Robot outline (3D view)", "Bumper height", "m", [0.05, 0.3, 0.001], None,
        "Bumper top minus bottom (5 in).";
    robot_height_m: f64 = 0.6,
        Float, Live, advanced, "mount", "Robot outline (3D view)", "Robot height", "m", [0.1, 1.6, 0.01], None,
        "Drawn as a translucent box above the bumpers.";

    // ---- Field ----
    field_layout: String = "field_2026_rebuilt_welded.csv".into(),
        Choice, Restart, basic, "field", "Field", "Field layout", "", [], choices(["field_2026_rebuilt_welded.csv"]),
        "Tag layout: WPILib .csv / .json, or a Limelight .fmap (import it below).";
    tag_size_m: f64 = 0.1651,
        Float, Restart, advanced, "field", "Field", "Tag size", "m", [0.05, 0.5, 0.0001], None,
        "Black square edge. 6.5 in since 2024.";
    disabled_tags: Vec<i64> = vec![],
        IntList, Live, basic, "field", "Field", "Disabled tags", "", [], None,
        "Detections of these tag IDs are ignored (damaged or moved tags at an event).";

    // ---- Detection ----
    min_tag_px: i64 = 24,
        Int, Restart, basic, "tune", "Detection", "Minimum tag size", "px", [12, 64, 1], None,
        "Smaller finds farther tags but costs time (16 px ≈ 2 ms vs 0.6 ms).";
    track_margin_px: i64 = 24,
        Int, Live, advanced, "tune", "Detection", "Strip edge margin", "px", [8, 64, 1], None,
        "Keep tags this far inside the strip edges.";

    // ---- Tracker ----
    strip_centering: bool = true,
        Bool, Live, basic, "tune", "Tracker", "Center the strip on tags", "", [], None,
        "On: the strip is centered on the tracked tags and recentered once they've used half \
         their room to an edge, so a moving tag has the most room before the next move lands. \
         Off: the legacy behavior, moving only as far as needed to keep tags the edge margin \
         inside (tags enter at an edge and stay near it).";
    alternate_strips: bool = false,
        Bool, Live, basic, "tune", "Tracker", "Alternate between tags", "", [], None,
        "When a useful tag is in view but doesn't fit in the same strip as the others, look at \
         both places in turn, a frame each. Every tag is then seen half as often, but the pose \
         doesn't rest on the first ones alone. Off: stay on the best strip.";

    // ---- Pose solving ----
    max_single_tag_distance_m: f64 = 6.0,
        Float, Live, basic, "tune", "Pose solving", "Max single-tag distance", "m", [2, 10, 0.1], None,
        "Per-tag poses beyond this are dropped.";
    max_multi_only_distance_m: f64 = 5.5,
        Float, Live, basic, "tune", "Pose solving", "Max multi-tag-only distance", "m", [2, 10, 0.1], None,
        "Multi-tag fallback is biased by tag placement error at range.";
    known_heading: String = "record".into(),
        Choice, Live, basic, "tune", "Pose solving", "Heading for a far tag", "", [], choices(["off", "record", "use"]),
        "Work out the position from one tag with the heading the robot sends. record: only save it \
         in recordings, to compare. use: send it when the only tag is over 3 m away, or when \
         there'd be no pose. It's as good as the robot's heading: 1° off is 9 cm at 5 m.";
    max_solve_std_xy_m: f64 = 0.9,
        Float, Live, advanced, "tune", "Pose solving", "Max solve uncertainty", "m", [0.1, 5, 0.01], None,
        "Reject multi-tag fallback solves NAPA rates this uncertain.";
    std_floor_xy_m: f64 = 0.01,
        Float, Live, advanced, "tune", "Pose solving", "Std dev floor, position", "m", [0.001, 0.2, 0.001], None,
        "";
    std_per_m_single: f64 = 0.008,
        Float, Live, advanced, "tune", "Pose solving", "Std dev per meter, single tag", "", [0, 0.1, 0.0005], None,
        "";
    std_single_tag_per_m2: f64 = 0.004,
        Float, Live, advanced, "tune", "Pose solving", "Std dev per meter², single tag", "", [0, 0.05, 0.0005], None,
        "";
    std_per_m_multi: f64 = 0.02,
        Float, Live, advanced, "tune", "Pose solving", "Std dev per meter, multi-tag", "", [0, 0.2, 0.001], None,
        "";
    std_floor_theta_rad: f64 = 0.01,
        Float, Live, advanced, "tune", "Pose solving", "Std dev floor, heading", "rad", [0.001, 0.2, 0.001], None,
        "";

    // ---- Outlier gate ----
    gate_max_speed: f64 = 5.5,
        Float, Live, basic, "tune", "Outlier gate", "Max robot speed", "m/s", [1, 10, 0.1], None,
        "Faster apparent motion between frames is treated as an outlier.";
    gate_max_omega_dps: f64 = 720.0,
        Float, Live, basic, "tune", "Outlier gate", "Max turn rate", "°/s", [90, 2000, 10], None,
        "";
    gate_pos_tol_m: f64 = 0.12,
        Float, Live, advanced, "tune", "Outlier gate", "Position tolerance", "m", [0.02, 0.5, 0.01], None,
        "Plus max speed × frame gap.";
    gate_hdg_tol_deg: f64 = 6.0,
        Float, Live, advanced, "tune", "Outlier gate", "Heading tolerance", "°", [1, 30, 0.5], None,
        "";
    gate_confirm: i64 = 4,
        Int, Live, advanced, "tune", "Outlier gate", "Frames to confirm a jump", "frames", [1, 20, 1], None,
        "";
    gate_new_track_confirm: i64 = 3,
        Int, Live, advanced, "tune", "Outlier gate", "Frames to start a track", "frames", [1, 20, 1], None,
        "";
    gate_stale_ms: f64 = 60.0,
        Float, Live, advanced, "tune", "Outlier gate", "Track goes stale after", "ms", [10, 500, 5], None,
        "";

    // ---- Tracker ----
    move_hysteresis_px: i64 = 16,
        Int, Live, advanced, "tune", "Tracker", "Move hysteresis", "px", [0, 64, 1], None,
        "Don't move the strip for smaller corrections.";
    coast_frames: i64 = 4,
        Int, Live, advanced, "tune", "Tracker", "Coast frames", "frames", [0, 50, 1], None,
        "Frames to keep predicting after losing tags.";
    reacquire_wait_frames: i64 = 3,
        Int, Live, advanced, "tune", "Tracker", "Re-acquire wait", "frames", [1, 50, 1], None,
        "Frames at a targeted strip before sweeping.";
    target_tolerance_px: i64 = 40,
        Int, Live, advanced, "tune", "Tracker", "Target tolerance", "px", [0, 200, 1], None,
        "";
    sweep_positions: Vec<i64> = vec![0, 125, 250, 375, 500],
        IntList, Live, advanced, "tune", "Tracker", "Sweep positions", "", [], None,
        "Strip top rows visited when searching (0–500).";
    max_reacquire_distance_m: f64 = 7.0,
        Float, Live, advanced, "tune", "Tracker", "Max re-acquire distance", "m", [1, 15, 0.1], None,
        "";

    // ---- NetworkTables ----
    team: String = String::new(),
        Str, Restart, basic, "net", "NetworkTables", "Team number or server", "", [], None,
        "Team number (finds the robot at 10.TE.AM.2) or a host/IP.";
    device_name: String = "lodestone".into(),
        Str, Restart, basic, "net", "NetworkTables", "Device name", "", [], None,
        "Topics are published under /lodestone/<name>/.";
    udp_port: i64 = 5809,
        Int, Restart, basic, "net", "NetworkTables", "UDP measurement port", "", [0, 65535, 1], None,
        "Measurements are also sent as UDP datagrams to the robot (the NT server's address) \
         on this port: NetworkTables adds 0-5 ms. The robot uses whichever copy arrives \
         first. 0 = NetworkTables only. FRC team ports are 5800-5810.";

    // ---- Comparison ----
    limelight_name: String = "limelight".into(),
        Str, Live, basic, "net", "Comparison", "Limelight to compare", "", [], None,
        "NT table of the Limelight shown on the field view. Empty = off.";

    // ---- Telemetry ----
    telemetry: bool = true,
        Bool, Restart, basic, "system", "Telemetry", "Record telemetry", "", [], None,
        "Every frame, detection, robot pose, event and 1 Hz system stats, in a session folder \
         under the data folder. ~3 MB/min plus snapshots. Read one with \
         lodestone report.";
    data_dir: String = "~/lodestone-data".into(),
        Str, Restart, basic, "system", "Telemetry", "Data folder", "", [], None,
        "Telemetry sessions, pipeline.log and web.log go here.";
    data_max_gb: f64 = 4.0,
        Float, Restart, basic, "system", "Telemetry", "Max data size", "GB", [0.2, 200, 0.5], None,
        "Oldest sessions are deleted beyond this. Recording also pauses below 1 GB free disk.";
    snapshots: bool = true,
        Bool, Restart, basic, "system", "Telemetry", "Save snapshots", "", [], None,
        "PNG strips of interesting frames (tags seen but no pose, gate rejects, lost tags, \
         and one every 30 s).";
    snapshot_limit: i64 = 300,
        Int, Restart, advanced, "system", "Telemetry", "Snapshots per session", "", [0, 5000, 10], None,
        "~250 KB each.";

    // ---- Process ----
    cpu_core: i64 = 3,
        Int, Restart, advanced, "system", "Process", "CPU core", "", [0, 3, 1], None,
        "The pipeline is pinned to this core.";
    realtime: bool = true,
        Bool, Restart, advanced, "system", "Process", "Real-time priority", "", [], None,
        "SCHED_FIFO if permitted.";
    camera_backend: String = "v4l2".into(),
        Choice, Restart, advanced, "system", "Process", "Camera backend", "", [], choices(["v4l2", "sim"]),
        "'sim' does nothing in this version: the sensor is always used.";
    competition_lock: bool = false,
        Bool, Live, basic, "system", "Process", "Competition lock", "", [], None,
        "Rejects every settings change except unlocking.";
}

impl Settings {
    /// How far the camera is ahead of the robot's center. Poses are of the center, but nobody can
    /// put a tape measure on it, so the settings say how far the camera is from the frame's edges.
    pub fn camera_forward(&self) -> f64 {
        self.robot_length_m / 2.0 - self.mount_from_front
    }

    /// How far the camera is to the right of the robot's center.
    pub fn camera_right(&self) -> f64 {
        self.mount_from_left - self.robot_width_m / 2.0
    }
}
