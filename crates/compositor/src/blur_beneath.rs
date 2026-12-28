//! Which live blurs have new pixels beneath them. A blur whose beneath is
//! unchanged keeps its blurred result ([`crate::background_blur::Behind::retain`]),
//! so damage inside the blurred window alone no longer repaints and blurs
//! the whole sample area.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::{Element, Id};
use smithay::utils::{Physical, Size, Transform};

use crate::background_blur::{Behind, PhysicalRect};
use crate::native_repaint::{damage_region, Tracked};

static EPOCHS: AtomicU64 = AtomicU64::new(1);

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

type Geometry = (Size<i32, Physical>, Transform);

struct Entry {
    marker: Id,
    tracker: OutputDamageTracker,
    geometry: Geometry,
    fingerprint: u64,
    epoch: u64,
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
        geometry: Geometry,
        held: impl Fn(&Id, u64) -> bool,
    ) -> Vec<Beneath> {
        let mut entries = std::mem::take(&mut self.entries);
        watched
            .iter()
            .filter_map(|watched| {
                let sample = watched.blur.sample()?;
                let at = entries.iter().position(|e| e.marker == watched.blur.marker);
                let mut entry = match at.map(|at| entries.swap_remove(at)) {
                    Some(entry) if entry.geometry == geometry => entry,
                    _ => Entry::new(watched.blur.marker.clone(), geometry),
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
                let fingerprint = fingerprint(watched.blur, sample);
                let changed = fingerprint != entry.fingerprint
                    || damage.iter().any(|rect| touches(*rect, sample));
                entry.fingerprint = fingerprint;
                if changed {
                    entry.epoch = EPOCHS.fetch_add(1, Ordering::Relaxed);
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
    fn new(marker: Id, geometry: Geometry) -> Self {
        Self {
            marker,
            tracker: OutputDamageTracker::new(geometry.0, 1.0, geometry.1),
            geometry,
            fingerprint: 0,
            epoch: 0,
        }
    }
}

fn fingerprint(blur: &Behind, sample: PhysicalRect) -> u64 {
    let mut hasher = DefaultHasher::new();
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
        }
    }

    fn settle(
        beneath: &mut BeneathDamage,
        blur: &Behind,
        own: &[Id],
        elements: &[SolidColorRenderElement],
    ) -> Beneath {
        let passes = [Tracked::pass(elements, 1.0)];
        let watched = [Watched { blur, own }];
        let geometry = (Size::from((400, 300)), Transform::Normal);
        let mut settled = beneath.settle(&watched, &passes, 1, geometry, |_, _| true);
        settled.remove(0)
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
}
