use std::time::{Duration, Instant};

pub(crate) const SAMPLE_INTERVAL: Duration = Duration::from_millis(200);
const CONFIRMATION: Duration = Duration::from_millis(300);
const MAX_SAMPLE_GAP: Duration = Duration::from_millis(600);
const EXPIRY: Duration = Duration::from_millis(1800);

#[derive(Default)]
pub(crate) struct AdaptiveForeground {
    dark_text: Option<bool>,
    pending: Option<(bool, Instant)>,
    last_reading: Option<Instant>,
}

impl AdaptiveForeground {
    pub fn dark_text(&self, system_light: bool) -> bool {
        self.dark_text.unwrap_or(system_light)
    }

    pub fn hold(&mut self) {
        self.pending = None;
    }

    pub fn observe(&mut self, advantage: Option<f32>, now: Instant, system_light: bool) {
        let Some(advantage) = advantage else {
            self.hold();
            if self
                .last_reading
                .is_none_or(|last| now.saturating_duration_since(last) >= EXPIRY)
            {
                self.dark_text = None;
            }
            return;
        };

        if self
            .last_reading
            .is_some_and(|last| now.saturating_duration_since(last) > MAX_SAMPLE_GAP)
        {
            self.hold();
        }
        self.last_reading = Some(now);
        let current = self.dark_text(system_light);
        let desired = if advantage.abs() >= 0.25 {
            advantage > 0.0
        } else {
            current
        };
        if self.dark_text.is_none() || desired == current {
            self.dark_text = Some(desired);
            self.hold();
        } else if let Some((candidate, since)) =
            self.pending.filter(|(candidate, _)| *candidate == desired)
        {
            if now.saturating_duration_since(since) >= CONFIRMATION {
                self.dark_text = Some(candidate);
                self.hold();
            }
        } else {
            self.pending = Some((desired, now));
        }
    }
}

pub(crate) fn sample((x, y, width, height): (i32, i32, i32, i32)) -> Option<f32> {
    let pixels = crate::desktop_pixels::capture_bgra(x, y, width, height)?;
    sample_margins(&pixels)
}

fn sample_margins(pixels: &image::RgbaImage) -> Option<f32> {
    let (width, height) = pixels.dimensions();
    if width < 8 || height < 7 {
        return None;
    }
    // The cover is cropped by the caller. Read the upper and lower padding
    // inside the lyrics region, away from the usual text baselines.
    let rows = [
        2,
        (height / 8).max(2),
        height - 3,
        height - 1 - (height / 8).max(2),
    ];
    let mut dark = Vec::with_capacity(120);
    let mut light = Vec::with_capacity(120);
    for row in rows {
        for col in (2..width - 2).step_by((width / 30).max(1) as usize) {
            let [b, g, r, _] = pixels.get_pixel(col, row).0;
            let background = [r, g, b];
            dark.push(contrast([17, 24, 39], background));
            light.push(contrast([255, 255, 255], background));
        }
    }
    if dark.len() < 8 {
        return None;
    }
    let tenth = (dark.len() - 1) / 10;
    let (_, dark_low, _) = dark.select_nth_unstable_by(tenth, f32::total_cmp);
    let (_, light_low, _) = light.select_nth_unstable_by(tenth, f32::total_cmp);
    Some(*dark_low - *light_low)
}

fn contrast(text: [u8; 3], background: [u8; 3]) -> f32 {
    static LINEAR: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    let linear = LINEAR.get_or_init(|| {
        std::array::from_fn(|i| {
            let value = i as f32 / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    let luminance = |[r, g, b]: [u8; 3]| {
        0.2126 * linear[r as usize] + 0.7152 * linear[g as usize] + 0.0722 * linear[b as usize]
    };
    let blended = std::array::from_fn(|i| {
        (f32::from(background[i]) + (f32::from(text[i]) - f32::from(background[i])) * 0.882).round()
            as u8
    });
    let bg = luminance(background);
    let fg = luminance(blended);
    (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_samples_ignore_the_middle_line_and_choose_contrast() {
        let white = image::RgbaImage::from_fn(80, 30, |_, y| {
            image::Rgba(if (7..23).contains(&y) {
                [0, 0, 0, 255]
            } else {
                [255; 4]
            })
        });
        let black = image::RgbaImage::from_pixel(80, 30, image::Rgba([0, 0, 0, 255]));
        assert!(sample_margins(&white).unwrap() > 0.25);
        assert!(sample_margins(&black).unwrap() < -0.25);
    }

    #[test]
    fn a_flip_requires_stable_samples_and_expired_reads_fall_back() {
        let mut state = AdaptiveForeground::default();
        let now = Instant::now();
        state.observe(Some(-4.0), now, true);
        assert!(!state.dark_text(true));
        state.observe(Some(4.0), now + Duration::from_millis(200), true);
        state.observe(Some(4.0), now + Duration::from_millis(400), true);
        assert!(!state.dark_text(true));
        state.observe(Some(4.0), now + Duration::from_millis(600), true);
        assert!(state.dark_text(false));
        state.observe(None, now + Duration::from_millis(2500), false);
        assert!(!state.dark_text(false));
    }
}
