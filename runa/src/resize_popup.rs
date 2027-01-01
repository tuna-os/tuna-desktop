//! GNOME's resize popup: the size of a window that has a grid, such as a terminal's, in the middle
//! of it while it is resized. The compositor says when, and for which window.

use std::cell::Cell;

use adw::shell;
use rune::*;
use tuna_shell_control::{RESIZE_POPUP_NAMESPACE, ResizePopup};

use crate::session::Session;
use crate::words::tr;

pub struct Size {
    pub(crate) text: String,
}

/// Room for any size at any size of the text.
pub(crate) fn room() -> (f32, f32) {
    let scale = shell::look().text_scale.max(1.0);
    ((240.0 * scale).round(), (60.0 * scale).round())
}

pub(crate) fn text(popup: &ResizePopup) -> String {
    let columns = popup.columns.to_string();
    let text = tr("%d × %d").replacen("%d", &columns, 1);
    text.replacen("%d", &popup.rows.to_string(), 1)
}

/// Where a surface of this size is in the middle of the window.
fn place(popup: &ResizePopup, (width, height): (f32, f32)) -> OverlayPlacement {
    let middle = |at: i32, of: i32, size: f32| (at as f32 + (of as f32 - size) / 2.0).round();
    OverlayPlacement::Rect {
        x: middle(popup.x, popup.width, width),
        y: middle(popup.y, popup.height, height),
        width,
        height,
    }
}

pub fn view(s: &Size, cx: &mut Cx<Size>) -> El {
    shell::focus_ring(cx);
    if s.text.is_empty() {
        return el();
    }
    row()
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .child(shell::resize_popup(&s.text))
}

pub struct ResizeSurface {
    surface: OverlayHandle<Size>,
    shown: Cell<bool>,
}

impl ResizeSurface {
    pub fn new(app: &mut App<()>) -> Self {
        let spec = OverlaySpec::new(RESIZE_POPUP_NAMESPACE, room(), view)
            .edge(ScreenEdge::Top)
            .margin(0.0)
            .interactive(false)
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore);
        let text = String::new();
        Self {
            surface: app.overlay(spec, Size { text }),
            shown: Cell::new(false),
        }
    }

    /// Follows the session.
    pub fn set(&self, s: &Session) {
        let Some(popup) = s.resizing.clone().filter(|_| !s.locked) else {
            if self.shown.replace(false) {
                self.surface.hide();
            }
            return;
        };
        self.shown.set(true);
        let own = self.surface.clone();
        // On the thread that knows the displays.
        self.surface.update(move |s: &mut Size, _| {
            s.text = text(&popup);
            let all = displays();
            let on = all.into_iter().find(|d| d.name == popup.connector);
            let id = on.and_then(|d| d.id);
            own.set_display(id.map_or(DisplayTarget::Primary, DisplayTarget::Id));
            own.set_placement(Some(place(&popup, room())));
            own.show();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn popup(x: i32) -> ResizePopup {
        ResizePopup {
            connector: None,
            x,
            y: 50,
            width: 800,
            height: 480,
            columns: 80,
            rows: 24,
        }
    }

    #[test]
    fn it_says_columns_by_rows() {
        assert_eq!(text(&popup(0)), "80 × 24");
    }

    #[test]
    fn it_is_in_the_middle_of_the_window() {
        let at = |x| match place(&popup(x), (240.0, 60.0)) {
            OverlayPlacement::Rect { x, y, .. } => (x, y),
            _ => unreachable!(),
        };
        assert_eq!(at(100), (380.0, 260.0));
        // Also of one that is partly off the screen.
        assert_eq!(at(-700), (-420.0, 260.0));
    }
}
