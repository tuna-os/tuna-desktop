//! Which live blurs have new pixels beneath them. A blur whose beneath is
//! unchanged keeps its blurred result ([`crate::background_blur::Behind::retain`]),
//! so damage inside the blurred window alone no longer repaints and blurs
//! the whole sample area.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::{Element, Id};
use smithay::utils::{Physical, Size, Transform};

use crate::background_blur::{Behind, PhysicalRect};
use crate::native_repaint::{damage_region, Tracked};

static EPOCHS: AtomicU64 = AtomicU64::new(1);

/// A kept blur is blurred anew at least this often, so a change beneath
/// that no damage reported shows within a second.
pub(crate) const LONGEST_KEPT: Duration = Duration::from_secs(1);

const PAPER: usize = 0;
const WINDOWS: usize = 2;
const BLUR_MARKERS: usize = 3;
const CURSOR_PASSES: usize = 2;

/// Only the wallpaper and the windows draw: no overview, tile preview,
/// switcher, bell, snapshot, flash or transition effect that a kept blur
/// would have to account for.
pub(crate) fn windows_only(passes: &[Vec<Tracked<'_>>]) -> bool {
    let first_cursor = passes.len().saturating_sub(CURSOR_PASSES);
    passes.iter().enumerate().all(|(at, pass)| {
        matches!(at, PAPER | WINDOWS | BLUR_MARKERS) || at >= first_cursor || pass.is_empty()
    })
}

pub(crate) struct Watched<'a> {
    pub blur: &'a Behind,
    pub own: &'a [Id],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Beneath {
    pub marker: Id,
    pub epoch: u64,
    pub unchanged: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Output {
    pub size: Size<i32, Physical>,
    pub transform: Transform,
    pub scale: f64,
}

struct Entry {
    marker: Id,
    tracker: OutputDamageTracker,
    output: Output,
    fingerprint: u64,
    epoch: u64,
    blurred_at: Instant,
}

#[derive(Default)]
pub(crate) struct BeneathDamage {
    entries: Vec<Entry>,
}

impl BeneathDamage {
    /// What lies beneath each watched blur, from the frame's `passes`
    /// without the blurred window's own elements: its epoch, and whether
    /// it is what the blur last kept (`held`).
    pub(crate) fn settle(
        &mut self,
        watched: &[Watched<'_>],
        passes: &[Vec<Tracked<'_>>],
        age: usize,
        output: Output,
        now: Instant,
        held: impl Fn(&Id, u64) -> bool,
    ) -> Vec<Beneath> {
        let mut entries = std::mem::take(&mut self.entries);
        watched
            .iter()
            .filter_map(|watched| {
                let sample = watched.blur.sample()?;
                let at = entries.iter().position(|e| e.marker == watched.blur.marker);
                let mut entry = match at.map(|at| entries.swap_remove(at)) {
                    Some(entry) if entry.output == output => entry,
                    _ => Entry::new(watched.blur.marker.clone(), output, now),
                };
                let others: Vec<Vec<Tracked<'_>>> = passes
                    .iter()
                    .map(|pass| {
                        pass.iter()
                            .filter(|tracked| !watched.own.contains(tracked.id()))
                            .copied()
                            .collect()
                    })
                    .collect();
                let damage = damage_region(&mut entry.tracker, age, &others).ok()?;
                let fingerprint = fingerprint(watched.blur, sample, &others);
                let changed = fingerprint != entry.fingerprint
                    || now.duration_since(entry.blurred_at) >= LONGEST_KEPT
                    || damage.iter().any(|rect| touches(*rect, sample));
                entry.fingerprint = fingerprint;
                if changed {
                    entry.epoch = EPOCHS.fetch_add(1, Ordering::Relaxed);
                    entry.blurred_at = now;
                }
                let beneath = Beneath {
                    marker: entry.marker.clone(),
                    epoch: entry.epoch,
                    unchanged: !changed && held(&entry.marker, entry.epoch),
                };
                self.entries.push(entry);
                Some(beneath)
            })
            .collect()
    }
}

impl Entry {
    fn new(marker: Id, output: Output, now: Instant) -> Self {
        Self {
            marker,
            tracker: OutputDamageTracker::new(output.size, 1.0, output.transform),
            output,
            fingerprint: 0,
            epoch: 0,
            blurred_at: now,
        }
    }
}

fn fingerprint(blur: &Behind, sample: PhysicalRect, others: &[Vec<Tracked<'_>>]) -> u64 {
    let mut hasher = DefaultHasher::new();
    others
        .iter()
        .flatten()
        .for_each(|tracked| tracked.id().hash(&mut hasher));
    (sample.loc.x, sample.loc.y, sample.size.w, sample.size.h).hash(&mut hasher);
    blur.radius.to_bits().hash(&mut hasher);
    for rect in &blur.rects {
        (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h).hash(&mut hasher);
    }
    hasher.finish()
}

fn touches(damage: PhysicalRect, sample: PhysicalRect) -> bool {
    damage != crate::native_repaint::timing_rect() && damage.overlaps(sample)
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::backend::renderer::element::{solid::SolidColorRenderElement, Kind};
    use smithay::backend::renderer::Color32F;
    use smithay::utils::Rectangle;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> PhysicalRect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn solid(id: &Id, area: PhysicalRect, commit: usize) -> SolidColorRenderElement {
        SolidColorRenderElement::new(
            id.clone(),
            area,
            commit,
            Color32F::new(1.0, 0.0, 0.0, 1.0),
            Kind::Unspecified,
        )
    }

    fn blur(region: PhysicalRect) -> Behind {
        Behind {
            index: 0,
            rects: vec![region],
            radius: 8.0,
            alpha: 1.0,
            brightness: 1.0,
            effects: Default::default(),
            look: None,
            still: None,
            marker: Id::new(),
            commit: 1,
            retain: None,
            round: Vec::new(),
        }
    }

    fn output() -> Output {
        Output {
            size: Size::from((400, 300)),
            transform: Transform::Normal,
            scale: 1.0,
        }
    }

    fn settle_with(
        beneath: &mut BeneathDamage,
        blur: &Behind,
        own: &[Id],
        elements: &[SolidColorRenderElement],
        (output, now): (Output, Instant),
    ) -> Beneath {
        let passes = [Tracked::pass(elements, 1.0)];
        let watched = [Watched { blur, own }];
        let mut settled = beneath.settle(&watched, &passes, 1, output, now, |_, _| true);
        settled.remove(0)
    }

    fn settle(
        beneath: &mut BeneathDamage,
        blur: &Behind,
        own: &[Id],
        elements: &[SolidColorRenderElement],
    ) -> Beneath {
        settle_with(beneath, blur, own, elements, (output(), Instant::now()))
    }

    #[test]
    fn only_damage_beneath_the_sample_changes_the_epoch() {
        let (window, wallpaper) = (Id::new(), Id::new());
        let blur = blur(rect(100, 100, 100, 100));
        let own = [window.clone()];
        let mut beneath = BeneathDamage::default();
        let scene = |label: usize, paper: usize| {
            [
                solid(&window, rect(110, 110, 20, 10), label),
                solid(&wallpaper, rect(0, 0, 400, 300), paper),
            ]
        };
        let first = settle(&mut beneath, &blur, &own, &scene(0, 0));
        assert!(!first.unchanged, "a first frame has nothing kept");
        let label = settle(&mut beneath, &blur, &own, &scene(1, 0));
        assert!(label.unchanged);
        assert_eq!(label.epoch, first.epoch);
        let paper = settle(&mut beneath, &blur, &own, &scene(1, 1));
        assert!(!paper.unchanged);
        assert_ne!(paper.epoch, first.epoch);
    }

    #[test]
    fn a_moved_blur_has_new_beneath() {
        let (window, wallpaper) = (Id::new(), Id::new());
        let own = [window.clone()];
        let elements = [solid(&wallpaper, rect(0, 0, 400, 300), 0)];
        let mut beneath = BeneathDamage::default();
        let mut moving = blur(rect(100, 100, 100, 100));
        let before = settle(&mut beneath, &moving, &own, &elements);
        moving.rects = vec![rect(120, 100, 100, 100)];
        let after = settle(&mut beneath, &moving, &own, &elements);
        assert_ne!(before.epoch, after.epoch);
    }

    #[test]
    fn a_window_animating_beneath_changes_the_epoch_every_frame() {
        let (window, below) = (Id::new(), Id::new());
        let (blur, own) = (blur(rect(100, 100, 100, 100)), [window.clone()]);
        let mut beneath = BeneathDamage::default();
        let mut epochs = Vec::new();
        for step in 0..4 {
            let elements = [solid(
                &below,
                rect(90 + step * 5, 120, 40, 40),
                step as usize,
            )];
            epochs.push(settle(&mut beneath, &blur, &own, &elements).epoch);
        }
        epochs.dedup();
        assert_eq!(epochs.len(), 4);
    }

    #[test]
    fn a_wallpaper_fading_under_the_sample_changes_the_epoch() {
        let (window, wallpaper) = (Id::new(), Id::new());
        let (blur, own) = (blur(rect(100, 100, 100, 100)), [window.clone()]);
        let mut beneath = BeneathDamage::default();
        let fade = |alpha: f32| {
            SolidColorRenderElement::new(
                wallpaper.clone(),
                rect(0, 0, 400, 300),
                alpha.to_bits() as usize,
                Color32F::new(alpha, alpha, alpha, alpha),
                Kind::Unspecified,
            )
        };
        let before = settle(&mut beneath, &blur, &own, &[fade(1.0)]);
        let steady = settle(&mut beneath, &blur, &own, &[fade(1.0)]);
        let fading = settle(&mut beneath, &blur, &own, &[fade(0.5)]);
        assert_eq!(steady.epoch, before.epoch);
        assert_ne!(fading.epoch, before.epoch);
    }

    #[test]
    fn restacking_what_lies_beneath_changes_the_epoch() {
        let (window, red, green) = (Id::new(), Id::new(), Id::new());
        let (blur, own) = (blur(rect(100, 100, 100, 100)), [window.clone()]);
        let mut beneath = BeneathDamage::default();
        let (a, b) = (
            solid(&red, rect(90, 90, 80, 80), 0),
            solid(&green, rect(120, 120, 80, 80), 0),
        );
        let before = settle(&mut beneath, &blur, &own, &[a.clone(), b.clone()]);
        let restacked = settle(&mut beneath, &blur, &own, &[b, a]);
        assert_ne!(restacked.epoch, before.epoch);
    }

    #[test]
    fn a_new_scale_or_output_size_changes_the_epoch() {
        let (window, wallpaper) = (Id::new(), Id::new());
        let (blur, own) = (blur(rect(100, 100, 100, 100)), [window.clone()]);
        let elements = [solid(&wallpaper, rect(0, 0, 400, 300), 0)];
        let mut beneath = BeneathDamage::default();
        let now = Instant::now();
        let before = settle_with(&mut beneath, &blur, &own, &elements, (output(), now));
        let scaled = Output {
            scale: 2.0,
            ..output()
        };
        let at_scale = settle_with(&mut beneath, &blur, &own, &elements, (scaled, now));
        let resized = Output {
            size: Size::from((800, 600)),
            ..scaled
        };
        let at_size = settle_with(&mut beneath, &blur, &own, &elements, (resized, now));
        assert_ne!(at_scale.epoch, before.epoch);
        assert_ne!(at_size.epoch, at_scale.epoch);
    }

    #[test]
    fn a_kept_blur_is_blurred_anew_after_the_longest_it_may_be_kept() {
        let (window, wallpaper) = (Id::new(), Id::new());
        let (blur, own) = (blur(rect(100, 100, 100, 100)), [window.clone()]);
        let mut beneath = BeneathDamage::default();
        let now = Instant::now();
        let scene = |label: usize| {
            [
                solid(&window, rect(110, 110, 20, 10), label),
                solid(&wallpaper, rect(0, 0, 400, 300), 0),
            ]
        };
        let first = settle_with(&mut beneath, &blur, &own, &scene(0), (output(), now));
        let soon = now + LONGEST_KEPT / 2;
        let kept = settle_with(&mut beneath, &blur, &own, &scene(1), (output(), soon));
        assert!(kept.unchanged);
        let late = now + LONGEST_KEPT;
        let stale = settle_with(&mut beneath, &blur, &own, &scene(2), (output(), late));
        assert!(!stale.unchanged);
        assert_ne!(stale.epoch, first.epoch);
    }

    fn scene<'a>(
        paper: &'a [SolidColorRenderElement],
        tile: &'a [SolidColorRenderElement],
    ) -> Vec<Vec<Tracked<'a>>> {
        let mut passes = vec![Vec::new(); 13];
        passes[0] = Tracked::pass(paper, 1.0);
        passes[4] = Tracked::pass(tile, 1.0);
        passes[11] = Tracked::pass(paper, 1.0);
        passes
    }

    #[test]
    fn only_wallpaper_and_windows_may_be_kept_over() {
        let element = [solid(&Id::new(), rect(0, 0, 10, 10), 0)];
        assert!(windows_only(&scene(&element, &[])));
        assert!(!windows_only(&scene(&element, &element)));
    }
}
