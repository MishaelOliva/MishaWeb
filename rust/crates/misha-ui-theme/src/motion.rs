//! Zero-idle-CPU motion curves and finite hover transition state.

use std::time::{Duration, Instant};

/// Standard hover/active transition duration in milliseconds (`110 ms`).
pub const HOVER_TRANSITION_MS: u64 = 110;

/// Canonical motion timing constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionTokens {
    pub hover_transition: Duration,
    pub shimmer_cycle: Duration,
}

impl Default for MotionTokens {
    fn default() -> Self {
        Self {
            hover_transition: Duration::from_millis(HOVER_TRANSITION_MS),
            shimmer_cycle: Duration::from_millis(1200),
        }
    }
}

/// Evaluates cubic ease-out `1 - (1 - t)^3`, clamped to `[0.0, 1.0]`.
#[inline]
#[must_use]
pub fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - (inv * inv * inv)
}

/// Finite hover transition that halts immediately once `t >= 1.0` so idle windows
/// never schedule extra GPUI frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoverTransition {
    from: f32,
    target: f32,
    started_at: Option<Instant>,
    duration: Duration,
}

impl Default for HoverTransition {
    fn default() -> Self {
        Self::new(Duration::from_millis(HOVER_TRANSITION_MS))
    }
}

impl HoverTransition {
    #[must_use]
    pub const fn new(duration: Duration) -> Self {
        Self {
            from: 0.0,
            target: 0.0,
            started_at: None,
            duration,
        }
    }

    /// Updates the hover target (`1.0` for hovered, `0.0` for idle) starting at `now`.
    pub fn set_target(&mut self, hovered: bool, now: Instant) {
        let next = if hovered { 1.0 } else { 0.0 };
        if (self.target - next).abs() < f32::EPSILON {
            return;
        }
        self.from = self.sample(now);
        self.target = next;
        self.started_at = Some(now);
    }

    /// Samples the eased progress in `[0.0, 1.0]` at `now`.
    /// Returns `true` for `is_animating` only while strictly in progress (`t < 1.0`).
    #[must_use]
    pub fn sample_with_active(&mut self, now: Instant) -> (f32, bool) {
        let Some(start) = self.started_at else {
            return (self.target, false);
        };
        let duration_secs = self.duration.as_secs_f32();
        if duration_secs <= 0.0 {
            self.from = self.target;
            self.started_at = None;
            return (self.target, false);
        }
        let raw_t = now.saturating_duration_since(start).as_secs_f32() / duration_secs;
        if raw_t >= 1.0 {
            self.from = self.target;
            self.started_at = None;
            return (self.target, false);
        }
        let eased = ease_out_cubic(raw_t);
        let value = self.from + (self.target - self.from) * eased;
        (value, true)
    }

    /// Non-mutating sample of the current eased progress in `[0.0, 1.0]`.
    #[must_use]
    pub fn sample(&self, now: Instant) -> f32 {
        let Some(start) = self.started_at else {
            return self.target;
        };
        let duration_secs = self.duration.as_secs_f32();
        if duration_secs <= 0.0 {
            return self.target;
        }
        let raw_t = now.saturating_duration_since(start).as_secs_f32() / duration_secs;
        if raw_t >= 1.0 {
            return self.target;
        }
        let eased = ease_out_cubic(raw_t);
        self.from + (self.target - self.from) * eased
    }

    /// Returns `true` only if an animation is currently active and needs another frame.
    #[must_use]
    pub fn is_animating(&self, now: Instant) -> bool {
        let Some(start) = self.started_at else {
            return false;
        };
        now.saturating_duration_since(start) < self.duration
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_cubic_bounds_and_monotonicity() {
        assert_eq!(ease_out_cubic(-0.5), 0.0);
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(1.5), 1.0);
        assert!(ease_out_cubic(0.5) > 0.5); // ease-out rises faster than linear
        assert!(ease_out_cubic(0.25) < ease_out_cubic(0.5));
        assert!(ease_out_cubic(0.5) < ease_out_cubic(0.75));
    }

    #[test]
    fn hover_transition_stops_requesting_frames_after_110ms() {
        let mut t = HoverTransition::default();
        let t0 = Instant::now();
        assert!(!t.is_animating(t0));

        t.set_target(true, t0);
        assert!(t.is_animating(t0));

        let (mid, active_mid) = t.sample_with_active(t0 + Duration::from_millis(55));
        assert!(active_mid);
        assert!(mid > 0.5 && mid < 1.0);

        let (done, active_done) = t.sample_with_active(t0 + Duration::from_millis(110));
        assert!(!active_done);
        assert!((done - 1.0).abs() < f32::EPSILON);
        assert!(!t.is_animating(t0 + Duration::from_millis(200)));
    }
}
