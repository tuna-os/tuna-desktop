//! xdg popups: menus, context menus, combo boxes, popovers (#88).
//!
//! Smithay's [`PopupManager`] keeps the popup tree per parent surface
//! (an xdg toplevel or a layer surface). This module turns that tree
//! into placed rectangles in the global space, so the renderer can draw
//! each popup above its parent and the window manager can hit-test
//! popups before anything else. Placement follows Smithay's own
//! convention: a popup's window geometry sits at the parent's window
//! geometry origin plus the tree offset, and its surface origin is that
//! point minus the popup's own window-geometry offset.
//!
//! Hit-testing uses the configured popup rectangle (positioner size),
//! not buffer contents, so it is deterministic before the first buffer
//! and matches what the client was told.

use smithay::desktop::{PopupKind, PopupManager};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_positioner;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::{SurfaceCachedState, XdgPopupSurfaceData};

/// One popup placed in the global space.
#[derive(Debug, Clone)]
pub struct PlacedPopup {
    /// The popup's own surface.
    pub surface: WlSurface,
    /// Where the popup's surface origin (buffer 0,0) lands.
    pub origin: Point<i32, Logical>,
    /// The popup's window-geometry rectangle: what it covers.
    pub rect: Rectangle<i32, Logical>,
}

/// xdg window-geometry origin of `surface` within its buffer (client
/// shadows push it away from 0,0); zero for surfaces without one.
pub fn window_geometry_loc(surface: &WlSurface) -> Point<i32, Logical> {
    with_states(surface, |states| {
        states
            .cached_state
            .get::<SurfaceCachedState>()
            .current()
            .geometry
            .map(|g| g.loc)
            .unwrap_or_default()
    })
}

fn configured_size(popup: &PopupKind) -> smithay::utils::Size<i32, Logical> {
    match popup {
        PopupKind::Xdg(_) => with_states(popup.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgPopupSurfaceData>()
                .map(|data| data.lock().unwrap().current.geometry.size)
                .unwrap_or_default()
        }),
        PopupKind::InputMethod(_) => popup.geometry().size,
    }
}

/// Where a window's surface origin (buffer 0,0) lands so that its xdg
/// window geometry (the visible window, inside client-side shadows)
/// sits at `window_loc`.
pub fn surface_origin(surface: &WlSurface, window_loc: Point<i32, Logical>) -> Point<i32, Logical> {
    window_loc - window_geometry_loc(surface)
}

/// Where a surface is drawn: its buffer's corner (0,0) in the global
/// space, and how much it is scaled about that corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfacePlacement {
    pub origin: Point<f64, Logical>,
    pub scale: (f64, f64),
}

impl SurfacePlacement {
    /// Unscaled, at `origin`.
    pub fn at(origin: Point<f64, Logical>) -> Self {
        Self {
            origin,
            scale: (1.0, 1.0),
        }
    }

    pub fn is_scaled(&self) -> bool {
        self.scale != (1.0, 1.0)
    }

    /// The surface-local point drawn at the global `pos`.
    pub fn to_local(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let at = pos - self.origin;
        (at.x / self.scale.0, at.y / self.scale.1).into()
    }

    /// Where the surface-local point `local` is drawn.
    pub fn to_global(&self, local: Point<f64, Logical>) -> Point<f64, Logical> {
        self.origin + Point::from((local.x * self.scale.0, local.y * self.scale.1))
    }

    /// The origin to hand Smithay with an event at `pos`, which sends the
    /// client `pos` less that origin.
    pub fn focus(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        if self.is_scaled() {
            pos - self.to_local(pos)
        } else {
            self.origin
        }
    }
}

/// [`placed_popups`] of a toplevel whose window geometry is drawn at
/// `window_loc`, scaled by `scale`. Popups keep their own size: one of the
/// toplevel moves with its anchor, and those opened from it move along.
pub fn placed_popups_scaled(
    toplevel: &WlSurface,
    window_loc: Point<i32, Logical>,
    scale: (f64, f64),
) -> Vec<PlacedPopup> {
    let mut placed = placed_popups(toplevel, surface_origin(toplevel, window_loc), true);
    if scale == (1.0, 1.0) {
        return placed;
    }
    let tree: Vec<(PopupKind, Point<i32, Logical>)> =
        PopupManager::popups_for_surface(toplevel).collect();
    let find = |surface: &WlSurface| tree.iter().find(|(popup, _)| popup.wl_surface() == surface);
    for popup in &mut placed {
        let Some(mut root) = find(&popup.surface) else {
            continue;
        };
        // The one of its chain that hangs off the toplevel. Bounded: a
        // chain is no longer than the tree.
        for _ in 0..tree.len() {
            match popup_parent(&root.0).and_then(|parent| find(&parent)) {
                Some(parent) => root = parent,
                None => break,
            }
        }
        let anchor = anchor_point(&root.0).unwrap_or(root.1);
        let drawn = Point::<f64, Logical>::from((
            f64::from(anchor.x) * scale.0,
            f64::from(anchor.y) * scale.1,
        ));
        let shift = drawn.to_i32_round() - anchor;
        popup.origin += shift;
        popup.rect.loc += shift;
    }
    placed
}

fn popup_parent(popup: &PopupKind) -> Option<WlSurface> {
    match popup {
        PopupKind::Xdg(popup) => popup.get_parent_surface(),
        PopupKind::InputMethod(popup) => popup.get_parent().map(|parent| parent.surface.clone()),
    }
}

/// The point of its parent's window geometry an xdg popup hangs off.
fn anchor_point(popup: &PopupKind) -> Option<Point<i32, Logical>> {
    let PopupKind::Xdg(popup) = popup else {
        return None;
    };
    with_states(popup.wl_surface(), |states| {
        let data = states.data_map.get::<XdgPopupSurfaceData>()?;
        let data = data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(data.current.positioner.get_anchor_point())
    })
}

/// The rectangle an xdg popup hangs off, relative to its parent.
pub fn anchor_rect(popup: &PopupKind) -> Option<Rectangle<i32, Logical>> {
    let PopupKind::Xdg(popup) = popup else {
        return None;
    };
    with_states(popup.wl_surface(), |states| {
        let data = states.data_map.get::<XdgPopupSurfaceData>()?;
        let data = data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(data.current.positioner.anchor_rect)
    })
}

/// The offset an xdg popup's positioner asked for.
pub fn positioner_offset(popup: &PopupKind) -> Point<i32, Logical> {
    let PopupKind::Xdg(popup) = popup else {
        return Point::default();
    };
    with_states(popup.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgPopupSurfaceData>()
            .map(|data| {
                data.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .current
                    .positioner
                    .offset
            })
            .unwrap_or_default()
    })
}

/// Whether an xdg popup stands above what it hangs off (a menu of a button
/// at the bottom of the screen, flipped there or asked for there).
///
/// Judged by the two rectangles, not by the positioner's anchor edge: a
/// constraint flip moves the popup and leaves the client's positioner as
/// it was sent.
pub fn stands_above_anchor(popup: &PopupKind) -> bool {
    let PopupKind::Xdg(popup) = popup else {
        return false;
    };
    with_states(popup.wl_surface(), |states| {
        let Some(data) = states.data_map.get::<XdgPopupSurfaceData>() else {
            return false;
        };
        let data = data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Both relative to the parent; twice the centres' heights.
        let centre = |r: Rectangle<i32, Logical>| 2 * r.loc.y + r.size.h;
        centre(data.current.geometry) < centre(data.current.positioner.anchor_rect)
    })
}

/// Whether the client asked for this popup above its anchor rectangle: the
/// positioner's anchor edge and gravity both point up, as GTK sends for a
/// popover placed on top (`GTK_POS_TOP`). GTK sends every tooltip below
/// (`gtktooltip.c`). Unlike [`stands_above_anchor`] this is what was asked,
/// so a tooltip flipped above for want of room does not count.
pub fn positioned_above(popup: &PopupKind) -> bool {
    let PopupKind::Xdg(popup) = popup else {
        return false;
    };
    with_states(popup.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgPopupSurfaceData>()
            .is_some_and(|data| {
                let data = data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let positioner = data.current.positioner;
                positioner.anchor_edges == xdg_positioner::Anchor::Top
                    && positioner.gravity == xdg_positioner::Gravity::Top
            })
    })
}

/// Every live popup of `parent`, parents before children (bottom to
/// top), placed for a parent whose surface origin is `parent_origin`.
/// `geometry_relative` is true for xdg toplevels (positioners are
/// relative to the parent's window geometry) and false for layer
/// surfaces (relative to the surface itself).
pub fn placed_popups(
    parent: &WlSurface,
    parent_origin: Point<i32, Logical>,
    geometry_relative: bool,
) -> Vec<PlacedPopup> {
    let base = if geometry_relative {
        parent_origin + window_geometry_loc(parent)
    } else {
        parent_origin
    };
    PopupManager::popups_for_surface(parent)
        .map(|(popup, offset)| {
            let at = base + offset;
            PlacedPopup {
                surface: popup.wl_surface().clone(),
                origin: at - popup.geometry().loc,
                rect: Rectangle::new(at, configured_size(&popup)),
            }
        })
        .collect()
}

/// The popups the state report lists: [`placed_popups`] that cover
/// something. An input method's candidate popup stays tracked on the
/// focused surface while it shows nothing, and never has a rectangle.
pub fn reported_popups(
    parent: &WlSurface,
    parent_origin: Point<i32, Logical>,
    geometry_relative: bool,
) -> Vec<PlacedPopup> {
    let mut placed = placed_popups(parent, parent_origin, geometry_relative);
    placed.retain(|popup| !popup.rect.is_empty());
    placed
}

/// Topmost popup containing `pos` among `placed` (bottom-to-top order).
pub fn popup_at(placed: &[PlacedPopup], pos: Point<f64, Logical>) -> Option<&PlacedPopup> {
    placed.iter().rev().find(|p| p.rect.to_f64().contains(pos))
}

/// The global rectangle of each mapped subsurface below `root` (not
/// `root` itself), parents before children, for a root whose surface
/// origin is `origin`. Not every toolkit popover is an xdg popup: GTK 4
/// draws Connections' address popover in a subsurface of the toplevel.
pub fn placed_subsurfaces(
    root: &WlSurface,
    origin: Point<i32, Logical>,
) -> Vec<Rectangle<i32, Logical>> {
    use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
    use smithay::wayland::compositor::{with_surface_tree_downward, SurfaceData, TraversalAction};
    let view = |states: &SurfaceData| {
        states
            .data_map
            .get::<RendererSurfaceStateUserData>()
            .and_then(|data| {
                data.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .view()
            })
    };
    let mut placed = Vec::new();
    with_surface_tree_downward(
        root,
        origin,
        |_, states, location| match view(states) {
            Some(view) => TraversalAction::DoChildren(*location + view.offset),
            // Unmapped: nothing of it or below it is drawn.
            None => TraversalAction::SkipChildren,
        },
        |surface, states, location| {
            if let Some(view) = view(states).filter(|_| surface != root) {
                placed.push(Rectangle::new(*location + view.offset, view.dst));
            }
        },
        |_, _, _| true,
    );
    placed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_placement_maps_between_the_screen_and_the_surface() {
        let at = |x: f64, y: f64| Point::<f64, Logical>::from((x, y));
        let still = SurfacePlacement::at(at(100.0, 50.0));
        assert_eq!(still.to_local(at(130.5, 70.0)), at(30.5, 20.0));
        assert_eq!(still.focus(at(130.5, 70.0)), at(100.0, 50.0));
        let half = SurfacePlacement {
            scale: (0.5, 2.0),
            ..still
        };
        assert_eq!(half.to_local(at(130.0, 70.0)), at(60.0, 10.0));
        assert_eq!(half.to_global(at(60.0, 10.0)), at(130.0, 70.0));
        // Smithay sends the client the position less the focus.
        assert_eq!(
            at(130.0, 70.0) - half.focus(at(130.0, 70.0)),
            at(60.0, 10.0)
        );
    }

    #[test]
    fn topmost_popup_wins_and_misses_are_none() {
        // Built without live surfaces: only rects matter for the search.
        let rects: Vec<Rectangle<i32, Logical>> = vec![
            Rectangle::new((0, 0).into(), (100, 100).into()),
            Rectangle::new((50, 50).into(), (100, 100).into()),
        ];
        let pick = |pos: (f64, f64)| {
            rects
                .iter()
                .rposition(|r| r.to_f64().contains(Point::<f64, Logical>::from(pos)))
        };
        assert_eq!(pick((10.0, 10.0)), Some(0));
        assert_eq!(pick((60.0, 60.0)), Some(1), "later (child) popup is on top");
        assert_eq!(pick((500.0, 500.0)), None);
    }
}
