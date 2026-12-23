//! What gnome-shell's resize popup (`js/ui/resizePopup.js`) shows during an
//! interactive resize: the window's size in its own resize increments, a
//! terminal's columns and rows (#1946).
//!
//! As in mutter (`meta_window_refresh_resize_popup`), only an X11 window
//! whose `WM_NORMAL_HINTS` name an increment over one pixel gets it;
//! xdg-shell has no increments, so no Wayland window does.

#[cfg(feature = "xwayland")]
use smithay::reexports::x11rb::properties::WmSizeHints;
use smithay::utils::{Logical, Size};
use tuna_shell_control::ResizePopup;

use super::WindowManager;
use crate::State;

/// `client` in resize increments of `increment` over `base` pixels, as
/// `meta_window_refresh_resize_popup` counts it; `None` when neither
/// increment is over a pixel. An increment under one counts as one.
#[cfg_attr(not(feature = "xwayland"), allow(dead_code))]
fn cells(
    client: Size<i32, Logical>,
    base: Size<i32, Logical>,
    increment: (i32, i32),
) -> Option<(i32, i32)> {
    if increment.0 <= 1 && increment.1 <= 1 {
        return None;
    }
    let count = |side: i32, base: i32, step: i32| (side.saturating_sub(base) / step.max(1)).max(0);
    Some((
        count(client.w, base.w, increment.0),
        count(client.h, base.h, increment.1),
    ))
}

/// The size `hints` count increments from: the base size, or without one the
/// minimum size (ICCCM 4.1.2.3, as mutter).
#[cfg(feature = "xwayland")]
fn base_size(hints: &WmSizeHints) -> Size<i32, Logical> {
    hints
        .base_size
        .or(hints.min_size)
        .unwrap_or_default()
        .into()
}

impl WindowManager {
    /// The resize popup for the running interactive resize, if its window
    /// gets one: over its client area, on the output it overlaps most.
    #[cfg(feature = "xwayland")]
    pub fn resize_popup(&self, state: &State) -> Option<ResizePopup> {
        use super::{PointerGrab, WindowSurface};
        use crate::xwayland::X11Frame;
        use tuna_shell_control::MAX_CLOSE_DIALOG_SIDE;

        let id = match self.grab? {
            PointerGrab::Resize { id, .. } => id,
            PointerGrab::StripResize { owner, .. } => owner.id,
            PointerGrab::Move { .. } | PointerGrab::StripMove { .. } => return None,
        };
        let window = self.windows.get(&id)?;
        let WindowSurface::X11(surface) = window.surface.underlying_surface() else {
            return None;
        };
        // XWayland runs at scale 1: the hints' pixels are logical ones.
        let hints = surface.size_hints()?;
        let increment = hints.size_increment?;
        let frame = self.shifted(id, window.geometry);
        let client = X11Frame::of(surface).client_rect(frame);
        let (columns, rows) = cells(client.size, base_size(&hints), increment)?;
        let (connector, origin) = state
            .output_slices()
            .into_iter()
            .max_by_key(|(_, area)| {
                area.intersection(client)
                    .map_or(0_i64, |i| i64::from(i.size.w) * i64::from(i.size.h))
            })
            .map(|(name, area)| (name, area.loc))
            .unzip();
        let origin = origin.unwrap_or_default();
        Some(ResizePopup {
            connector,
            x: client.loc.x - origin.x,
            y: client.loc.y - origin.y,
            width: client.size.w.clamp(1, MAX_CLOSE_DIALOG_SIDE),
            height: client.size.h.clamp(1, MAX_CLOSE_DIALOG_SIDE),
            columns,
            rows,
        })
    }

    /// Without XWayland no window has resize increments.
    #[cfg(not(feature = "xwayland"))]
    pub fn resize_popup(&self, _state: &State) -> Option<ResizePopup> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(w: i32, h: i32) -> Size<i32, Logical> {
        (w, h).into()
    }

    #[test]
    fn a_terminals_size_counts_in_its_increments_over_its_base() {
        // xterm: 80 by 24 cells of 10 by 20 pixels and a 4 pixel border.
        let base = size(4, 4);
        assert_eq!(cells(size(804, 484), base, (10, 20)), Some((80, 24)));
        // A partial cell does not count.
        assert_eq!(cells(size(813, 503), base, (10, 20)), Some((80, 24)));
        assert_eq!(cells(size(814, 504), base, (10, 20)), Some((81, 25)));
        // Smaller than its base: nothing, never negative.
        assert_eq!(cells(size(2, 2), base, (10, 20)), Some((0, 0)));
    }

    #[test]
    fn only_a_window_with_an_increment_over_a_pixel_has_a_count() {
        for increment in [(1, 1), (0, 0), (-3, 1)] {
            assert_eq!(cells(size(800, 480), size(0, 0), increment), None);
        }
        // One axis is enough; the other counts pixels.
        for increment in [(10, 1), (10, 0)] {
            assert_eq!(
                cells(size(800, 480), size(0, 0), increment),
                Some((80, 480))
            );
        }
    }

    #[cfg(feature = "xwayland")]
    #[test]
    fn a_window_without_a_base_size_counts_from_its_minimum() {
        let hints = |base_size, min_size| WmSizeHints {
            base_size,
            min_size,
            ..WmSizeHints::new()
        };
        let min_only = base_size(&hints(None, Some((104, 84))));
        assert_eq!(min_only, size(104, 84));
        assert_eq!(cells(size(804, 484), min_only, (10, 20)), Some((70, 20)));
        // A base size wins over the minimum, an explicit zero too.
        assert_eq!(base_size(&hints(Some((4, 4)), Some((104, 84)))), size(4, 4));
        assert_eq!(base_size(&hints(Some((0, 0)), Some((104, 84)))), size(0, 0));
        assert_eq!(base_size(&hints(None, None)), size(0, 0));
    }
}
