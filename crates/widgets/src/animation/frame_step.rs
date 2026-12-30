use crownui::prelude::MotionPolicy;

/// The time from one frame to the next, as the user wants motion played.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameStep {
    elapsed_secs: f32,
    policy: MotionPolicy,
}

impl FrameStep {
    pub const fn new(elapsed_secs: f32, policy: MotionPolicy) -> Self {
        Self {
            elapsed_secs,
            policy,
        }
    }

    /// The same frame, cut to `elapsed_secs` of its time.
    pub const fn lasting(self, elapsed_secs: f32) -> Self {
        Self {
            elapsed_secs,
            ..self
        }
    }

    /// Seconds on the display's clock, for what keeps its own pace: a sweep, a
    /// spinner, a countdown.
    pub const fn elapsed_secs(self) -> f32 {
        self.elapsed_secs
    }

    /// Seconds for a spring to move on. A slower policy gives fewer of them,
    /// and no motion gives them all, which lands the spring on its target.
    pub fn spring_secs(self) -> f32 {
        self.policy
            .time_scale()
            .map_or(f32::INFINITY, |scale| self.elapsed_secs / scale)
    }

    pub const fn allows_motion(self) -> bool {
        self.policy.allows_motion()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::{Spring, SpringProfile};

    /// How long a spring takes to come to rest under `policy`, in frames.
    fn frames_to_rest(policy: MotionPolicy) -> usize {
        let mut spring = Spring::new(0.0);
        spring.set_target(1.0);
        let frame = FrameStep::new(1.0 / 240.0, policy);
        (0..10_000)
            .take_while(|_| {
                spring.step(frame.spring_secs());
                !spring.at_rest()
            })
            .count()
    }

    #[test]
    fn a_spring_takes_as_long_as_the_policy_says() {
        let [snappy, standard, smooth] = [
            MotionPolicy::Snappy,
            MotionPolicy::Standard,
            MotionPolicy::Smooth,
        ]
        .map(|policy| frames_to_rest(policy) as f32);
        assert!(
            (snappy / standard - 0.8).abs() < 0.03,
            "{snappy} {standard}"
        );
        assert!(
            (smooth / standard - 1.25).abs() < 0.03,
            "{smooth} {standard}"
        );
        assert_eq!(frames_to_rest(MotionPolicy::None), 0);
    }

    #[test]
    fn a_stepped_spring_moves_as_crownui_plays_the_same_one() {
        for policy in [MotionPolicy::Snappy, MotionPolicy::Smooth] {
            let curve = policy
                .resolve(SpringProfile::SNAPPY.curve())
                .unwrap_or_else(|| panic!("{policy:?} plays no curve"));
            let played =
                crownui::ext::Animation::new(0.0, 1.0, 0.0, std::time::Duration::ZERO, curve);
            let mut stepped = Spring::new(0.0);
            stepped.set_target(1.0);
            for tick in 1..20_u8 {
                stepped.step(FrameStep::new(0.01, policy).spring_secs());
                let sample = played.sample(std::time::Duration::from_millis(10 * u64::from(tick)));
                assert!((stepped.position - sample.value).abs() < 1e-2, "{policy:?}");
            }
        }
    }

    #[test]
    fn turning_motion_off_lands_a_spring_in_flight() {
        let mut spring = Spring::new(0.0);
        spring.set_target(1.0);
        spring.step(FrameStep::new(0.02, MotionPolicy::Standard).spring_secs());
        assert!(!spring.at_rest());
        spring.step(FrameStep::new(0.0, MotionPolicy::None).spring_secs());
        assert_eq!((spring.position, spring.velocity), (1.0, 0.0));
    }
}
