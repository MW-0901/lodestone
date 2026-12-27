//! What happens to each frame, apart from the camera and the network: tags, pose, outlier
//! gate, and where the strip should go next. No clocks or I/O, so it can be replayed exactly.
use crate::vision::{Path, Solution, Vision, tag_rows};
use lodestone_common::config::KnownHeading;
use lodestone_common::field::Layout;
use lodestone_common::gate::{GateDecision, TrackGate, model_std_devs};
use lodestone_common::tracker::{PosePredictor, PoseSource, StripTracker, TagRows};
use lodestone_common::{Config, Pose2d};
use lodestone_napa::Detection;

/// A tag nearer than this gives a better position by itself than with a heading that's a bit off.
const KNOWN_HEADING_FROM_M: f64 = 3.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub frames: u64,
    pub skipped: u64,
    /// Taken while the strip was moving, or damaged: not used.
    pub ambiguous: u64,
    pub with_tags: u64,
    /// Poses good enough to send, connected or not.
    pub published: u64,
    /// Poses that went out to a robot.
    pub sent: u64,
    pub no_tag_pose: u64,
    pub far_multi: u64,
    pub uncertain: u64,
    pub multi_used: u64,
}

/// The times of one frame, in seconds.
#[derive(Clone, Copy, Debug)]
pub struct FrameTimes {
    /// The camera's timestamp.
    pub ts: f64,
    /// Middle of the exposure, on the same clock.
    pub capture: f64,
    /// Middle of the exposure, in the robot's clock.
    pub capture_server: f64,
}

pub struct Pipeline {
    pub cfg: Config,
    pub vision: Vision,
    pub gate: TrackGate,
    pub predictor: PosePredictor,
    pub tracker: StripTracker,
    pub counts: Counts,
    /// The tags of the last frame, in full-sensor pixels.
    pub detections: Vec<Detection>,
    pub path: Option<Path>,
    pub decision: Option<GateDecision>,
    /// The last frame's position with the robot's own heading, sent or not: see
    /// [`KnownHeading`].
    pub with_heading: Option<Solution>,
    /// Bench mode: follow any tag, measure from one tag at a time, and skip every check that
    /// assumes a robot on a field. Never on a robot.
    bench: bool,
    bench_tag: Option<i32>,
    rows: Vec<TagRows>,
}

impl Pipeline {
    /// In bench mode the layout isn't used.
    pub fn new(
        cfg: Config,
        layout: &Layout,
        min_tag_px: i64,
        bench: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let any_tag = bench.then(Layout::any_tag);
        // The tracker aims where the layout says other tags are; on the bench nobody knows.
        let nowhere = Layout::default();
        let expected = if bench { &nowhere } else { layout };
        let layout = any_tag.as_ref().unwrap_or(layout);
        Ok(Self {
            vision: Vision::new(&cfg, layout, u32::try_from(min_tag_px)?, bench)?,
            tracker: StripTracker::new(&cfg, expected, min_tag_px),
            gate: TrackGate::new(),
            predictor: PosePredictor::new(),
            counts: Counts::default(),
            detections: Vec::with_capacity(64),
            path: None,
            decision: None,
            with_heading: None,
            bench,
            bench_tag: None,
            rows: Vec::with_capacity(64),
            cfg,
        })
    }

    /// The pose to publish from a strip image, if there is one.
    /// Follow with [`finish`](Self::finish) once it is sent: sending comes first.
    pub fn solve(
        &mut self,
        strip: &[u8],
        width: usize,
        strip_y: i32,
        times: FrameTimes,
    ) -> Result<Option<Solution>, lodestone_napa::Error> {
        self.detect(strip, width, strip_y)?;
        Ok(self.solve_detections(times))
    }

    /// The first half of [`solve`](Self::solve).
    pub fn detect(
        &mut self,
        strip: &[u8],
        width: usize,
        strip_y: i32,
    ) -> Result<(), lodestone_napa::Error> {
        self.vision
            .detect(&self.cfg, strip, width, strip_y, &mut self.detections)
    }

    /// The second half.
    pub fn solve_detections(&mut self, times: FrameTimes) -> Option<Solution> {
        (self.path, self.decision, self.with_heading) = (None, None, None);
        if self.detections.is_empty() {
            return None;
        }
        self.counts.with_tags += 1;
        let (mut path, mut solution) = if self.bench {
            let tag = self.pick_bench_tag();
            self.vision.solve(&self.cfg, &[tag], None)
        } else {
            let heading = self.predictor.heading(times.capture_server);
            self.vision.solve(&self.cfg, &self.detections, heading)
        };
        self.with_heading = self.solve_with_heading(times, solution.is_some());
        if self.cfg.known_heading == KnownHeading::Use
            && let Some(s) = &self.with_heading
            && (solution.is_none() || s.distance >= KNOWN_HEADING_FROM_M)
        {
            (path, solution) = (Path::KnownHeading, Some(s.clone()));
        }
        self.path = Some(path);
        match path {
            Path::NoTagPose => self.counts.no_tag_pose += 1,
            Path::FarMulti => self.counts.far_multi += 1,
            Path::Uncertain => self.counts.uncertain += 1,
            Path::Multi => self.counts.multi_used += 1,
            Path::PerTag | Path::KnownHeading | Path::NoSingle => {}
        }
        let mut solution = solution?;
        if !self.bench {
            let decision = self.gate.check(&self.cfg, times.capture, solution.pose);
            self.decision = Some(decision);
            if !decision.accepted() {
                return None;
            }
        }
        let [x, y, theta] = solution.std_devs;
        solution.std_devs = model_std_devs(x, y, theta);
        Some(solution)
    }

    /// With one tag in view, or if the tags gave no pose: the biggest one's position, given the
    /// heading that the robot sent.
    fn solve_with_heading(&self, times: FrameTimes, solved: bool) -> Option<Solution> {
        if self.bench
            || self.cfg.known_heading == KnownHeading::Off
            || (solved && self.detections.len() > 1)
        {
            return None;
        }
        let heading = self.predictor.robot_heading(times.capture_server)?;
        let tag = biggest(&self.detections);
        self.vision.solve_with_heading(&self.cfg, tag, heading)
    }

    /// The tag measured from last time while it's in view, else the biggest.
    /// Only call it with tags detected.
    fn pick_bench_tag(&mut self) -> Detection {
        let tags = &self.detections;
        let same = tags.iter().find(|d| Some(d.id) == self.bench_tag);
        let tag = *same.unwrap_or_else(|| biggest(tags));
        self.bench_tag = Some(tag.id);
        tag
    }

    /// Update the tracker after a frame that was solved.
    pub fn finish(&mut self, strip_y: i32, times: FrameTimes, published: Option<&Solution>) {
        if let Some(s) = published
            && !self.bench
        {
            self.predictor.set_own(times.capture_server, s.pose);
        }
        self.rows.clear();
        self.rows.extend(self.detections.iter().map(tag_rows));
        // Useful: this frame's tags gave a pose, even if the gate held it back to confirm it.
        // The gate's pending count won't do: it only expires on the next pose, so with no
        // tags in view every empty frame would keep the tracker from sweeping.
        // On the bench every tag is worth stopping for.
        let useful = self.decision.is_some() || (self.bench && !self.rows.is_empty());
        self.tracker
            .on_frame(&self.cfg, times.ts, strip_y, &self.rows, useful);
        let good = self.decision.is_some_and(GateDecision::accepted);
        self.tracker
            .check_other(&self.cfg, times.ts, strip_y, &self.rows, good);
    }

    /// Where the strip should be for the first frame that a move now can still reach.
    pub fn next_strip(&mut self, t: f64, t_server: f64) -> (i32, Option<PoseSource>) {
        let predicted: Option<(Pose2d, PoseSource)> = if self.bench {
            None // the robot's pose says nothing about a tag on the bench
        } else {
            self.predictor.predict(t_server)
        };
        let y = self
            .tracker
            .next_strip(&self.cfg, t, predicted.map(|p| p.0));
        (y, predicted.map(|p| p.1))
    }
}

/// Only call it with tags detected.
fn biggest(tags: &[Detection]) -> &Detection {
    tags.iter()
        .max_by(|a, b| tag_rows(a).side_px.total_cmp(&tag_rows(b).side_px))
        .expect("tags were detected")
}

#[cfg(test)]
mod tests {
    use super::*;
    use lodestone_common::field::visible_tags;
    use lodestone_common::settings::Settings;
    use lodestone_common::tracker::TrackerState;

    /// A tag that isn't on the field, 1.5 m away and level with a camera nobody has placed:
    /// the robot would be up in the air.
    fn loose_tag(id: i32) -> Detection {
        Detection {
            id,
            corners: [
                [724.2, 407.5],
                [620.4, 406.3],
                [621.6, 303.6],
                [725.0, 304.2],
            ],
            ..Default::default()
        }
    }

    fn follow(bench: bool, id: i32) -> (TrackerState, Option<Solution>) {
        let cfg = Config::from_settings(&Settings::default());
        let layout =
            lodestone_common::field::resolve_layout(lodestone_common::field::DEFAULT_LAYOUT, &[]);
        let layout = layout.unwrap().load().unwrap().0;
        let mut p = Pipeline::new(cfg, &layout, 24, bench).unwrap();
        let mut found = None;
        for i in 0..20 {
            let t = f64::from(i) * 0.003;
            let times = FrameTimes {
                ts: t,
                capture: t,
                capture_server: t,
            };
            p.detections = vec![loose_tag(id)];
            found = p.solve_detections(times);
            p.finish(200, times, found.as_ref());
            p.next_strip(t + 0.006, t + 0.006);
        }
        (p.tracker.state(), found)
    }

    #[test]
    fn a_loose_tag_is_only_followed_in_bench_mode() {
        let (state, found) = follow(false, 2);
        assert_eq!((state, found), (TrackerState::Sweep, None));
        // 500 isn't on any field.
        for id in [2, 500] {
            let (state, found) = follow(true, id);
            let found = found.expect("a pose");
            assert_eq!((state, found.tag_ids), (TrackerState::Tracking, vec![id]));
        }
    }

    /// The robot 4 m in front of tag 26 and turned a little, and what its camera sees.
    fn far_tag(cfg: &Config, layout: &Layout) -> (Pose2d, Detection) {
        let tag = layout.get(26).unwrap();
        let (p, n) = (tag.position(), tag.normal());
        let robot = Pose2d::new(
            p.x + 4.0 * n.x - 0.4 * n.y,
            p.y + 4.0 * n.y + 0.4 * n.x,
            (-n.y).atan2(-n.x) + 0.1,
        );
        let camera = robot.to_matrix() * cfg.robot_to_camera;
        let seen = visible_tags(cfg, layout, &camera, 6.0, 75.0);
        let seen = seen.iter().find(|t| t.tag_id == 26).expect("in view");
        let corners = [2, 3, 0, 1].map(|i| [seen.corners[i].x, seen.corners[i].y]);
        let detection = Detection {
            id: 26,
            corners,
            ..Default::default()
        };
        (robot, detection)
    }

    #[test]
    fn a_far_tag_with_the_robots_heading() {
        let mut settings = Settings::default();
        (settings.dist_k1, settings.dist_k2, settings.dist_k3) = (0.0, 0.0, 0.0);
        (settings.dist_p1, settings.dist_p2) = (0.0, 0.0);
        let mut cfg = Config::from_settings(&settings);
        assert_eq!(cfg.known_heading, KnownHeading::Record);
        let layout =
            lodestone_common::field::resolve_layout(lodestone_common::field::DEFAULT_LAYOUT, &[]);
        let layout = layout.unwrap().load().unwrap().0;
        let (robot, seen) = far_tag(&cfg, &layout);
        let run = |cfg: &Config, heading_off: f64| {
            let mut p = Pipeline::new(cfg.clone(), &layout, 24, false).unwrap();
            let mut sent = None;
            for i in 0..10 {
                let t = f64::from(i) * 0.003;
                let at = Pose2d::new(0.0, 0.0, robot.theta + heading_off);
                p.predictor.add_robot_pose(t, at);
                p.detections = vec![seen];
                let times = FrameTimes {
                    ts: t,
                    capture: t,
                    capture_server: t,
                };
                sent = p.solve_detections(times);
                p.finish(200, times, sent.as_ref());
            }
            (p.path.unwrap(), sent, p.with_heading)
        };
        let off = |s: &Solution| (s.pose.x - robot.x).hypot(s.pose.y - robot.y);

        // Recorded, but what's sent is the same as without it
        let (path, sent, known) = run(&cfg, 0.0);
        let known = known.unwrap();
        assert!(off(&known) < 1e-3, "{known:?} but at {robot:?}");
        assert_eq!(path, Path::PerTag);
        cfg.known_heading = KnownHeading::Off;
        let (_, without, nothing) = run(&cfg, 0.0);
        assert_eq!((sent, None), (without, nothing));

        cfg.known_heading = KnownHeading::Use;
        let (path, sent, _) = run(&cfg, 0.0);
        let sent = sent.unwrap();
        assert_eq!((path, sent.pose), (Path::KnownHeading, known.pose));
        // The robot's heading came from the robot, so it's no news to it
        assert!(sent.std_devs[2] >= 100.0);
        // A heading that's a bit off moves the position, by no more than it admits
        let (_, sent, _) = run(&cfg, 1f64.to_radians());
        let sent = sent.unwrap();
        assert!((0.05..0.09).contains(&off(&sent)), "{}", off(&sent));
        assert!(sent.std_devs[0] > off(&sent));
        // The tag shows that this one is wrong, so it isn't used
        let (path, _, known) = run(&cfg, 40f64.to_radians());
        assert!(known.is_none() && path != Path::KnownHeading);
    }
}
