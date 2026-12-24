//! gnome-shell 51's resize popup (`js/ui/resizePopup.js`, shown by
//! `js/ui/windowManager.js` `_showResizePopup`): while a window with resize
//! increments is resized, its size in them, "80 × 24" for a terminal, in
//! the middle of the window. The compositor decides when it shows and for
//! which window (`crates/compositor/src/windows/resize_popup.rs`).
//!
//! GNOME lays a window-sized actor over the window and centres the label in
//! it; here the click-through layer surface is only as large as the label.

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_control::ResizePopup;

/// resizePopup.js `set`: `_('%d × %d').format(displayW, displayH)`.
fn text(format: &str, columns: i32, rows: i32) -> String {
    format
        .replacen("%d", &columns.to_string(), 1)
        .replacen("%d", &rows.to_string(), 1)
}

/// The label's top-left corner that centres its `size` over `popup`'s
/// window. Negative for a window reaching past the output's corner.
fn origin(popup: &ResizePopup, size: (i32, i32)) -> (i32, i32) {
    (
        popup.x + (popup.width - size.0) / 2,
        popup.y + (popup.height - size.1) / 2,
    )
}

pub struct ResizePopupUi {
    window: gtk::Window,
    label: gtk::Label,
}

impl ResizePopupUi {
    pub fn new(app: &gtk::Application) -> Self {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some("Window Size"));
        window.add_css_class("tuna-resize-popup");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::RESIZE_POPUP_NAMESPACE));
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        // Margins count from the output's edge, under the top bar too.
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);
        // Click-through, like GNOME's popup (not reactive).
        window.connect_realize(|w| {
            if let Some(surface) = w.surface() {
                surface.set_input_region(Some(&gtk::cairo::Region::create()));
            }
        });
        let label = gtk::Label::new(None);
        label.add_css_class("resize-popup");
        window.set_child(Some(&label));
        Self { window, label }
    }

    /// Show `popup`, or hide without one (the resize ended).
    pub fn set(&self, popup: Option<&ResizePopup>) {
        let Some(popup) = popup else {
            self.window.set_visible(false);
            return;
        };
        self.label.set_label(&text(
            &crate::i18n::tr("%d × %d"),
            popup.columns,
            popup.rows,
        ));
        let (_, width, _, _) = self.label.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, _, _) = self.label.measure(gtk::Orientation::Vertical, -1);
        let (left, top) = origin(popup, (width, height));
        let monitor = popup
            .connector
            .as_deref()
            .and_then(crate::pad_osd::monitor_for_connector);
        // gtk4-layer-shell maps the surface anew for a monitor it is given.
        if self.window.monitor() != monitor {
            self.window.set_monitor(monitor.as_ref());
        }
        self.window.set_margin(Edge::Left, left);
        self.window.set_margin(Edge::Top, top);
        // A layer surface keeps its last size unless asked for another.
        self.window.set_default_size(width, height);
        self.window.present();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_is_gnomes_columns_by_rows() {
        assert_eq!(text("%d × %d", 80, 24), "80 × 24");
        // A translation keeps the order of the two numbers.
        assert_eq!(text("%d mal %d", 132, 43), "132 mal 43");
    }

    /// `.resize-popup` is `%osd_panel` alone (`_osd.scss`): 12px of padding
    /// all round in the interface font's weight, not `.osd-window`'s 18px
    /// sides and bold text.
    #[test]
    fn the_popup_is_gnomes_plain_osd_panel() {
        let css = include_str!("style.css");
        let rule = css
            .split_once("window.tuna-resize-popup .resize-popup {")
            .and_then(|(_, rest)| rest.split_once('}'))
            .map(|(body, _)| body)
            .unwrap();
        let declarations: Vec<_> = rule
            .split(';')
            .map(str::trim)
            .filter(|declaration| !declaration.is_empty())
            .collect();
        assert_eq!(
            declarations,
            [
                "color: #ffffff",
                "background-color: #2e2e33",
                "border: 1px solid rgba(255, 255, 255, 0.02)",
                "border-radius: 999px",
                "padding: 12px",
            ]
        );
    }

    #[test]
    fn the_label_is_centred_over_the_window() {
        let popup = ResizePopup {
            connector: None,
            x: 100,
            y: 50,
            width: 800,
            height: 480,
            columns: 80,
            rows: 24,
        };
        assert_eq!(origin(&popup, (100, 40)), (450, 270));
        let past_the_corner = ResizePopup {
            x: -700,
            ..popup.clone()
        };
        assert_eq!(origin(&past_the_corner, (100, 40)), (-350, 270));
    }
}
