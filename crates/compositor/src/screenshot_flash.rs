//! GNOME 51 Flashspot: white immediately, fading out for 500 ms with out-quad.
//! Feedback is separate from capture rendering, so it cannot enter the saved PNG.

use std::time::Duration;

pub const MAX_FLASHES: usize = 32;

/// How long GNOME 51's Flashspot fades (`screenshot.js`), before the motion
/// policy adjusts it.
pub const FLASH_MS: u64 = 500;

struct Entry {
    area: [i32; 4],
    started: Duration,
    duration: Duration,
}

#[derive(Default)]
pub struct Flashes {
    entries: Vec<Entry>,
}

impl Flashes {
    pub(crate) fn running(&self) -> bool {
        !self.entries.is_empty()
    }
    pub fn trigger(&mut self, area: [i32; 4], now: Duration, duration: Duration) {
        self.expire(now);
        if area[2] <= 0 || area[3] <= 0 || duration.is_zero() {
            return;
        }
        // Keep transient feedback bounded even under repeated admitted requests.
        if self.entries.len() == MAX_FLASHES {
            self.entries.remove(0);
        }
        self.entries.push(Entry {
            area,
            started: now,
            duration,
        });
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn expire(&mut self, now: Duration) {
        self.entries
            .retain(|e| now.saturating_sub(e.started) < e.duration);
    }

    pub fn samples(&self, now: Duration) -> Vec<([i32; 4], f32)> {
        self.entries
            .iter()
            .filter_map(|e| {
                let elapsed = now.saturating_sub(e.started);
                if elapsed >= e.duration {
                    return None;
                }
                let remaining = 1.0 - elapsed.as_secs_f64() / e.duration.as_secs_f64();
                Some((e.area, (remaining * remaining) as f32))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_then_quarter_opacity_at_half_time_and_absent_at_end() {
        let mut flash = Flashes::default();
        flash.trigger([10, 20, 30, 40], Duration::ZERO, Duration::from_millis(500));
        assert_eq!(flash.samples(Duration::ZERO), vec![([10, 20, 30, 40], 1.0)]);
        assert_eq!(
            flash.samples(Duration::from_millis(250)),
            vec![([10, 20, 30, 40], 0.25)]
        );
        assert!(flash.samples(Duration::from_millis(500)).is_empty());
        flash.expire(Duration::from_millis(500));
        assert!(flash.entries.is_empty());
    }

    /// GNOME 51's own flashes of the screen and of an area, sampled by
    /// `tests/gnome-reference/desktop-motion.js`.
    #[test]
    fn the_flash_matches_the_gnome_51_capture() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/desktop-motion-reference.json"
        ))
        .unwrap();
        for name in ["flash-screen", "flash-area"] {
            let family = &reference["families"][name];
            let transitions = family["transitions"].as_array().unwrap();
            assert_eq!(transitions.len(), 1, "{name}");
            assert_eq!(transitions[0]["property"], "opacity", "{name}");
            assert_eq!(transitions[0]["delay_ms"], 0, "{name}");
            assert_eq!(transitions[0]["duration_ms"], FLASH_MS, "{name}");

            let area: [i32; 4] = serde_json::from_value(family["area"].clone()).unwrap();
            let mut flash = Flashes::default();
            flash.trigger(area, Duration::ZERO, Duration::from_millis(FLASH_MS));
            let samples = family["samples"].as_array().unwrap();
            assert_eq!(samples.len(), 5, "{name}");
            for sample in samples {
                let t = sample["t_ms"].as_u64().unwrap();
                let ours = flash
                    .samples(Duration::from_millis(t))
                    .first()
                    .map_or(0.0, |(_, opacity)| f64::from(*opacity));
                let gnome = sample["flash"]["opacity"].as_f64().unwrap() / 255.0;
                // GNOME cuts an opacity to a whole step of 255.
                assert!(
                    (ours - gnome).abs() <= 1.0 / 255.0,
                    "{name} at {t} ms: {ours}, GNOME {gnome}"
                );
            }
        }
    }

    #[test]
    fn disabled_motion_and_invalid_areas_create_no_feedback() {
        let mut flash = Flashes::default();
        flash.trigger([0, 0, 10, 10], Duration::ZERO, Duration::ZERO);
        flash.trigger([0, 0, 0, 10], Duration::ZERO, Duration::from_millis(500));
        assert!(flash.samples(Duration::ZERO).is_empty());
    }

    #[test]
    fn concurrent_feedback_is_bounded_and_lock_clear_is_immediate() {
        let mut flash = Flashes::default();
        for i in 0..100 {
            flash.trigger([i, 0, 1, 1], Duration::ZERO, Duration::from_millis(500));
        }
        assert_eq!(flash.samples(Duration::ZERO).len(), MAX_FLASHES);
        flash.clear();
        assert!(flash.samples(Duration::ZERO).is_empty());
    }
}
