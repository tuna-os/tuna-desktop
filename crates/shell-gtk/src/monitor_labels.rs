//! The numbers GNOME Settings › Displays puts on each monitor
//! (osdMonitorLabeler.js, `.osd-monitor-label`): a large label in the
//! top-left corner of every monitor a `ShowMonitorLabels` caller named,
//! so the user can match a screen to its place in the arrangement.

use std::cell::RefCell;
use std::collections::BTreeMap;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

/// One label window per labelled connector.
pub struct MonitorLabels {
    app: gtk::Application,
    windows: RefCell<BTreeMap<String, (gtk::Window, gtk::Label)>>,
}

impl MonitorLabels {
    pub fn new(app: &gtk::Application) -> Self {
        Self {
            app: app.clone(),
            windows: RefCell::new(BTreeMap::new()),
        }
    }

    /// Make exactly `labels` (connector to text) visible. A connector GDK
    /// does not know gets no label, as GNOME skips an unknown monitor.
    pub fn set(&self, labels: &BTreeMap<String, String>) {
        let mut windows = self.windows.borrow_mut();
        windows.retain(|connector, (window, _)| {
            let keep = labels.contains_key(connector);
            if !keep {
                window.destroy();
            }
            keep
        });
        for (connector, text) in labels {
            if let Some((_, label)) = windows.get(connector) {
                label.set_label(text);
                continue;
            }
            let Some(monitor) = crate::pad_osd::monitor_for_connector(connector) else {
                continue;
            };
            let window = gtk::Window::new();
            window.set_application(Some(&self.app));
            window.set_title(Some("Monitor Label"));
            window.add_css_class("tuna-monitor-label");
            window.init_layer_shell();
            window.set_layer(Layer::Overlay);
            window.set_namespace(Some(tuna_shell_control::OSD_NAMESPACE));
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Left, true);
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
            window.set_monitor(Some(&monitor));
            // Click-through, like GNOME's labels.
            window.connect_realize(|w| {
                if let Some(surface) = w.surface() {
                    surface.set_input_region(Some(&gtk::cairo::Region::create()));
                }
            });
            let label = gtk::Label::new(Some(text));
            label.add_css_class("osd-monitor-label");
            window.set_child(Some(&label));
            window.present();
            windows.insert(connector.clone(), (window, label));
        }
    }
}
