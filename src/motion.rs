//! Small reversible transitions. New targets start at the sampled value.
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub enum Easing { Linear, EaseOut }

pub struct Motion {
    from: f32,
    to: f32,
    start: Instant,
    duration: Duration,
    easing: Easing,
}

impl Motion {
    pub fn new(value: f32) -> Self {
        Self { from: value, to: value, start: Instant::now(), duration: Duration::ZERO, easing: Easing::Linear }
    }

    pub fn value(&self, now: Instant) -> f32 {
        let t = if self.duration.is_zero() { 1.0 } else {
            (now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
        };
        let t = match self.easing { Easing::Linear => t, Easing::EaseOut => 1.0 - (1.0 - t).powi(3) };
        self.from + (self.to - self.from) * t
    }

    pub fn target(&mut self, to: f32, ms: u64, easing: Easing, now: Instant, immediate: bool) {
        if self.to == to && !immediate { return; }
        self.from = self.value(now);
        self.to = to;
        self.start = now;
        self.duration = if immediate { Duration::ZERO } else { Duration::from_millis(ms) };
        self.easing = easing;
    }

    pub fn active(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.start) < self.duration
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_reversal_samples_current_opacity_without_flashing() {
        let now = Instant::now();
        let mut motion = Motion::new(0.0);
        motion.target(1.0, 200, Easing::Linear, now, false);
        let middle = now + Duration::from_millis(80);
        assert!((motion.value(middle) - 0.4).abs() < 0.001);
        motion.target(0.0, 180, Easing::Linear, middle, false);
        assert!((motion.value(middle) - 0.4).abs() < 0.001);
        assert!(motion.value(middle + Duration::from_millis(90)) < 0.4);
        assert_eq!(motion.value(middle + Duration::from_millis(180)), 0.0);
    }

    #[test]
    fn repeated_target_does_not_restart_and_reduced_motion_finishes_immediately() {
        let now = Instant::now();
        let mut motion = Motion::new(0.0);
        motion.target(1.0, 180, Easing::EaseOut, now, false);
        motion.target(1.0, 180, Easing::EaseOut, now + Duration::from_millis(100), false);
        assert!(!motion.active(now + Duration::from_millis(180)));
        motion.target(0.0, 180, Easing::EaseOut, now, true);
        assert_eq!(motion.value(now), 0.0);
        assert!(!motion.active(now));
    }
}
