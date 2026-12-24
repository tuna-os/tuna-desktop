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

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_control::{StripMinimap, StripView, PANEL_HEIGHT, STRIP_VIEW_SCALE};
use tuna_shell_host::model::ShellModel;

use crate::live_apps::LiveApps;

/// The part in view is this wide, unless the strip then outgrows the
/// monitor.
const VIEW_WIDTH: f64 = 240.0;
/// The strip's height, unless a column has more windows than fit in it.
const HEIGHT: i32 = 96;
/// From the view's frame to a column's top and bottom.
const COLUMN_INSET: i32 = 6;
/// From a column's edges to its icons, and between them.
const ICON_GAP: i32 = 4;
const MAX_ICON: i32 = 32;
const MIN_ICON: i32 = 8;
/// Between the bar and the pill.
const TOP_MARGIN: i32 = 12;
/// The monitor's width the pill leaves free: its own padding and border
/// (style.css), and some space beside it.
const SIDE_SPACE: i32 = 2 * (13 + 24);

/// One column on the minimap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tile {
    x: i32,
    width: i32,
    /// Its icons' size; 0 when the column is too narrow for any.
    icon: i32,
}

/// Where everything is on the minimap, in pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    width: i32,
    height: i32,
    columns: Vec<Tile>,
    /// The part in view, as (left edge, width).
    view: (i32, i32),
}

/// Lay `map` out at most `max_width` wide.
fn layout(map: &StripMinimap, max_width: i32) -> Layout {
    let scale = f64::from(STRIP_VIEW_SCALE);
    let shown = f64::from(map.view.end - map.view.start) / scale;
    let width = (VIEW_WIDTH / shown)
        .min(f64::from(max_width.max(1)))
        .round();
    let at = |part: u32| (f64::from(part) * width / scale).round() as i32;
    let rows = |windows: usize, icon: i32| windows as i32 * (icon + ICON_GAP) + ICON_GAP;
    let tallest = map.columns.iter().map(|column| column.windows.len()).max();
    let height = HEIGHT.max(rows(tallest.unwrap_or(0), MIN_ICON) + 2 * COLUMN_INSET);
    let columns = map
        .columns
        .iter()
        .map(|column| {
            let x = at(column.start);
            let width = (at(column.end) - x).max(1);
            let icon = (MIN_ICON..=MAX_ICON)
                .rev()
                .find(|icon| {
                    icon + 2 * ICON_GAP <= width.max(MIN_ICON + 2 * ICON_GAP)
                        && rows(column.windows.len(), *icon) <= height - 2 * COLUMN_INSET
                })
                .filter(|icon| *icon <= width)
                .unwrap_or(0);
            Tile { x, width, icon }
        })
        .collect();
    let (left, thumb) = crate::strip_view::thumb(map.view, width);
    Layout {
        width: width as i32,
        height,
        columns,
        view: (left.round() as i32, thumb.round() as i32),
    }
}

/// The minimap's accessible name, which differs from the position bar's.
fn name(view: StripView) -> String {
    format!("Strip minimap: {}", crate::strip_view::text(view))
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::{StripMinimapColumn, MAX_STRIP_MINIMAP_WINDOWS};

    /// Columns given as (start, end, windows), the view as (start, end).
    fn map(view: (u32, u32), columns: &[(u32, u32, usize)]) -> StripMinimap {
        let map = StripMinimap {
            view: StripView {
                columns: columns.len() as u32,
                focused: Some(0),
                start: view.0,
                end: view.1,
            },
            columns: columns
                .iter()
                .map(|(start, end, windows)| StripMinimapColumn {
                    start: *start,
                    end: *end,
                    windows: vec![1; *windows],
                })
                .collect(),
        };
        assert!(map.is_valid(), "{map:?}");
        map
    }

    #[test]
    fn strip_minimap_draws_columns_and_the_view_in_proportion() {
        // Half the strip in view: the strip is twice the view's width.
        let half = map((250, 750), &[(10, 240, 1), (260, 740, 1), (760, 990, 1)]);
        let tile = |x, width| Tile { x, width, icon: 32 };
        assert_eq!(
            layout(&half, 1200),
            Layout {
                width: 480,
                height: HEIGHT,
                columns: vec![tile(5, 110), tile(125, 230), tile(365, 110)],
                view: (120, 240),
            }
        );
        // A strip that fits is wholly in view.
        let whole = map((0, 1000), &[(10, 490, 1), (510, 990, 1)]);
        let whole = layout(&whole, 1200);
        assert_eq!((whole.width, whole.view), (240, (0, 240)));
    }

    #[test]
    fn strip_minimap_scales_a_long_strip_to_the_monitor() {
        // A tenth in view would be 2400px wide.
        let columns: Vec<_> = (0..20).map(|i| (i * 50 + 2, i * 50 + 48, 1)).collect();
        let long = layout(&map((900, 1000), &columns), 1000);
        assert_eq!((long.width, long.view), (1000, (900, 100)));
        assert!(long.columns.iter().all(|c| c.width == 46 && c.icon == 32));
        let last = long.columns.last().unwrap();
        assert!(last.x + last.width <= long.width);
        // Narrow columns shrink their icons, then drop them.
        let narrow = map((0, 1000), &[(0, 100, 1), (100, 140, 1), (200, 201, 1)]);
        let icons: Vec<_> = layout(&narrow, 1000)
            .columns
            .iter()
            .map(|c| (c.width, c.icon))
            .collect();
        assert_eq!(icons, [(24, 16), (10, 8), (1, 0)]);
    }

    #[test]
    fn strip_minimap_fits_every_icon_of_a_stacked_column() {
        for windows in 1..=MAX_STRIP_MINIMAP_WINDOWS {
            let map = map((0, 1000), &[(10, 490, windows), (510, 990, 1)]);
            let layout = layout(&map, 1200);
            let icon = layout.columns[0].icon;
            assert!((MIN_ICON..=MAX_ICON).contains(&icon), "{windows}: {icon}");
            let stack = windows as i32 * (icon + ICON_GAP) + ICON_GAP;
            assert!(stack <= layout.height - 2 * COLUMN_INSET, "{windows}");
        }
    }

    #[test]
    fn strip_minimap_name_differs_from_the_position_bars() {
        let map = map((0, 669), &[(8, 331, 1), (339, 661, 1), (669, 992, 1)]);
        assert_eq!(
            name(map.view),
            "Strip minimap: Column 1 of 3, showing 0–67% of the strip"
        );
    }
}
