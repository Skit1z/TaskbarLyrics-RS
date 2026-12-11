//! Small reversible transitions. New targets start at the sampled value.
use std::time::{Duration, Instant};

/// 系统级减动效（SPI_GETCLIENTAREAANIMATION）：本实现自 settings.rs 复制，为单一数据源。
pub(crate) fn system_reduces_motion() -> bool {
    use windows_core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let mut enabled = BOOL(1);
    // SAFETY: `enabled` is a live stack-local BOOL handed to the call as its out-parameter, which is exactly the DWORD buffer SPI_GETCLIENTAREAANIMATION writes.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    !enabled.as_bool()
}

/// 减动效单一判定：GPUI 应用标志或系统动画开关关闭任一成立即减动效。
pub(crate) fn reduces_motion(cx: &gpui_kit::App) -> bool {
    cx.reduce_motion() || system_reduces_motion()
}

/// Staged roll opacities from the original Web presentation.
/// `currentLineRestOpacity` / `leavingLineOpacity` / `transitionBaseNextOpacity`.
pub const CURRENT_REST_OPACITY: f32 = 0.98;
#[cfg(test)]
pub const LEAVING_OPACITY: f32 = 0.16;
pub const NEXT_REST_OPACITY: f32 = 0.72;
/// The original RAF ramp reaches full fade-out at 74% and fade-in at 72%.
pub const FADE_OUT_SPAN: f32 = 0.74;
pub const FADE_IN_SPAN: f32 = 0.72;

#[derive(Clone, Copy)]
pub enum Easing { Linear, EaseOut }

/// 动画目标的计时方式：立即落位或按时长过渡。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetTiming { Immediate, Animated }

impl From<bool> for TargetTiming {
    // ohmyrust:allow RAW_BOOL_PARAM reason="From<bool> 是 std From trait 要求的签名，bool 在此一次性映射为 TargetTiming（设置页仍有 bool 调用点经此适配）"
    fn from(immediate: bool) -> Self {
        if immediate { Self::Immediate } else { Self::Animated }
    }
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let x = 1.0 - t.clamp(0.0, 1.0);
    1.0 - x * x * x
}

/// `getFadeOutEase` in app.js: easeOutCubic over the first 74% of the roll,
/// snapping to 1 at 97% of that span so the leaving line settles early.
pub fn staged_fade_out(t: f32) -> f32 {
    let normalized = (t / FADE_OUT_SPAN).clamp(0.0, 1.0);
    if normalized >= 0.97 { 1.0 } else { ease_out_cubic(normalized) }
}

/// `getFadeInEase` in app.js: easeOutCubic over the first 72%, snapping at 96%.
pub fn staged_fade_in(t: f32) -> f32 {
    let normalized = (t / FADE_IN_SPAN).clamp(0.0, 1.0);
    if normalized >= 0.96 { 1.0 } else { ease_out_cubic(normalized) }
}

/// Opacity of the outgoing (leaving) line at normalized roll time `t`.
#[cfg(test)]
pub fn staged_outgoing_opacity(t: f32) -> f32 {
    CURRENT_REST_OPACITY + (LEAVING_OPACITY - CURRENT_REST_OPACITY) * staged_fade_out(t)
}

/// Opacity of the incoming (promoted) line at normalized roll time `t`.
pub fn staged_incoming_opacity(t: f32) -> f32 {
    NEXT_REST_OPACITY + (CURRENT_REST_OPACITY - NEXT_REST_OPACITY) * staged_fade_in(t)
}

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
        let t = match self.easing { Easing::Linear => t, Easing::EaseOut => ease_out_cubic(t) };
        self.from + (self.to - self.from) * t
    }

    pub fn target(&mut self, to: f32, ms: u64, easing: Easing, now: Instant, immediate: impl Into<TargetTiming>) {
        let immediate = matches!(immediate.into(), TargetTiming::Immediate);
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
        motion.target(1.0, 200, Easing::Linear, now, TargetTiming::Animated);
        let middle = now + Duration::from_millis(80);
        assert!((motion.value(middle) - 0.4).abs() < 0.001);
        motion.target(0.0, 180, Easing::Linear, middle, TargetTiming::Animated);
        assert!((motion.value(middle) - 0.4).abs() < 0.001);
        assert!(motion.value(middle + Duration::from_millis(90)) < 0.4);
        assert_eq!(motion.value(middle + Duration::from_millis(180)), 0.0);
    }

    #[test]
    fn repeated_target_does_not_restart_and_reduced_motion_finishes_immediately() {
        let now = Instant::now();
        let mut motion = Motion::new(0.0);
        motion.target(1.0, 180, Easing::EaseOut, now, TargetTiming::Animated);
        motion.target(1.0, 180, Easing::EaseOut, now + Duration::from_millis(100), TargetTiming::Animated);
        assert!(!motion.active(now + Duration::from_millis(180)));
        motion.target(0.0, 180, Easing::EaseOut, now, TargetTiming::Immediate);
        assert_eq!(motion.value(now), 0.0);
        assert!(!motion.active(now));
    }

    #[test]
    fn staged_fades_finish_early_and_are_not_linear() {
        assert_eq!(staged_fade_out(0.0), 0.0);
        assert_eq!(staged_fade_in(0.0), 0.0);
        let early = staged_fade_out(0.37);
        assert!(early > 0.37, "easeOutCubic front-loads the fade: {early}");
        assert!(early < 1.0);
        assert!(staged_fade_in(0.37) > 0.37);
        // 74% * 97% is enough to snap both channels to their end state.
        assert_eq!(staged_fade_out(0.74 * 0.97), 1.0);
        assert_eq!(staged_fade_in(0.72 * 0.96), 1.0);
        assert_eq!(staged_fade_out(1.0), 1.0);
        assert_eq!(staged_fade_in(1.0), 1.0);
    }

    #[test]
    fn staged_opacities_match_the_original_constants() {
        assert!((staged_outgoing_opacity(0.0) - CURRENT_REST_OPACITY).abs() < 1e-6);
        assert!((staged_outgoing_opacity(1.0) - LEAVING_OPACITY).abs() < 1e-6);
        assert!((staged_incoming_opacity(0.0) - NEXT_REST_OPACITY).abs() < 1e-6);
        assert!((staged_incoming_opacity(1.0) - CURRENT_REST_OPACITY).abs() < 1e-6);
        // The leaving line is already dim by the midpoint, unlike 1 - t.
        assert!(staged_outgoing_opacity(0.4) < 1.0 - 0.4);
        assert!(staged_incoming_opacity(0.4) > 0.4);
    }
}
