//! Occlusion culling for the scene passes (#503).
//!
//! The scene is drawn bottom to top in several passes (wallpaper, decor,
//! previews, windows and layers, tile preview, thumbnails). Without
//! culling every pass repaints the whole damage, so a region changing
//! over a stack of windows blends the wallpaper and every window beneath
//! it. Like Mutter's unobscured regions, and Smithay's
//! `OutputDamageTracker::render_output`, the scene is walked top to
//! bottom first: each element repaints only the damage not already
//! covered by an opaque element above it, and an element with nothing
//! left is skipped.
//!
//! Opacity comes only from `Element::opaque_regions`. Smithay derives it
//! from the client's `wl_surface.set_opaque_region` or a buffer format
//! without alpha, and reports nothing for an element drawn with alpha
//! below one, so shadows, rounded corners, fading and translucent
//! windows never hide what is under them.

use smithay::backend::renderer::element::{Element, RenderElement};
use smithay::backend::renderer::Renderer;
use smithay::utils::{Physical, Rectangle};

pub(crate) type PhysicalRect = Rectangle<i32, Physical>;

/// The damage still to be painted, walked from the topmost element down.
#[derive(Debug, Clone)]
pub(crate) struct Occlusion {
    /// The frame's whole area, damaged or not.
    output: PhysicalRect,
    damage: Vec<PhysicalRect>,
    /// Opaque area of the elements visited so far (all above the next),
    /// damaged or not: drawing only ever uses it inside the damage, and
    /// [`Occlusion::shown`] needs all of it.
    covered: Vec<PhysicalRect>,
    shown: bool,
    rendered: usize,
    culled: usize,
}

impl Occlusion {
    pub(crate) fn new(output: PhysicalRect, damage: &[PhysicalRect]) -> Self {
        Self {
            output,
            damage: damage.iter().copied().filter(|r| !r.is_empty()).collect(),
            covered: Vec::new(),
            shown: false,
            rendered: 0,
            culled: 0,
        }
    }

    /// Visit the next element down: `geometry` in frame pixels, `opaque`
    /// relative to its top-left as `Element::opaque_regions` reports it.
    /// Returns the frame-space damage the element must repaint; empty
    /// means it is culled.
    pub(crate) fn visit(
        &mut self,
        geometry: PhysicalRect,
        opaque: impl IntoIterator<Item = PhysicalRect>,
    ) -> Vec<PhysicalRect> {
        // An element clipped to nothing keeps a place, which Smithay's
        // overlap test counts as inside whatever surrounds it (#3144).
        if geometry.is_empty() {
            self.shown = false;
            self.culled += 1;
            return Vec::new();
        }
        let clipped = self
            .damage
            .iter()
            .filter_map(|d| d.intersection(geometry))
            .collect::<Vec<_>>();
        let visible = if clipped.is_empty() || self.covered.is_empty() {
            clipped
        } else {
            Rectangle::subtract_rects_many(clipped, self.covered.iter().copied())
        };
        // A frame that repaints only part of the output (the panel, the
        // cursor) still shows what it leaves alone: whether the element
        // shows is decided over the whole output, not the damage.
        self.shown = !visible.is_empty()
            || geometry.intersection(self.output).is_some_and(|on_output| {
                self.covered.is_empty()
                    || !Rectangle::subtract_rects_many([on_output], self.covered.iter().copied())
                        .is_empty()
            });
        // Rounding in scaled elements may overshoot by a pixel; an element
        // never hides more than it draws.
        self.covered.extend(opaque.into_iter().filter_map(|mut r| {
            r.loc += geometry.loc;
            r.intersection(geometry)
        }));
        if visible.is_empty() {
            self.culled += 1;
        } else {
            self.rendered += 1;
        }
        visible
    }

    /// Whether some of the element last visited shows on the output, not
    /// under an opaque element above it, whether or not it was repainted.
    pub(crate) fn shown(&self) -> bool {
        self.shown
    }

    /// A solid fill (`frame.clear`) over `rects`: returns what to fill,
    /// and hides what is under it when the colour is opaque.
    pub(crate) fn visit_fill(&mut self, rects: &[PhysicalRect], opaque: bool) -> Vec<PhysicalRect> {
        let clipped = rects
            .iter()
            .flat_map(|r| self.damage.iter().filter_map(|d| d.intersection(*r)))
            .collect::<Vec<_>>();
        let visible = Rectangle::subtract_rects_many(clipped, self.covered.iter().copied());
        if opaque {
            self.covered.extend(rects.iter().copied());
        }
        visible
    }

    /// The damage nothing opaque covers: what the background clear paints.
    pub(crate) fn uncovered(&self) -> Vec<PhysicalRect> {
        Rectangle::subtract_rects_many(self.damage.iter().copied(), self.covered.iter().copied())
    }

    /// Let everything still to visit repaint `rects` again, whatever
    /// covers them: a background blur's sample area, which reads what is
    /// under its surface (Mutter takes it out of the opaque region).
    pub(crate) fn uncover(&mut self, rects: &[PhysicalRect]) {
        if self.covered.is_empty() || rects.is_empty() {
            return;
        }
        self.covered = Rectangle::subtract_rects_many(
            std::mem::take(&mut self.covered),
            rects.iter().copied(),
        );
    }

    pub(crate) fn rendered(&self) -> usize {
        self.rendered
    }

    pub(crate) fn culled(&self) -> usize {
        self.culled
    }

    /// Plan one pass, front to back like the slice: per element, the
    /// frame-space damage it repaints (empty when culled).
    pub(crate) fn plan<E: Element>(
        &mut self,
        scale: f64,
        elements: &[E],
    ) -> Vec<Vec<PhysicalRect>> {
        elements
            .iter()
            .map(|element| {
                let geometry = element.geometry(scale.into());
                self.visit(geometry, element.opaque_regions(scale.into()))
            })
            .collect()
    }
}

/// Draw one planned pass bottom to top. Each element gets only its
/// visible damage. With `opaque`, what an element drawn pixel for pixel
/// declares opaque is drawn without blending, as Mutter draws opaque
/// regions: on llvmpipe a blended pixel also reads the one beneath it
/// (#503).
pub(crate) fn draw_planned<R, E>(
    frame: &mut R::Frame<'_, '_>,
    scale: f64,
    elements: &[E],
    plan: &[Vec<PhysicalRect>],
    opaque: bool,
) -> Result<(), R::Error>
where
    R: Renderer,
    E: RenderElement<R>,
{
    for (element, visible) in elements.iter().zip(plan).rev() {
        if visible.is_empty() {
            continue;
        }
        let geometry = element.geometry(scale.into());
        let damage: Vec<PhysicalRect> = visible
            .iter()
            .map(|r| {
                let mut r = *r;
                r.loc -= geometry.loc;
                r
            })
            .collect();
        let opaque_regions = drawn_opaque_regions(element, geometry, scale, opaque);
        element.draw(frame, element.src(), geometry, &damage, &opaque_regions)?;
    }
    Ok(())
}

/// What `element`, drawn at `geometry`, may draw without blending: its
/// opaque regions with `opaque`, none otherwise. Only on a target without
/// a transform: on the nested (flipped) target GLES left the opaque
/// regions in the wrong place. And only for an element drawn pixel for
/// pixel from its buffer: a scaled one (an overview preview, a window
/// opening) rounds its opaque region out over edge pixels it covers only
/// in part.
pub(crate) fn drawn_opaque_regions<E: Element>(
    element: &E,
    geometry: PhysicalRect,
    scale: f64,
    opaque: bool,
) -> smithay::backend::renderer::utils::OpaqueRegions<i32, Physical> {
    let src = element.src().size;
    let one_to_one = (src.w - f64::from(geometry.size.w)).abs() < 0.5
        && (src.h - f64::from(geometry.size.h)).abs() < 0.5;
    if opaque && one_to_one {
        element.opaque_regions(scale.into())
    } else {
        Default::default()
    }
}

/// What one drawn frame did: elements repainted and culled, and for each
/// scene element (front to back) whether any of it shows on the output
/// ([`Occlusion::shown`]), repainted this frame or not.
#[derive(Debug, Clone, Default)]
pub(crate) struct Drawn {
    pub rendered: usize,
    pub culled: usize,
    pub scene_visible: Vec<bool>,
}

/// One output's last drawn frame, published in the compositor state
/// (`frame_cost`) so CI can see overdraw without a profiler.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FrameCost {
    pub rendered: usize,
    pub culled: usize,
    pub damage_rects: usize,
    pub damage_area: i64,
    /// The box around this frame's damage, in output pixels before any
    /// rotation: what the frame repainted lies inside it (#1154).
    pub damage_bounds: Option<PhysicalRect>,
    pub output_area: i64,
    /// Windows with at least one element showing on the output, whether
    /// or not this frame's damage repainted them.
    pub drawn_windows: Vec<u64>,
    /// Windows in the scene with every element under opaque elements
    /// above them.
    pub culled_windows: Vec<u64>,
    /// The session was locked for this frame.
    pub locked: bool,
    /// The frame drew the output's lock surface (ext-session-lock).
    pub lock_surface: bool,
    /// Surface trees other than the lock surface and the pointer the
    /// frame drew: windows, layers, popups, a drag icon. None while
    /// locked (ext-session-lock-v1: only lock surfaces show).
    pub content_roots: usize,
}

impl FrameCost {
    /// `owners` lines up with `drawn.scene_visible` (the scene elements,
    /// front to back); `None` marks a layer or lock surface.
    pub(crate) fn new(
        drawn: &Drawn,
        owners: &[Option<u64>],
        damage: &[PhysicalRect],
        output: smithay::utils::Size<i32, Physical>,
    ) -> Self {
        let mut drawn_windows = Vec::new();
        let mut culled_windows = Vec::new();
        for (owner, visible) in owners.iter().zip(&drawn.scene_visible) {
            let Some(id) = *owner else { continue };
            if *visible {
                drawn_windows.push(id);
            } else {
                culled_windows.push(id);
            }
        }
        drawn_windows.sort_unstable();
        drawn_windows.dedup();
        culled_windows.sort_unstable();
        culled_windows.dedup();
        // A window partly drawn (a popup over another window) is drawn.
        culled_windows.retain(|id| drawn_windows.binary_search(id).is_err());
        Self {
            rendered: drawn.rendered,
            culled: drawn.culled,
            damage_rects: damage.len(),
            damage_area: area(damage),
            damage_bounds: damage.iter().copied().reduce(Rectangle::merge),
            output_area: i64::from(output.w.max(0)) * i64::from(output.h.max(0)),
            drawn_windows,
            culled_windows,
            ..Self::default()
        }
    }

    /// A frame the display reads straight from the buffer of scene element
    /// `index`: nothing drawn, every other element hidden.
    #[cfg(feature = "drm")]
    pub(crate) fn scanned_out(
        index: usize,
        owners: &[Option<u64>],
        output: smithay::utils::Size<i32, Physical>,
    ) -> Self {
        let drawn = Drawn {
            rendered: 0,
            culled: owners.len().saturating_sub(1),
            scene_visible: (0..owners.len()).map(|at| at == index).collect(),
        };
        Self::new(&drawn, owners, &[], output)
    }

    /// Record windows shown outside the primary composite (e.g. on KMS overlay
    /// planes) so they are not marked hidden or suspended.
    #[cfg(any(feature = "drm", test))]
    pub(crate) fn mark_shown(&mut self, owners: impl IntoIterator<Item = u64>) {
        for id in owners {
            if let Err(pos) = self.drawn_windows.binary_search(&id) {
                self.drawn_windows.insert(pos, id);
            }
            if let Ok(pos) = self.culled_windows.binary_search(&id) {
                self.culled_windows.remove(pos);
            }
        }
    }

    /// What the frame drew besides its scene elements' owners: whether
    /// the session was locked, whether the output's lock surface was
    /// among the drawn roots and how many other roots there were.
    pub(crate) fn with_roots(self, locked: bool, lock_surface: bool, content_roots: usize) -> Self {
        Self {
            locked,
            lock_surface,
            content_roots,
            ..self
        }
    }

    pub(crate) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "rendered": self.rendered,
            "culled": self.culled,
            "damage_rects": self.damage_rects,
            "damage_area": self.damage_area,
            "damage_bounds": self.damage_bounds.map(|r| [r.loc.x, r.loc.y, r.size.w, r.size.h]),
            "output_area": self.output_area,
            "drawn_windows": self.drawn_windows,
            "culled_windows": self.culled_windows,
            "locked": self.locked,
            "lock_surface": self.lock_surface,
            "content_roots": self.content_roots,
        })
    }
}

/// How often a hidden window's surfaces get frame callbacks (#503).
/// Mutter sends an obscured surface none until it shows again; a slow
/// beat instead keeps clients that wait on a callback before acting on
/// anything (a configure's commit, a hidden video's position) live,
/// until they are told they are suspended (`crate::suspend`).
pub(crate) const HIDDEN_FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_millis(995);

/// Windows something on screen shows: drawn on some output, or in the
/// scene (`scene`: active workspace, not minimized) and not wholly culled
/// on every output that drew it. Every other window is hidden: another
/// workspace, minimized, or behind opaque windows. Callers exempt frames
/// that show window clones (overview, switcher) or stream windows (casts).
pub(crate) fn shown_windows<'a>(
    scene: &[u64],
    costs: impl IntoIterator<Item = &'a FrameCost>,
) -> Vec<u64> {
    let mut drawn = Vec::new();
    let mut culled = Vec::new();
    for cost in costs {
        drawn.extend_from_slice(&cost.drawn_windows);
        culled.extend_from_slice(&cost.culled_windows);
    }
    let mut shown: Vec<u64> = scene
        .iter()
        .copied()
        .filter(|id| !culled.contains(id))
        .chain(drawn)
        .collect();
    shown.sort_unstable();
    shown.dedup();
    shown
}

/// Total area of non-overlapping rectangles.
pub(crate) fn area(rects: &[PhysicalRect]) -> i64 {
    rects
        .iter()
        .map(|r| i64::from(r.size.w.max(0)) * i64::from(r.size.h.max(0)))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::backend::renderer::element::{
        solid::SolidColorRenderElement, utils::RescaleRenderElement, Id, Kind,
    };
    use smithay::backend::renderer::Color32F;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> PhysicalRect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn solid(geometry: PhysicalRect, alpha: f32) -> SolidColorRenderElement {
        SolidColorRenderElement::new(
            Id::new(),
            geometry,
            0usize,
            Color32F::new(alpha, 0.0, 0.0, alpha),
            Kind::Unspecified,
        )
    }

    const OUTPUT: (i32, i32) = (1280, 800);

    fn full() -> PhysicalRect {
        rect(0, 0, OUTPUT.0, OUTPUT.1)
    }

    #[test]
    fn fullscreen_opaque_window_culls_everything_beneath() {
        let mut occlusion = Occlusion::new(full(), &[full()]);
        // Front to back: fullscreen window, two stacked windows, wallpaper.
        let scene = [
            solid(full(), 1.0),
            solid(rect(100, 100, 640, 420), 1.0),
            solid(rect(300, 200, 640, 420), 1.0),
        ];
        let plan = occlusion.plan(1.0, &scene);
        assert_eq!(plan[0], vec![full()]);
        assert!(plan[1].is_empty() && plan[2].is_empty());
        let paper = occlusion.plan(1.0, &[solid(full(), 1.0)]);
        assert!(paper[0].is_empty());
        assert!(occlusion.uncovered().is_empty(), "no background clear left");
        assert_eq!((occlusion.rendered(), occlusion.culled()), (1, 3));
    }

    #[test]
    fn translucent_elements_never_hide_what_is_beneath() {
        let mut occlusion = Occlusion::new(full(), &[full()]);
        let plan = occlusion.plan(1.0, &[solid(full(), 0.5), solid(rect(10, 10, 50, 50), 1.0)]);
        assert_eq!(plan[0], vec![full()]);
        assert_eq!(plan[1], vec![rect(10, 10, 50, 50)]);
        assert_eq!(occlusion.culled(), 0);
        // A surface element at alpha < 1 (fading, overview previews)
        // reports no opaque regions; the visitor trusts that.
        let mut occlusion = Occlusion::new(full(), &[full()]);
        occlusion.visit(full(), std::iter::empty());
        assert_eq!(occlusion.visit(full(), std::iter::empty()), vec![full()]);
    }

    #[test]
    fn partially_covered_element_repaints_only_its_uncovered_part() {
        let mut occlusion = Occlusion::new(full(), &[full()]);
        occlusion.visit(rect(0, 0, 640, 800), [rect(0, 0, 640, 800)]);
        let visible = occlusion.visit(rect(320, 100, 640, 400), std::iter::empty());
        assert_eq!(area(&visible), 320 * 400);
        assert!(visible.iter().all(|r| r.loc.x >= 640));
    }

    #[test]
    fn a_blur_sample_area_repaints_beneath_opaque_surfaces() {
        // An opaque window with a blur region: what is under its sample
        // area repaints for the blur to read, the rest stays culled.
        let mut occlusion = Occlusion::new(full(), &[full()]);
        let window = rect(100, 100, 400, 300);
        assert_eq!(
            occlusion.visit(window, [rect(0, 0, 400, 300)]),
            vec![window]
        );
        let sample = rect(152, 152, 196, 96);
        occlusion.uncover(&[sample]);
        let below = occlusion.visit(full(), [rect(0, 0, OUTPUT.0, OUTPUT.1)]);
        assert_eq!(
            area(&below),
            i64::from(OUTPUT.0 * OUTPUT.1) - 400 * 300 + 196 * 96
        );
        assert!(below.iter().any(|r| r.contains((200, 200))));
        assert!(!below.iter().any(|r| r.contains((120, 120))));
    }

    /// #3144: an element clipped to nothing keeps a place inside the
    /// output; it is culled, so its window gets no full-rate callbacks.
    #[test]
    fn a_fully_clipped_element_is_culled() {
        let mut occlusion = Occlusion::new(full(), &[full()]);
        let visible = occlusion.visit(rect(100, 100, 0, 0), std::iter::empty());
        assert!(visible.is_empty());
        assert!(!occlusion.shown());
        assert_eq!((occlusion.rendered(), occlusion.culled()), (0, 1));
    }

    #[test]
    fn client_opaque_region_excludes_shadow_margins() {
        // A CSD window: 24px shadow all round, opaque only inside it.
        let mut occlusion = Occlusion::new(full(), &[full()]);
        let window = rect(100, 100, 688, 468);
        occlusion.visit(window, [rect(24, 24, 640, 420)]);
        let below = occlusion.visit(window, std::iter::empty());
        assert_eq!(
            area(&below),
            688 * 468 - 640 * 420,
            "the shadow band shows through"
        );
        assert!(below.iter().all(|r| !r.overlaps(rect(124, 124, 640, 420))));
    }

    #[test]
    fn opaque_regions_are_clipped_to_the_element() {
        let mut occlusion = Occlusion::new(full(), &[full()]);
        // A rounding overshoot claiming one pixel past the right edge.
        occlusion.visit(rect(0, 0, 100, 100), [rect(0, 0, 101, 100)]);
        assert_eq!(
            occlusion.visit(rect(100, 0, 10, 10), std::iter::empty()),
            vec![rect(100, 0, 10, 10)]
        );
    }

    #[test]
    fn only_damage_is_repainted_and_disjoint_rects_stay_separate() {
        let clock = rect(600, 0, 80, 32);
        let progress = rect(200, 700, 300, 8);
        let mut occlusion = Occlusion::new(full(), &[clock, progress]);
        let plan = occlusion.plan(
            1.0,
            &[solid(rect(100, 300, 640, 420), 1.0), solid(full(), 1.0)],
        );
        assert_eq!(
            plan[0],
            vec![progress],
            "the window repaints only its own damage"
        );
        assert_eq!(plan[1], vec![clock]);
        assert_eq!(occlusion.culled(), 0);
        // A window entirely outside the damage is culled, yet it shows.
        let mut occlusion = Occlusion::new(full(), &[clock]);
        assert!(occlusion
            .visit(rect(0, 100, 50, 50), std::iter::empty())
            .is_empty());
        assert!(occlusion.shown());
    }

    #[test]
    fn a_partial_frame_decides_what_shows_over_the_whole_output() {
        // The panel repaints alone over an opaque fullscreen window and
        // the window it hides (the frame after G-OCCLUSION-CULL's
        // fullscreen request).
        let panel = rect(0, 0, 1280, 38);
        let mut occlusion = Occlusion::new(full(), &[panel]);
        assert_eq!(occlusion.visit(panel, [rect(0, 0, 1280, 38)]), vec![panel]);
        assert!(occlusion.shown());
        assert!(occlusion.visit(full(), [full()]).is_empty());
        assert!(occlusion.shown(), "the fullscreen window still shows");
        assert!(occlusion
            .visit(rect(470, 356, 640, 420), [rect(0, 0, 640, 420)])
            .is_empty());
        assert!(!occlusion.shown(), "the window beneath it is hidden");
        assert_eq!((occlusion.rendered(), occlusion.culled()), (1, 2));
        // Off the output is not shown, whatever covers it.
        assert!(occlusion
            .visit(rect(1280, 0, 640, 420), std::iter::empty())
            .is_empty());
        assert!(!occlusion.shown());
    }

    #[test]
    fn opaque_fills_cover_and_translucent_fills_do_not() {
        let mut occlusion = Occlusion::new(full(), &[full()]);
        let strip = [rect(0, 0, 1280, 100)];
        assert_eq!(occlusion.visit_fill(&strip, false), strip.to_vec());
        assert_eq!(area(&occlusion.uncovered()), 1280 * 800);
        assert_eq!(occlusion.visit_fill(&strip, true), strip.to_vec());
        assert_eq!(area(&occlusion.uncovered()), 1280 * 700);
        assert!(occlusion
            .visit(rect(0, 0, 1280, 100), std::iter::empty())
            .is_empty());
    }

    #[test]
    fn frame_cost_names_windows_whose_every_element_was_culled() {
        let drawn = Drawn {
            rendered: 3,
            culled: 3,
            // Front to back: layer, fullscreen window 7, its popup, then
            // window 5 (two surfaces) and window 9 with a visible popup.
            scene_visible: vec![true, true, true, false, false, true, false],
        };
        let owners = [None, Some(7), Some(7), Some(5), Some(5), Some(9), Some(9)];
        let cost = FrameCost::new(&drawn, &owners, &[full()], OUTPUT.into());
        assert_eq!(cost.drawn_windows, vec![7, 9]);
        assert_eq!(cost.culled_windows, vec![5]);
        assert_eq!(
            (cost.damage_area, cost.output_area),
            (1280 * 800, 1280 * 800)
        );
        let json = cost.to_json();
        assert_eq!(json["culled"], 3);
        assert_eq!(json["culled_windows"], serde_json::json!([5]));
    }

    #[test]
    fn frame_cost_bounds_the_damage_it_repainted() {
        let drawn = Drawn::default();
        // The bar clock's tick and a pointer move: two small rectangles,
        // published with the box around them (#1154).
        let damage = [rect(594, 10, 94, 11), rect(637, 399, 24, 24)];
        let cost = FrameCost::new(&drawn, &[], &damage, OUTPUT.into());
        assert_eq!(cost.damage_area, 94 * 11 + 24 * 24);
        assert_eq!(cost.damage_bounds, Some(rect(594, 10, 94, 413)));
        assert_eq!(
            cost.to_json()["damage_bounds"],
            serde_json::json!([594, 10, 94, 413])
        );
        let idle = FrameCost::new(&drawn, &[], &[], OUTPUT.into());
        assert_eq!(idle.to_json()["damage_bounds"], serde_json::Value::Null);
    }

    #[test]
    fn hidden_windows_are_off_scene_or_wholly_culled() {
        let cost = |drawn: Vec<u64>, culled: Vec<u64>| FrameCost {
            drawn_windows: drawn,
            culled_windows: culled,
            ..FrameCost::default()
        };
        // 1 drawn, 2 culled, 3 on another workspace (not in the scene),
        // 4 in the scene but not yet drawn (no buffer, or no frame yet).
        let costs = [cost(vec![1], vec![2])];
        assert_eq!(shown_windows(&[1, 2, 4], &costs), vec![1, 4]);
        // A window culled on one output but drawn on another shows.
        let costs = [cost(vec![1], vec![2]), cost(vec![2], vec![])];
        assert_eq!(shown_windows(&[1, 2], &costs), vec![1, 2]);
        // Before any frame nothing is known to be culled.
        assert_eq!(shown_windows(&[1], &[]), vec![1]);
    }

    #[test]
    fn rescaled_elements_report_scaled_opaque_regions() {
        // Scroll mode draws a column stretched horizontally.
        let element = RescaleRenderElement::from_element(
            solid(rect(0, 0, 400, 300), 1.0),
            (0, 0).into(),
            (1.5, 1.0),
        );
        let mut occlusion = Occlusion::new(full(), &[full()]);
        occlusion.plan(1.0, std::slice::from_ref(&element));
        assert!(occlusion
            .visit(rect(0, 0, 600, 300), std::iter::empty())
            .is_empty());
        assert!(!occlusion
            .visit(rect(0, 0, 601, 300), std::iter::empty())
            .is_empty());
    }

    #[test]
    fn frame_cost_mark_shown_keeps_overlay_windows_visible_and_unculled() {
        let mut cost = FrameCost {
            drawn_windows: vec![3],
            culled_windows: vec![7, 9],
            ..FrameCost::default()
        };
        cost.mark_shown([7, 3, 12]);
        assert_eq!(cost.drawn_windows, vec![3, 7, 12]);
        assert_eq!(cost.culled_windows, vec![9]);
        assert_eq!(shown_windows(&[3, 7, 9, 12], &[cost]), vec![3, 7, 12]);
    }
}
