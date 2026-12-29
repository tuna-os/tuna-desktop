//! Brightness for a built-in panel in BT.2100 mode. Such a panel (Intel
//! OLED, for one) ignores its backlight while driven in PQ, so the level the
//! brightness keys set is applied to the picture instead: standard-range
//! content dims with it, and HDR highlights keep their headroom.

use std::path::Path;

/// What the backlight's full level shows standard-range white at, in cd/m²,
/// against PQ's reference white: the picture at a level matches what the
/// same level shows outside HDR on a 400 cd/m² panel.
const FULL: f32 = 400.0 / 203.0;
/// Never black: the brightness keys stop above it, as they do with a
/// backlight.
const FLOOR: f32 = 0.02;

fn gain(level: u32, max: u32) -> f32 {
    (level as f32 / max.max(1) as f32 * FULL).clamp(FLOOR, FULL)
}

fn read(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn gain_under(class: &Path) -> Option<f32> {
    let device = std::fs::read_dir(class).ok()?.flatten().next()?.path();
    let max = read(&device.join("max_brightness"))?;
    Some(gain(read(&device.join("brightness"))?, max))
}

/// The gain for standard-range white now; `None` without a backlight.
pub(crate) fn current() -> Option<f32> {
    gain_under(Path::new("/sys/class/backlight"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_sets_standard_white_and_never_reaches_black() {
        assert_eq!(gain(400, 400), FULL);
        assert!((gain(200, 400) - FULL / 2.0).abs() < 1e-6);
        assert_eq!(gain(0, 400), FLOOR);
        assert_eq!(gain(1, 0), FULL);
    }

    #[test]
    fn a_backlight_is_read_from_its_class_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(gain_under(dir.path()), None);
        let panel = dir.path().join("intel_backlight");
        std::fs::create_dir(&panel).unwrap();
        std::fs::write(panel.join("max_brightness"), "400\n").unwrap();
        std::fs::write(panel.join("brightness"), "100\n").unwrap();
        assert_eq!(gain_under(dir.path()), Some(FULL / 4.0));
    }
}
