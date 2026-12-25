//! What happens to each frame, apart from the camera and the network: tags, pose, outlier
//! gate, and where the strip should go next. No clocks or I/O, so it can be replayed exactly.
use crate::vision::{Path, Solution, Vision, tag_rows};
use lodestone_common::field::Layout;
use lodestone_common::gate::{GateDecision, TrackGate, model_std_devs};
use lodestone_common::tracker::{PosePredictor, PoseSource, StripTracker, TagRows};
use lodestone_common::{Config, Pose2d};
use lodestone_napa::Detection;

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
        (self.path, self.decision) = (None, None);
        if self.detections.is_empty() {
            return None;
        }
        self.counts.with_tags += 1;
        let (path, solution) = if self.bench {
            let tag = self.pick_bench_tag();
            self.vision.solve(&self.cfg, &[tag], None)
        } else {
            let heading = self.predictor.heading(times.capture_server);
            self.vision.solve(&self.cfg, &self.detections, heading)
        };
        self.path = Some(path);
        match path {
            Path::NoTagPose => self.counts.no_tag_pose += 1,
            Path::FarMulti => self.counts.far_multi += 1,
            Path::Uncertain => self.counts.uncertain += 1,
            Path::Multi => self.counts.multi_used += 1,
            Path::PerTag | Path::NoSingle => {}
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

    /// The tag measured from last time while it's in view, else the biggest.
    /// Only call it with tags detected.
    fn pick_bench_tag(&mut self) -> Detection {
        let tags = &self.detections;
        let same = tags.iter().find(|d| Some(d.id) == self.bench_tag);
        let biggest = || {
            tags.iter()
                .max_by(|a, b| tag_rows(a).side_px.total_cmp(&tag_rows(b).side_px))
                .expect("tags were detected")
        };
        let tag = *same.unwrap_or_else(biggest);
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

#[cfg(test)]
mod tests {
    use super::*;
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
}
