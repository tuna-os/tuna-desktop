//! GNOME 51's panel menu close (`boxpointer.js` `BoxPointer.close`, tag
//! 51.0) for the GTK shell's panel popovers, its on-screen keyboard's
//! popups, and the login screen's menus and keyboard popups
//! (`tuna-greeter`, in greeter mode).
//!
//! GTK hides a popover at once: its `closed` signal, visibility, focus and
//! accessible state all change in the same main-loop turn, and an outside
//! click unmaps the xdg_popup before GTK even hears of it. So the shell
//! closes its menus logically at once and the compositor draws the close:
//! while a menu of such a layer ([`BoxPointerLayer::menu_kind`]) is shown its
//! last frame is retained (imported elements, no copy), and when the popup
//! goes that frame is copied once into a texture and eased out over
//! `POPUP_ANIMATION_TIME` with EASE_OUT_QUAD: opacity 1→0 and, unless the
//! close is fade-only, a rise of `-arrow-rise` (6 px) and a shrink to 96%
//! about the menu's top centre. A menu standing above its button (the
//! login screen's bottom row, a popup above its key) has its arrow at the
//! bottom: it drops 6 px and shrinks about its bottom centre. The
//! keyboard's extended-key popup drops 10 px ([`rise`]). The ghost is never
//! an input target.
//!
//! `PopupMenu.close` animates FULL by default; `PopupMenuManager` closes
//! the old menu fade-only when another menu takes over, which here is a
//! close while another grabbed menu of the same bar is up. Reduced Motion
//! keeps only the fade, animations off (or a suspended frame: overview,
//! gesture, slide, lock) draws nothing, and the slow-down factor stretches
//! the duration. A menu that opens again drops its ghost, as GNOME's
//! `open` replaces the close transition.
//!
//! The keyboard's extended-key and language popups (`keyboard.js`
//! `NoGrabPopup`) take no grab, and every close of theirs is FULL. Those of
//! the login screen's keyboard (extended keys only: its prompt has no
//! language menu) share its layer with tooltips, which get no ghost: the
//! popup's positioner tells them apart ([`BoxPointerLayer::menu_kind`]).
//!
//! A panel button hidden under its open menu closes it without animation
//! (`PanelMenu.Button.vfunc_hide`, `js/ui/panelMenu.js:149-154`:
//! `menu.close({animate: false})`, so `_getPopupAnimationFromParams`
//! picks `PopupAnimation.NONE`, `popupMenu.js:1103-1110`). The shell says
//! so (`CloseMenuUnanimated`) before GTK drops the popup; the two arrive
//! on different sockets, so the panel popup that goes within
//! [`UNANIMATED_PAIRING`] of the request gets no ghost, whichever came
//! first. A popup of another layer never answers the request.
use crate::layer::{BoxPointerLayer, MenuKind};
use crate::size_change::{RectF, Snapshot};
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Size};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};
use tuna_shell_control::motion::MotionPolicy;

/// `boxpointer.js` POPUP_ANIMATION_TIME.
pub const MENU_MS: f64 = 150.0;
/// `-arrow-rise` of `.popup-menu-boxpointer` (`$base_padding`).
pub const RISE: f64 = 6.0;
/// `BoxPointer.close` shrinks the menu to 96%.
pub const SCALE: f64 = 0.96;
/// `-arrow-rise` of the extended-key popup's BoxPointer.
pub const SUBKEYS_RISE: f64 = tuna_shell_control::SUBKEYS_RISE;
pub use tuna_shell_control::SUBKEYS_OFFSET;

/// How far a closing menu of `kind` rises, told by its positioner's offset.
pub fn rise(kind: MenuKind, offset: Point<i32, Logical>) -> f64 {
    if kind == MenuKind::NoGrab && offset == Point::from(SUBKEYS_OFFSET) {
        SUBKEYS_RISE
    } else {
        RISE
    }
}

/// Retained copies are bounded like window destroy effects.
const MAX_GHOSTS: usize = 8;
/// How far apart (real time) a `CloseMenuUnanimated` and the popup going
/// may arrive and still be one close: the shell sends the request in the
/// same main-loop turn GTK destroys the popup.
pub const UNANIMATED_PAIRING: Duration = Duration::from_millis(500);

/// Whether a menu close at `close` is the one the shell asked to go
/// unanimated at `request` (either may arrive first).
pub fn pairs_with_unanimated(request: Instant, close: Instant) -> bool {
    close.saturating_duration_since(request) <= UNANIMATED_PAIRING
        && request.saturating_duration_since(close) <= UNANIMATED_PAIRING
}

pub fn duration(policy: MotionPolicy) -> Duration {
    Duration::from_secs_f64(policy.adjust_ms(MENU_MS) / 1000.0)
}

/// Which side of its button a menu stands on; its arrow points back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Arrow on top (a panel menu).
    Below,
    /// Arrow at the bottom (a menu of the login screen's bottom row).
    Above,
}

impl Side {
    fn of(popup: &smithay::desktop::PopupKind) -> Self {
        if crate::popup::stands_above_anchor(popup) {
            Self::Above
        } else {
            Self::Below
        }
    }

    /// The point of the menu's window geometry it shrinks about: the
    /// middle of its arrow's edge.
    pub fn pivot(self, geometry: Rectangle<i32, Logical>) -> (f64, f64) {
        let geometry = geometry.to_f64();
        let y = match self {
            Self::Below => geometry.loc.y,
            Self::Above => geometry.loc.y + geometry.size.h,
        };
        (geometry.loc.x + geometry.size.w / 2.0, y)
    }
}

/// One frame of a closing menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub alpha: f64,
    /// Vertical translation toward the button, negative upward.
    pub dy: f64,
    pub scale: f64,
}

/// `BoxPointer.close` at linear `progress`: all properties ease out quad
/// from rest; `motion` is `useMotion && animate & SLIDE`.
pub fn frame(progress: f64, motion: bool, side: Side) -> Frame {
    frame_rising(progress, motion, side, RISE)
}

/// [`frame`] for a menu whose arrow rises `rise` pixels.
pub fn frame_rising(progress: f64, motion: bool, side: Side, rise: f64) -> Frame {
    let p = progress.clamp(0.0, 1.0);
    let e = 1.0 - (1.0 - p).powi(2);
    Frame {
        alpha: 1.0 - e,
        dy: match side {
            _ if !motion => 0.0,
            Side::Below => -rise * e,
            Side::Above => rise * e,
        },
        scale: if motion { 1.0 - (1.0 - SCALE) * e } else { 1.0 },
    }
}

/// `rect` (the copied surface) scaled about `pivot` ([`Side::pivot`]) and
/// then translated by `dy`.
pub fn transformed(rect: RectF, pivot: (f64, f64), f: Frame) -> RectF {
    Rectangle::new(
        (
            pivot.0 + (rect.loc.x - pivot.0) * f.scale,
            pivot.1 + (rect.loc.y - pivot.1) * f.scale + f.dy,
        )
            .into(),
        (rect.size.w * f.scale, rect.size.h * f.scale).into(),
    )
}

/// Whether an open popup replaces the close of an earlier menu of this
/// `kind`: it is the same surface, or the same menu made anew
/// ([`MenuKind::reopens_by_anchor`]).
fn replaces_close(kind: MenuKind, same_surface: bool, same_anchor: bool) -> bool {
    same_surface || (same_anchor && kind.reopens_by_anchor())
}

/// Whether the close of a menu is fade-only: another menu of the same bar
/// holds the grab (`PopupMenuManager` switching, `close({fadeOnly})`). A
/// keyboard's popup is no `PopupMenuManager` menu: its close is FULL.
pub fn fade_only(kind: MenuKind, sibling_grabbed: bool) -> bool {
    kind == MenuKind::Grabbed && sibling_grabbed
}

/// An open popup: its surface, its parent and the rectangle it hangs off.
struct Open {
    surface: WlSurface,
    parent: WlSurface,
    anchor: Option<Rectangle<i32, Logical>>,
}

struct Retained {
    parent: WlSurface,
    layer: BoxPointerLayer,
    kind: MenuKind,
    anchor: Option<Rectangle<i32, Logical>>,
    rect: Rectangle<i32, Logical>,
    side: Side,
    rise: f64,
    pivot: (f64, f64),
    scale: f64,
    elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>>,
}

pub struct Ghost {
    surface: WlSurface,
    parent: WlSurface,
    layer: BoxPointerLayer,
    kind: MenuKind,
    anchor: Option<Rectangle<i32, Logical>>,
    rect: RectF,
    side: Side,
    rise: f64,
    pivot: (f64, f64),
    snapshot: Snapshot,
    motion: bool,
    fade_only: bool,
    start: Duration,
    /// When the popup went, in real time (pairs an unanimated close).
    went: Instant,
}

#[derive(Default)]
pub struct MenuClose {
    retained: HashMap<WlSurface, Retained>,
    ghosts: Vec<Ghost>,
    history: VecDeque<serde_json::Value>,
    now: Duration,
    policy: MotionPolicy,
    /// A `CloseMenuUnanimated` waiting for its popup to go.
    unanimated: Option<Instant>,
}

impl MenuClose {
    pub fn running(&self) -> bool {
        !self.ghosts.is_empty()
    }

    fn progress(&self, ghost: &Ghost) -> f64 {
        let d = duration(self.policy).as_secs_f64();
        if d > 0.0 {
            self.now.saturating_sub(ghost.start).as_secs_f64() / d
        } else {
            1.0
        }
    }

    fn ghost_frame(&self, ghost: &Ghost) -> Frame {
        frame_rising(self.progress(ghost), ghost.motion, ghost.side, ghost.rise)
    }

    /// Closing menus of the layer `parent`, bottom to top.
    pub fn ghosts_of<'a>(&'a self, parent: &'a WlSurface) -> impl Iterator<Item = &'a Ghost> {
        self.ghosts.iter().filter(move |g| &g.parent == parent)
    }

    /// The ghost as a texture element for one output, drawn at scale 1.
    pub fn element(
        &self,
        ghost: &Ghost,
        renderer: &GlesRenderer,
        view: crate::runtime::View,
    ) -> Option<smithay::backend::renderer::element::texture::TextureRenderElement<GlesTexture>>
    {
        let f = self.ghost_frame(ghost);
        let r = transformed(ghost.rect, ghost.pivot, f);
        crate::size_change::snapshot_element(
            renderer,
            &ghost.snapshot,
            &crate::size_change::Frame {
                live: r,
                live_scale: (f.scale, f.scale),
                live_visible: false,
                snapshot: r,
                snapshot_alpha: f.alpha as f32,
            },
            view,
            None,
        )
    }

    fn record(&mut self, outcome: &str, fade_only: bool) {
        self.history.push_back(serde_json::json!({
            "outcome": outcome,
            "fade_only": fade_only,
            "motion": self.policy.allows_motion() && !fade_only,
            "at_ms": self.now.as_millis(),
            "duration_ms": duration(self.policy).as_millis(),
        }));
        while self.history.len() > 16 {
            self.history.pop_front();
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        let ghosts: Vec<_> = self
            .ghosts
            .iter()
            .map(|g| {
                let f = self.ghost_frame(g);
                let r = transformed(g.rect, g.pivot, f);
                serde_json::json!({
                    "elapsed_ms": self.now.saturating_sub(g.start).as_millis(),
                    "duration_ms": duration(self.policy).as_millis(),
                    "fade_only": g.fade_only,
                    "motion": g.motion,
                    "frame": {"alpha": f.alpha, "dy": f.dy, "scale": f.scale},
                    "rect": [r.loc.x, r.loc.y, r.size.w, r.size.h],
                })
            })
            .collect();
        serde_json::json!({
            "closing": ghosts,
            "retained": self.retained.len(),
            "unanimated_pending": self.unanimated.is_some(),
            "history": self.history,
        })
    }

    /// `menu.close({animate: false})` from a hidden panel button, asked at
    /// `at`: drop the ghost of a popup that already went, else let the
    /// next one to go close unanimated.
    pub fn close_unanimated(&mut self, at: Instant) {
        let before = self.ghosts.len();
        self.ghosts
            .retain(|g| !(g.layer.closes_unanimated() && pairs_with_unanimated(at, g.went)));
        if self.ghosts.len() < before {
            self.record("unanimated", false);
            self.unanimated = None;
        } else {
            self.unanimated = Some(at);
        }
    }

    /// Whether the popup of `layer` that went at `went` answers the waiting
    /// `CloseMenuUnanimated`, which is then spent.
    fn take_unanimated(&mut self, layer: BoxPointerLayer, went: Instant) -> bool {
        layer.closes_unanimated()
            && self
                .unanimated
                .take_if(|at| pairs_with_unanimated(*at, went))
                .is_some()
    }

    /// Retain this frame's menus of the panel and the on-screen keyboard
    /// (the login screen's when running as the `greeter`) and start a ghost
    /// for each one that went away since the last frame.
    pub fn step(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &crate::State,
        now: Duration,
        policy: MotionPolicy,
        allowed: bool,
        greeter: bool,
    ) {
        use smithay::backend::renderer::element::{
            surface::render_elements_from_surface_tree, Kind,
        };
        self.now = now;
        self.policy = policy;
        if !allowed || !policy.allows_fades() {
            self.retained.clear();
            self.ghosts.clear();
            self.unanimated = None;
            return;
        }
        let went = Instant::now();
        if self
            .unanimated
            .is_some_and(|at| went.saturating_duration_since(at) > UNANIMATED_PAIRING)
        {
            // Its popup never went (the menu was already closed).
            self.unanimated = None;
        }
        let mut previous = std::mem::take(&mut self.retained);
        let mut present: Vec<Open> = Vec::new();
        let mut grabbed_parents = HashSet::new();
        for (parent, (x, y), _) in crate::layer::layer_layout(state) {
            let Some(layer) = state.boxpointer_layer(&parent, greeter) else {
                continue;
            };
            for (popup, offset) in smithay::desktop::PopupManager::popups_for_surface(&parent) {
                let smithay::desktop::PopupKind::Xdg(xdg) = &popup else {
                    continue;
                };
                // Menus hang directly off the layer; nested popovers close
                // with their menu.
                if xdg.get_parent_surface().as_ref() != Some(&parent) {
                    continue;
                }
                let surface = popup.wl_surface().clone();
                let anchor = crate::popup::anchor_rect(&popup);
                present.push(Open {
                    surface: surface.clone(),
                    parent: parent.clone(),
                    anchor,
                });
                let grabbed = state.popup_grabbed(&surface);
                if grabbed {
                    grabbed_parents.insert(parent.clone());
                }
                // A menu stays one after an outside click releases its grab.
                let Some(kind) = previous
                    .get(&surface)
                    .map(|old| old.kind)
                    .or_else(|| layer.menu_kind(grabbed, crate::popup::positioned_above(&popup)))
                else {
                    continue;
                };
                let buffer =
                    smithay::backend::renderer::utils::with_renderer_surface_state(&surface, |s| {
                        s.surface_size()
                    })
                    .flatten();
                let geometry = popup.geometry();
                let origin = Point::<i32, Logical>::from((x, y)) + offset - geometry.loc;
                let elements = match buffer.filter(|size| size.w > 0 && size.h > 0) {
                    Some(size) => {
                        let rect = Rectangle::new(origin, size);
                        let scale = state.scale_for(rect).fractional_scale();
                        let elements = render_elements_from_surface_tree::<
                            _,
                            WaylandSurfaceRenderElement<GlesRenderer>,
                        >(
                            renderer,
                            &surface,
                            Point::<i32, Physical>::from((0, 0)),
                            scale,
                            1.0,
                            Kind::Unspecified,
                        );
                        (!elements.is_empty()).then_some((rect, scale, elements))
                    }
                    None => None,
                };
                match elements {
                    Some((rect, scale, elements)) => {
                        let side = Side::of(&popup);
                        let size = if geometry.is_empty() {
                            rect.size
                        } else {
                            geometry.size
                        };
                        let pivot = side.pivot(Rectangle::new(origin + geometry.loc, size));
                        self.retained.insert(
                            surface,
                            Retained {
                                parent: parent.clone(),
                                layer,
                                kind,
                                anchor,
                                rect,
                                side,
                                rise: rise(kind, crate::popup::positioner_offset(&popup)),
                                pivot,
                                scale,
                                elements,
                            },
                        );
                    }
                    // Nothing new to show (a null attach before the role
                    // goes): keep the last shown frame.
                    None => {
                        if let Some(old) = previous.remove(&surface) {
                            self.retained.insert(surface, old);
                        }
                    }
                }
            }
        }
        // Opening again replaces the close (BoxPointer.open eases from 0).
        let reopened = |surface: &WlSurface, parent: &WlSurface, kind, anchor: Option<_>| {
            present.iter().any(|open| {
                let same_anchor =
                    &open.parent == parent && anchor.is_some() && open.anchor == anchor;
                replaces_close(kind, &open.surface == surface, same_anchor)
            })
        };
        self.ghosts
            .retain(|g| !reopened(&g.surface, &g.parent, g.kind, g.anchor));
        for (surface, old) in previous {
            if reopened(&surface, &old.parent, old.kind, old.anchor) {
                continue;
            }
            let fade_only = fade_only(old.kind, grabbed_parents.contains(&old.parent));
            if self.take_unanimated(old.layer, went) {
                self.record("unanimated", fade_only);
                continue;
            }
            if self.ghosts.len() >= MAX_GHOSTS {
                self.record("snapshot-budget", fade_only);
                continue;
            }
            let Some(texture) = copy(renderer, &old) else {
                self.record("snapshot-failed", fade_only);
                continue;
            };
            self.record("started", fade_only);
            self.ghosts.push(Ghost {
                surface,
                parent: old.parent,
                layer: old.layer,
                kind: old.kind,
                anchor: old.anchor,
                rect: old.rect.to_f64(),
                side: old.side,
                rise: old.rise,
                pivot: old.pivot,
                snapshot: Snapshot {
                    texture,
                    id: smithay::backend::renderer::element::Id::new(),
                },
                motion: policy.allows_motion() && !fade_only,
                fade_only,
                start: now,
                went,
            });
        }
        let d = duration(policy);
        self.ghosts
            .retain(|g| now.saturating_sub(g.start) < d && !d.is_zero());
    }
}

fn copy(renderer: &mut GlesRenderer, retained: &Retained) -> Option<GlesTexture> {
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::renderer::{
        utils::draw_render_elements, Bind, Color32F, Frame as _, Offscreen, Renderer,
    };
    use smithay::utils::Transform;
    let size: Size<i32, Physical> = (
        (f64::from(retained.rect.size.w) * retained.scale).round() as i32,
        (f64::from(retained.rect.size.h) * retained.scale).round() as i32,
    )
        .into();
    let mut texture: GlesTexture = renderer
        .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
        .ok()?;
    {
        let mut target = renderer.bind(&mut texture).ok()?;
        let mut frame = renderer.render(&mut target, size, Transform::Normal).ok()?;
        let all = Rectangle::from_size(size);
        frame
            .clear(Color32F::new(0.0, 0.0, 0.0, 0.0), &[all])
            .ok()?;
        draw_render_elements(&mut frame, retained.scale, &retained.elements, &[all]).ok()?;
        let _ = frame.finish().ok()?;
    }
    Some(texture)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn closes_with_gnome_51_boxpointer_curve() {
        let policy = MotionPolicy::from_gnome(true, false, 1.0);
        assert_eq!(duration(policy), Duration::from_millis(150));
        assert_eq!(
            frame(0.0, true, Side::Below),
            Frame {
                alpha: 1.0,
                dy: 0.0,
                scale: 1.0
            }
        );
        // Ease-out quad: three quarters of the way at half time.
        let mid = frame(0.5, true, Side::Below);
        assert!(near(mid.alpha, 0.25) && near(mid.dy, -4.5) && near(mid.scale, 0.97));
        let end = frame(1.0, true, Side::Below);
        assert!(near(end.alpha, 0.0) && near(end.dy, -RISE) && near(end.scale, SCALE));
        assert_eq!(frame(2.0, true, Side::Below), end);
    }

    /// The date menu gnome-shell 51.2 closed
    /// (`tests/gnome-reference/transient-motion.js`), at each sampled time.
    #[test]
    fn a_panel_menu_closes_as_in_the_gnome_51_capture() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/transient-motion-reference.json"
        ))
        .unwrap();
        let gnome = &reference["families"]["panel-menu-close"];
        let eased: Vec<_> = gnome["transitions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                assert_eq!(t["duration_ms"], MENU_MS, "{t}");
                assert_eq!(t["delay_ms"], 0, "{t}");
                assert_eq!(t["mode"], "EASE_OUT_QUAD", "{t}");
                t["property"].as_str().unwrap()
            })
            .collect();
        assert_eq!(
            eased,
            [
                "opacity",
                "translation-x",
                "translation-y",
                "scale-x",
                "scale-y"
            ]
        );

        let samples = gnome["samples"].as_array().unwrap();
        let times: Vec<_> = samples
            .iter()
            .map(|s| s["t_ms"].as_f64().unwrap())
            .collect();
        assert_eq!(times, [0.0, 38.0, 75.0, 113.0, 150.0]);
        let pair = |v: &serde_json::Value| (v[0].as_f64().unwrap(), v[1].as_f64().unwrap());
        let rest = pair(&samples[0]["menu"]["position"]);
        for (sample, ms) in samples.iter().zip(times) {
            let menu = &sample["menu"];
            let near = |what: &str, tuna: f64, gnome: f64, tolerance: f64| {
                assert!(
                    (tuna - gnome).abs() <= tolerance,
                    "{ms} ms: {what} {tuna}, GNOME {gnome}"
                );
            };
            let f = frame(ms / MENU_MS, true, Side::Below);
            // GNOME keeps opacity as a whole number up to 255.
            let opacity = menu["opacity"].as_f64().unwrap() / 255.0;
            near("alpha", f.alpha, opacity, 0.005);
            let (scale_x, scale_y) = pair(&menu["scale"]);
            near("scale x", f.scale, scale_x, 0.001);
            near("scale y", f.scale, scale_y, 0.001);
            let (x, y) = pair(&menu["position"]);
            near("dx", 0.0, x - rest.0, 0.5);
            near("dy", f.dy, y - rest.1, 0.5);
            // GNOME's pivot is a share of the menu's size: the top centre.
            let (width, height) = pair(&menu["size"]);
            let geometry: RectF = Rectangle::new(rest.into(), (width, height).into());
            let pivot = Side::Below.pivot(geometry.to_i32_round());
            let share = pair(&menu["pivot"]);
            near("pivot x", pivot.0, rest.0 + share.0 * width, 0.5);
            near("pivot y", pivot.1, rest.1 + share.1 * height, 0.5);
        }
    }

    /// The extended-key popup gnome-shell 51.2 closed
    /// (`tests/gnome-reference/message-motion.js`), dropping toward its key.
    #[test]
    fn an_extended_key_popup_closes_as_in_the_gnome_51_capture() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/message-motion-reference.json"
        ))
        .unwrap();
        let gnome = &reference["families"]["key-popup-close"];
        let eased: Vec<_> = gnome["transitions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                assert_eq!(t["duration_ms"], MENU_MS, "{t}");
                assert_eq!(t["delay_ms"], 0, "{t}");
                assert_eq!(t["mode"], "EASE_OUT_QUAD", "{t}");
                t["property"].as_str().unwrap()
            })
            .collect();
        assert_eq!(
            eased,
            [
                "opacity",
                "translation-x",
                "translation-y",
                "scale-x",
                "scale-y"
            ]
        );
        let samples = gnome["samples"].as_array().unwrap();
        let times: Vec<_> = samples
            .iter()
            .map(|s| s["t_ms"].as_f64().unwrap())
            .collect();
        assert_eq!(times, [0.0, 50.0, 75.0, 100.0, 150.0]);
        for (sample, ms) in samples.iter().zip(times) {
            let popup = &sample["popup"];
            let near = |what: &str, tuna: f64, gnome: f64, tolerance: f64| {
                assert!(
                    (tuna - gnome).abs() <= tolerance,
                    "{ms} ms: {what} {tuna}, GNOME {gnome}"
                );
            };
            let f = frame_rising(ms / MENU_MS, true, Side::Above, SUBKEYS_RISE);
            let number = |v: &serde_json::Value| v.as_f64().unwrap();
            // GNOME keeps opacity as a whole number up to 255.
            near("alpha", f.alpha, number(&popup["opacity"]) / 255.0, 0.005);
            near("scale x", f.scale, number(&popup["scale"][0]), 0.001);
            near("scale y", f.scale, number(&popup["scale"][1]), 0.001);
            near("dx", 0.0, number(&popup["translation"][0]), 0.001);
            near("dy", f.dy, number(&popup["translation"][1]), 0.001);
        }
    }

    #[test]
    fn only_the_extended_key_popup_rises_ten_pixels() {
        let marked = Point::from(SUBKEYS_OFFSET);
        assert_eq!(rise(MenuKind::NoGrab, marked), SUBKEYS_RISE);
        // The language popup and every grabbed menu keep the panel's rise.
        assert_eq!(rise(MenuKind::NoGrab, Point::from((0, 0))), RISE);
        assert_eq!(rise(MenuKind::Grabbed, marked), RISE);
    }

    #[test]
    fn fade_only_and_reduced_motion_drop_the_rise() {
        // PopupMenuManager switching closes the old menu fade-only.
        assert!(fade_only(MenuKind::Grabbed, true));
        assert!(!fade_only(MenuKind::Grabbed, false));
        // A keyboard's popup closing as a login menu opens is still FULL.
        assert!(!fade_only(MenuKind::NoGrab, true));
        let faded = frame(0.5, false, Side::Below);
        assert!(near(faded.alpha, 0.25));
        assert_eq!((faded.dy, faded.scale), (0.0, 1.0));
        let reduced = MotionPolicy::from_gnome(true, true, 1.0);
        assert!(reduced.allows_fades() && !reduced.allows_motion());
        let off = MotionPolicy::from_gnome(false, false, 1.0);
        assert!(!off.allows_fades());
        // GNOME's slow-down factor stretches the close.
        let slow = MotionPolicy::from_gnome(true, false, 2.0);
        assert_eq!(duration(slow), Duration::from_millis(300));
    }

    #[test]
    fn shrinks_about_the_top_centre_and_rises() {
        let rect: RectF = Rectangle::new((100.0, 30.0).into(), (200.0, 100.0).into());
        let pivot = Side::Below.pivot(rect.to_i32_round());
        assert_eq!(pivot, (200.0, 30.0));
        assert_eq!(
            transformed(rect, pivot, frame(0.0, true, Side::Below)),
            rect
        );
        let end = transformed(rect, pivot, frame(1.0, true, Side::Below));
        assert!(near(end.loc.x, 104.0) && near(end.size.w, 192.0));
        assert!(near(end.loc.y, 24.0) && near(end.size.h, 96.0));
        // The centre stays put horizontally.
        assert!(near(end.loc.x + end.size.w / 2.0, 200.0));
    }

    #[test]
    fn a_menu_above_its_button_drops_and_shrinks_about_its_bottom_centre() {
        // boxpointer.js: the arrow's side turns the rise; the login
        // screen's bottom menus open from +6 px and close back to it.
        let rect: RectF = Rectangle::new((100.0, 630.0).into(), (200.0, 100.0).into());
        let pivot = Side::Above.pivot(rect.to_i32_round());
        assert_eq!(pivot, (200.0, 730.0));
        let start = frame(0.0, true, Side::Above);
        assert_eq!(transformed(rect, pivot, start), rect);
        let mid = frame(0.5, true, Side::Above);
        assert!(near(mid.alpha, 0.25) && near(mid.dy, 4.5) && near(mid.scale, 0.97));
        let end = frame(1.0, true, Side::Above);
        assert!(near(end.alpha, 0.0) && near(end.dy, RISE) && near(end.scale, SCALE));
        // The bottom edge moves down by the rise alone.
        let drawn = transformed(rect, pivot, end);
        assert!(near(drawn.loc.y + drawn.size.h, 736.0) && near(drawn.size.h, 96.0));
        assert!(near(drawn.loc.x + drawn.size.w / 2.0, 200.0));
        // Fade-only and Reduced Motion do not move it either.
        let faded = frame(0.5, false, Side::Above);
        assert_eq!((faded.dy, faded.scale), (0.0, 1.0));
    }

    #[test]
    fn a_hidden_buttons_close_pairs_whichever_arrives_first() {
        // panelMenu.js:149-154: the request and the popup going are one
        // close when they arrive within the pairing window, either order.
        let at = Instant::now();
        assert!(pairs_with_unanimated(at, at));
        assert!(pairs_with_unanimated(at, at + Duration::from_millis(30)));
        assert!(pairs_with_unanimated(at + Duration::from_millis(30), at));
        assert!(pairs_with_unanimated(at, at + UNANIMATED_PAIRING));
        // A later, ordinary close still animates.
        assert!(!pairs_with_unanimated(
            at,
            at + UNANIMATED_PAIRING + Duration::from_millis(1)
        ));
        assert!(!pairs_with_unanimated(
            at + UNANIMATED_PAIRING + Duration::from_millis(1),
            at
        ));
    }

    #[test]
    fn an_unanimated_request_waits_for_its_popup_and_is_recorded() {
        let mut close = MenuClose::default();
        let at = Instant::now();
        // No popup went yet: the request waits for the next one.
        close.close_unanimated(at);
        assert_eq!(close.unanimated, Some(at));
        assert_eq!(close.to_json()["unanimated_pending"], true);
        assert!(!close.running());
    }

    #[test]
    fn only_a_panel_menu_answers_an_unanimated_request() {
        // The request is a hidden panel button's: a keyboard popup going
        // meanwhile animates and leaves it for the panel menu.
        let at = Instant::now();
        let mut close = MenuClose::default();
        close.close_unanimated(at);
        assert!(!close.take_unanimated(BoxPointerLayer::Keyboard, at));
        assert!(!close.take_unanimated(BoxPointerLayer::LoginScreen, at));
        assert_eq!(close.unanimated, Some(at));
        assert!(close.take_unanimated(BoxPointerLayer::Panel, at));
        assert_eq!(close.unanimated, None);
    }

    #[test]
    fn a_keyboard_popup_opened_again_on_its_key_replaces_the_close() {
        // Either keyboard makes a new popup each time it opens one.
        assert!(replaces_close(MenuKind::NoGrab, false, true));
        assert!(!replaces_close(MenuKind::NoGrab, false, false));
        // A grabbed menu, the login screen's included, keeps its surface.
        assert!(replaces_close(MenuKind::Grabbed, true, true));
        assert!(!replaces_close(MenuKind::Grabbed, false, true));
    }
}
