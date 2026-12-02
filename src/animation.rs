//! Time-based, interruptible animation sampling.
//!
//! An animation is defined as a transition of a value from `from` to `to`
//! (0.0 = fully hidden/out, 1.0 = fully visible/in). The event loop only asks
//! for the value when its timer fires; no thread or busy loop is involved.

use std::time::{Duration, Instant};

use crate::config::AnimationKind;

/// Target interval between animation frames (about 60 fps).
pub const FRAME_INTERVAL: Duration = Duration::from_millis(16);

#[derive(Clone, Copy, Debug)]
pub struct Animation {
    kind: AnimationKind,
    start: Instant,
    duration: Duration,
    from: f32,
    to: f32,
}

impl Animation {
    pub fn new(kind: AnimationKind, from: f32, to: f32, now: Instant, duration: Duration) -> Self {
        Self {
            kind,
            start: now,
            duration,
            from: from.clamp(0.0, 1.0),
            to: to.clamp(0.0, 1.0),
        }
    }

    pub fn kind(&self) -> AnimationKind {
        self.kind
    }

    pub fn value(&self, now: Instant) -> f32 {
        if self.duration.is_zero() {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(self.start);
        let t = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
        // Ease-out cubic: quick response, gentle settle.
        let eased = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * eased
    }

    pub fn is_done(&self, now: Instant) -> bool {
        self.duration.is_zero() || now.saturating_duration_since(self.start) >= self.duration
    }

    /// Time until the next frame should be drawn, or zero if finished.
    pub fn next_frame_in(&self, now: Instant) -> Duration {
        if self.is_done(now) {
            return Duration::ZERO;
        }
        let elapsed = now.saturating_duration_since(self.start);
        let remaining = self.duration.saturating_sub(elapsed);
        FRAME_INTERVAL.min(remaining)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaches_endpoints() {
        let now = Instant::now();
        let anim = Animation::new(
            AnimationKind::Fade,
            0.0,
            1.0,
            now,
            Duration::from_millis(180),
        );
        assert_eq!(anim.value(now), 0.0);
        let end = now + Duration::from_millis(180);
        assert!((anim.value(end) - 1.0).abs() < 1e-6);
        assert!(anim.is_done(end));
        assert_eq!(anim.next_frame_in(end), Duration::ZERO);
    }

    #[test]
    fn is_monotonic_and_eased() {
        let now = Instant::now();
        let anim = Animation::new(
            AnimationKind::Slide,
            1.0,
            0.0,
            now,
            Duration::from_millis(100),
        );
        let mut previous = anim.value(now);
        for ms in 1..=100 {
            let value = anim.value(now + Duration::from_millis(ms));
            assert!(value <= previous + 1e-6);
            previous = value;
        }
        // Ease-out means more than half of the motion by the midpoint.
        let mid = anim.value(now + Duration::from_millis(50));
        assert!(mid < 0.5);
    }

    #[test]
    fn zero_duration_is_instant() {
        let now = Instant::now();
        let anim = Animation::new(AnimationKind::Fade, 0.35, 1.0, now, Duration::ZERO);
        assert_eq!(anim.value(now), 1.0);
        assert!(anim.is_done(now));
    }

    #[test]
    fn can_be_interrupted_from_current_value() {
        let now = Instant::now();
        let hide = Animation::new(
            AnimationKind::Fade,
            1.0,
            0.0,
            now,
            Duration::from_millis(180),
        );
        let current = hide.value(now + Duration::from_millis(90));
        assert!(current < 1.0 && current > 0.0);
        let show = Animation::new(
            AnimationKind::Fade,
            current,
            1.0,
            now + Duration::from_millis(90),
            Duration::from_millis(180),
        );
        assert_eq!(show.value(now + Duration::from_millis(90)), current);
        assert!((show.value(now + Duration::from_millis(400)) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn next_frame_is_capped() {
        let now = Instant::now();
        let anim = Animation::new(
            AnimationKind::Fade,
            0.0,
            1.0,
            now,
            Duration::from_millis(180),
        );
        assert_eq!(anim.next_frame_in(now), FRAME_INTERVAL);
        let almost_done = now + Duration::from_millis(175);
        assert!(anim.next_frame_in(almost_done) <= Duration::from_millis(5));
    }
}
