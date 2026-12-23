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

/// [`surface_origin`] of a window drawn `scale` times its size: its
/// client-side shadow is scaled with it.
pub fn scaled_surface_origin(
    surface: &WlSurface,
    window_loc: Point<i32, Logical>,
    scale: (f64, f64),
) -> Point<f64, Logical> {
    let shadow = window_geometry_loc(surface).to_f64();
    window_loc.to_f64() - Point::from((shadow.x * scale.0, shadow.y * scale.1))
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
