//! Scroll mode's minimap (#2010, PaperWM's): while Super is held in a strip
//! navigation, an OSD pill under the top bar shows the active workspace's
//! strip as a row of columns, each as wide as its real one in proportion and
//! holding its windows' app icons. The selected column is highlighted and
//! the part of the strip in view framed. The compositor says when there is
//! one (`Message::StripMinimap`): it follows each step, and goes at once on
//! Super's release or Escape.
//!
//! It is display only: no input, no thumbnails and no animation. The strip
//! runs left to right in every text direction, and so does the minimap.
//! Where everything goes is in [`strip_minimap_layout`], which has no GTK in
//! it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_control::{StripMinimap, PANEL_HEIGHT};
use tuna_shell_host::model::ShellModel;

use crate::live_apps::LiveApps;
use crate::strip_minimap_layout::{layout, name, COLUMN_INSET, ICON_GAP};

/// Between the bar and the pill.
const TOP_MARGIN: i32 = 12;
/// The monitor's width the pill leaves free: its own padding and border
/// (style.css), and some space beside it.
const SIDE_SPACE: i32 = 2 * (13 + 24);

/// A window's app id and own icon.
type WindowApp = (Option<String>, Option<String>);

/// What is on screen, to rebuild only on change: the map and each column's
/// windows' apps.
type Shown = Option<(StripMinimap, Vec<Vec<WindowApp>>)>;

pub struct Minimap {
    window: gtk::Window,
    pill: gtk::Box,
    strip: gtk::Fixed,
    apps: Rc<LiveApps>,
    map: RefCell<Option<StripMinimap>>,
    shown: RefCell<Shown>,
    /// The compositor connection the map came over.
    connection: Cell<Option<u64>>,
}

impl Minimap {
    pub fn new(app: &gtk::Application, apps: Rc<LiveApps>) -> Self {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.add_css_class("tuna-strip-minimap");
        window.set_title(Some("Strip Minimap"));
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::STRIP_MINIMAP_NAMESPACE));
        window.set_anchor(Edge::Top, true);
        window.set_margin(Edge::Top, PANEL_HEIGHT as i32 + TOP_MARGIN);
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);
        window.connect_realize(|w| {
            if let Some(surface) = w.surface() {
                surface.set_input_region(Some(&gtk::cairo::Region::create()));
            }
        });
        let pill = gtk::Box::builder()
            .accessible_role(gtk::AccessibleRole::Img)
            .build();
        pill.add_css_class("strip-minimap");
        let strip = gtk::Fixed::new();
        strip.set_direction(gtk::TextDirection::Ltr);
        pill.append(&strip);
        window.set_child(Some(&pill));
        Self {
            window,
            pill,
            strip,
            apps,
            map: RefCell::default(),
            shown: RefCell::default(),
            connection: Cell::new(None),
        }
    }

    /// Follow the compositor: `update` is a map it sent, if any, over
    /// `connection`. A map from an earlier connection is stale, as nothing
    /// would take it down.
    pub fn sync(
        &self,
        update: Option<Option<StripMinimap>>,
        connection: Option<u64>,
        model: Option<&ShellModel>,
    ) {
        if self.connection.replace(connection) != connection {
            self.map.replace(None);
        }
        if let Some(map) = update {
            self.map.replace(map);
        }
        let app = |id: &u64| {
            model
                .and_then(|model| {
                    let window = model.windows().iter().find(|w| w.id == *id)?;
                    Some((model.window_app(*id), window.icon.clone()))
                })
                .unwrap_or_default()
        };
        let now: Shown = self.map.borrow().clone().map(|map| {
            let apps = map
                .columns
                .iter()
                .map(|column| column.windows.iter().map(app).collect())
                .collect();
            (map, apps)
        });
        if *self.shown.borrow() == now {
            return;
        }
        match &now {
            Some((map, apps)) => self.show(map, apps),
            None => self.window.set_visible(false),
        }
        self.shown.replace(now);
    }

    fn show(&self, map: &StripMinimap, windows: &[Vec<WindowApp>]) {
        while let Some(child) = self.strip.first_child() {
            self.strip.remove(&child);
        }
        let monitor_width = crate::grid_animation::monitor_bounds().2 as i32;
        let layout = layout(map, monitor_width - SIDE_SPACE);
        let apps = self.apps.get();
        for (index, (tile, windows)) in layout.columns.iter().zip(windows).enumerate() {
            let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
            column.add_css_class("strip-minimap-column");
            if map.view.focused == Some(index as u32) {
                column.add_css_class("selected");
            }
            column.set_size_request(tile.width, layout.height - 2 * COLUMN_INSET);
            if tile.icon > 0 {
                let icons = gtk::Box::new(gtk::Orientation::Vertical, ICON_GAP);
                icons.set_halign(gtk::Align::Center);
                icons.set_valign(gtk::Align::Center);
                icons.set_vexpand(true);
                for (app_id, window_icon) in windows {
                    let entry = crate::switcher::app_entry(&apps, app_id.as_deref());
                    let icon = crate::switcher::app_image(entry, window_icon.as_deref());
                    icon.set_pixel_size(tile.icon);
                    icons.append(&icon);
                }
                column.append(&icons);
            }
            self.strip
                .put(&column, f64::from(tile.x), f64::from(COLUMN_INSET));
        }
        let (left, width) = layout.view;
        let view = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        view.add_css_class("strip-minimap-view");
        view.set_size_request(width, layout.height);
        self.strip.put(&view, f64::from(left), 0.0);
        self.strip.set_size_request(layout.width, layout.height);
        self.pill
            .update_property(&[gtk::accessible::Property::Label(&name(map.view))]);
        // A layer surface keeps its last size unless asked again.
        self.window.set_default_size(1, 1);
        self.window.present();
    }
}
