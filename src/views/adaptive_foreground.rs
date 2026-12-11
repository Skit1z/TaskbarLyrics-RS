use std::time::{Duration, Instant};

use crate::config::SystemTheme;

pub(crate) const SAMPLE_INTERVAL: Duration = Duration::from_millis(200);
const CONFIRMATION: Duration = Duration::from_millis(300);
const MAX_SAMPLE_GAP: Duration = Duration::from_millis(600);
const EXPIRY: Duration = Duration::from_millis(1800);

/// 频谱条是否活跃：活跃时采样区域避开底部频谱区。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpectrumActivity {
    Active,
    Inactive,
}

#[derive(Default)]
pub(crate) struct AdaptiveForeground {
    dark_text: Option<bool>,
    pending: Option<(bool, Instant)>,
    last_reading: Option<Instant>,
}

impl AdaptiveForeground {
    pub fn dark_text(&self, system_light: SystemTheme) -> bool {
        self.dark_text.unwrap_or(matches!(system_light, SystemTheme::Light))
    }

    pub fn hold(&mut self) {
        self.pending = None;
    }

    pub fn observe(&mut self, advantage: Option<f32>, now: Instant, system_light: SystemTheme) {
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

pub(crate) fn sample_region(
    (x, y, width, height): (i32, i32, i32, i32),
    spectrum_active: SpectrumActivity,
) -> Option<f32> {
    let pixels = crate::desktop_pixels::capture_bgra(x, y, width, height)?;
    sample_margins(&pixels, spectrum_active)
}

fn sample_margins(pixels: &image::RgbaImage, spectrum_active: SpectrumActivity) -> Option<f32> {
    let (width, height) = pixels.dimensions();
    if width < 8 || height < 7 {
        return None;
    }
    // 避开中间歌词文字基线区；当频谱激活时同时避开底部频谱条区，按多频带采样背景亮度。
    let text_top = (height as f32 * 0.22).round() as u32;
    let text_bottom = (height as f32 * 0.78).round() as u32;
    let spectrum_top = if matches!(spectrum_active, SpectrumActivity::Active) {
        (height as f32 * 0.74).round() as u32
    } else {
        height
    };
    let row_step = (height / 20).max(1) as usize;
    let col_step = ((width - 4) / 24).max(1) as usize;
    let mut dark = Vec::with_capacity(160);
    let mut light = Vec::with_capacity(160);
    for row in (2..height - 2).step_by(row_step) {
        if (row >= text_top && row <= text_bottom) || row >= spectrum_top {
            continue;
        }
        for col in (2..width - 2).step_by(col_step) {
            let [b, g, r, _] = pixels.get_pixel(col, row).0;
            let background = [r, g, b];
            dark.push(contrast([17, 24, 39], background));
            light.push(contrast([255, 255, 255], background));
        }
    }
    if dark.is_empty() {
        for row in [2, height - 3] {
            for col in (2..width - 2).step_by(col_step) {
                let [b, g, r, _] = pixels.get_pixel(col, row).0;
                let background = [r, g, b];
                dark.push(contrast([17, 24, 39], background));
                light.push(contrast([255, 255, 255], background));
            }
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
        assert!(sample_margins(&white, SpectrumActivity::Inactive).unwrap() > 0.25);
        assert!(sample_margins(&black, SpectrumActivity::Inactive).unwrap() < -0.25);
    }

    #[test]
    fn a_flip_requires_stable_samples_and_expired_reads_fall_back() {
        let mut state = AdaptiveForeground::default();
        let now = Instant::now();
        state.observe(Some(-4.0), now, SystemTheme::Light);
        assert!(!state.dark_text(SystemTheme::Light));
        state.observe(Some(4.0), now + Duration::from_millis(200), SystemTheme::Light);
        state.observe(Some(4.0), now + Duration::from_millis(400), SystemTheme::Light);
        assert!(!state.dark_text(SystemTheme::Light));
        state.observe(Some(4.0), now + Duration::from_millis(600), SystemTheme::Light);
        assert!(state.dark_text(SystemTheme::Dark));
        state.observe(None, now + Duration::from_millis(2500), SystemTheme::Dark);
        assert!(!state.dark_text(SystemTheme::Dark));
    }
}
