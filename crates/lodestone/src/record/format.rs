//! What each column and event of a recording means. The headers and the README in the data
//! folder come from here.

/// One row per camera frame.
pub const FRAMES: &[(&str, &str)] = &[
    ("t", "CLOCK_MONOTONIC s when the frame was received"),
    (
        "ts",
        "frame timestamp from the camera (V4L2 buffer time, monotonic s)",
    ),
    ("seq", "camera frame sequence number"),
    (
        "lat_ms",
        "t - ts: exposure end/readout -> userspace delivery",
    ),
    (
        "wait_ms",
        "time blocked in cam.get() before this frame (idle time)",
    ),
    ("skip", "frames dropped before this one"),
    (
        "strip_y",
        "inferred strip top row (empty = ambiguous: move landed near latch, frame not used)",
    ),
    ("true_y", "sim only: true strip row"),
    (
        "state",
        "tracker state after this frame: 0 idle 1 tracking 2 coasting 3 reacquire 4 sweep",
    ),
    ("next_y", "strip row requested for upcoming frames"),
    (
        "src",
        "pose source the tracker predicted from (own/robot/empty)",
    ),
    ("ndet", "tags detected and kept"),
    ("tags", "detected tag ids, space separated"),
    ("clip", "tags dropped for touching the strip edge"),
    ("unk", "tags dropped for not being in the field layout"),
    (
        "path",
        "solve result: per_tag | multi | known_heading | no_single | no_tag_pose | far_multi | uncertain | (empty: no solve)",
    ),
    (
        "gate",
        "gate decision: ok | new_pending | new_confirm | rej_pending | reset | (empty)",
    ),
    ("pub", "1 if a measurement was published to the robot"),
    (
        "x",
        "published pose x (m, from the field center, + toward blue)",
    ),
    ("y", "published pose y (m)"),
    ("th", "published heading (rad)"),
    ("sx", "published std dev x (m)"),
    ("sy", "published std dev y (m)"),
    ("st", "published std dev heading (rad)"),
    ("dist", "weighted mean tag distance (m)"),
    ("nused", "tags used in the published pose"),
    ("det_ms", "detector time"),
    ("solve_ms", "pose solve time"),
    ("trk_ms", "gate + tracker + next-strip decision time"),
    ("move_ms", "strip move (I2C write, blocking) time"),
    ("proc_ms", "total processing time for the frame"),
    (
        "cap_us",
        "capture time (mid-exposure) in NT server microseconds",
    ),
    (
        "pose_lat_ms",
        "pose latency: capture (mid-exposure) -> measurement sent to the robot; empty if not published",
    ),
    (
        "hx",
        "x from one tag with the robot's own heading taken as known, sent or not (m)",
    ),
    ("hy", "y from the same (m)"),
    ("hth", "the robot's heading that it used (rad)"),
    ("hdist", "distance to that tag (m)"),
];

/// One row per tag found.
pub const DETECTIONS: &[(&str, &str)] = &[
    ("seq", "frame seq (join with frames)"),
    ("tag", "tag id"),
    ("side_px", "mean side length in pixels"),
    ("margin", "NAPA decision margin"),
    ("ham", "bits corrected (hamming)"),
    (
        "c",
        "4 corners, full-sensor pixels: u0 v0 u1 v1 u2 v2 u3 v3",
    ),
    ("dist", "single-tag solve distance (m)"),
    ("err0", "IPPE candidate 0 reprojection error"),
    (
        "err1",
        "IPPE candidate 1 reprojection error (ambiguity: err1/err0 near 1)",
    ),
    ("ncand", "plausible robot poses from this tag (0, 1 or 2)"),
    (
        "out",
        "used | far | implausible | amb_noref | amb_unclear | ref_far | nosolve | (empty: not reached)",
    ),
    ("rx", "this tag's robot pose x (m), if computed"),
    ("ry", "this tag's robot pose y (m)"),
    ("rth", "this tag's robot heading (rad)"),
];

/// One row per pose from the robot.
pub const ROBOT: &[(&str, &str)] = &[
    ("t", "monotonic s when received"),
    ("server_t", "robot's timestamp for the pose (NT server s)"),
    ("x", "robot fused pose x (m)"),
    ("y", "robot fused pose y (m)"),
    ("th", "robot fused heading (rad)"),
];

/// Once a second, from the pipeline.
pub const SYSTEM_PIPELINE: &[(&str, &str)] = &[
    (
        "pps",
        "poses published to the robot per second over the last second: the end-to-end rate",
    ),
    ("fps", "camera frames/s over the last second (internal)"),
    ("frames", "cumulative frames"),
    ("skipped", "cumulative dropped frames"),
    ("ambiguous", "cumulative ambiguous-strip frames"),
    ("with_tags", "cumulative frames with tags"),
    ("published", "cumulative measurements published"),
    ("mismatch", "cumulative strip mismatches (sim)"),
    ("gate_rej", "cumulative gate rejections"),
    ("gate_resets", "cumulative track resets"),
    ("rej_no_tag_pose", "cumulative"),
    ("rej_far_multi", "cumulative"),
    ("rej_uncertain", "cumulative"),
    ("multi_used", "cumulative multi-tag fallback poses"),
    ("proc_p50", "ms, last second"),
    ("proc_p99", "ms"),
    ("proc_max", "ms"),
    ("lat_p50", "ms, delivery latency"),
    ("lat_p99", "ms"),
    (
        "pose_lat_p50",
        "ms, pose latency (capture -> sent to robot), published frames",
    ),
    ("pose_lat_p99", "ms"),
    ("state", "tracker state now"),
    ("strip_y", "strip row now"),
    ("nt", "1 if connected to the NT server"),
    ("synced", "1 if NT time sync is established"),
    ("robot_hz", "robot poses received/s"),
    ("robot_age_ms", "age of the newest robot pose"),
    (
        "mode",
        "robot mode from FMSInfo: disabled/auto/teleop/test/estop",
    ),
    ("match", "match label from FMSInfo (Q12, E3, P1) or empty"),
    ("exposure", "exposure lines"),
    ("gain", "analog gain"),
];

/// Once a second, from the computer.
pub const SYSTEM_OS: &[(&str, &str)] = &[
    ("temp_c", "SoC temperature"),
    (
        "throttled",
        "vcgencmd get_throttled bits (hex), empty if unavailable",
    ),
    ("cpu_pct", "busy % per core, space separated"),
    ("freq_mhz", "pipeline core clock"),
    ("mem_avail_mb", "MemAvailable"),
    ("load1", "1-min load average"),
    ("rss_mb", "pipeline RSS"),
    ("main_cpu_pct", "pipeline main thread CPU %"),
    (
        "main_preempt",
        "pipeline main thread involuntary context switches in the last second",
    ),
];

/// Things that happen now and then.
pub const EVENTS: &[(&str, &str)] = &[
    ("bench", "bench mode ended by itself: why"),
    ("camera", "exposure/gain applied"),
    (
        "disk",
        "low disk space (frames/dets/snapshots paused) or pruned old sessions",
    ),
    ("error", "the pipeline stopped because of an error: error"),
    (
        "fms",
        "match, alliance or mode changes from the driver station",
    ),
    ("gate_reset", "gate accepted a jump: jump_m, dhdg_deg, tags"),
    (
        "nt",
        "connected to or disconnected from the robot, clock agreed",
    ),
    (
        "robot_stream",
        "robot pose stream started/stopped (gap > 0.5 s)",
    ),
    ("session_end", "why: SIGINT, SIGTERM, seconds or crash"),
    ("session_start", "first event: id, code_hash and bench"),
    (
        "settings",
        "live settings change: changed {key: [old, new]}",
    ),
    ("skip_burst", "3+ frames dropped at once: n"),
    (
        "slow_frame",
        "processing took > 2 frame periods: breakdown ms (rate-limited, 'suppressed' counts the rest)",
    ),
    ("snapshot", "a strip image was saved: file, reason"),
    ("state", "tracker state change: frm, to, y"),
    (
        "track_lost",
        "no published pose for 250 ms: had_ms (length of the track), last tags",
    ),
    (
        "track_start",
        "publishing started after an outage: gap_ms (time without published poses)",
    ),
];

pub fn header(columns: &[(&str, &str)]) -> String {
    let names: Vec<_> = columns.iter().map(|c| c.0).collect();
    names.join(",")
}

/// For the data folder.
pub fn readme() -> String {
    let table = |rows: &[(&str, &str)]| -> String {
        let rows = rows.iter().map(|(k, v)| format!("| `{k}` | {v} |\n"));
        format!("| | |\n|---|---|\n{}", rows.collect::<String>())
    };
    include_str!("README.md")
        .replace("{FRAMES}\n", &table(FRAMES))
        .replace("{DETECTIONS}\n", &table(DETECTIONS))
        .replace("{ROBOT}\n", &table(ROBOT))
        .replace("{SYSTEM}\n", &table(&[SYSTEM_PIPELINE, SYSTEM_OS].concat()))
        .replace("{EVENTS}\n", &table(EVENTS))
}
