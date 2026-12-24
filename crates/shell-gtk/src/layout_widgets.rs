//! The widgets that show how windows are laid out: the Window Layout tile
//! ([`layout_mode`]) and scroll mode's two panel icons ([`strip_position`],
//! [`strip_focus_mode`]). What they show is in those files, which have no
//! GTK in them.

use gio::prelude::*;
use gtk::prelude::{ButtonExt, WidgetExt};
use gtk4 as gtk;
use gtk4::prelude::AccessibleExtManual;

use crate::layout_mode::{self, after_press, current, remember, set, Layout};
use crate::services::Tile;
use crate::{strip_focus_mode, strip_position};

/// What a panel icon shows: (visible, icon, tooltip).
type Indicator = fn(&gio::Settings, &gio::Settings) -> (bool, &'static str, &'static str);

pub fn wire_position(
    image: &gtk::Image,
    strip: Option<&gio::Settings>,
    layout: Option<&gio::Settings>,
) {
    let key = strip_position::KEY_POSITION;
    wire_icon(image, strip, layout, key, strip_position::indicator);
}

pub fn wire_focus_mode(
    image: &gtk::Image,
    strip: Option<&gio::Settings>,
    layout: Option<&gio::Settings>,
) {
    let key = strip_focus_mode::KEY_FOCUS_MODE;
    wire_icon(image, strip, layout, key, strip_focus_mode::indicator);
}

/// Drive `image` from `strip` and `layout`. Without their keys (an older
/// installed schema) the indicator stays hidden.
fn wire_icon(
    image: &gtk::Image,
    strip: Option<&gio::Settings>,
    layout: Option<&gio::Settings>,
    key: &'static str,
    indicator: Indicator,
) {
    image.set_visible(false);
    let (Some(strip), Some(layout)) = (strip, layout) else {
        return;
    };
    if !strip
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
    {
        return;
    }
    let refresh = move |image: &gtk::Image, strip: &gio::Settings, layout: &gio::Settings| {
        let (shown, name, tip) = indicator(strip, layout);
        image.set_icon_name(Some(name));
        image.set_tooltip_text(Some(tip));
        image.update_property(&[gtk::accessible::Property::Label(tip)]);
        image.set_visible(shown);
    };
    refresh(image, strip, layout);
    {
        let (image, layout) = (image.downgrade(), layout.clone());
        strip.connect_changed(Some(key), move |strip, _| {
            if let Some(image) = image.upgrade() {
                refresh(&image, strip, &layout);
            }
        });
    }
    {
        let (image, strip) = (image.downgrade(), strip.clone());
        layout.connect_changed(Some(layout_mode::KEY), move |layout, _| {
            if let Some(image) = image.upgrade() {
                refresh(&image, &strip, layout);
            }
        });
    }
    // Greppable signal for the CI proof.
    eprintln!("tuna-shell: {key} indicator {}", strip.string(key));
}

/// Drive the tile and its menu `items` from the key, whoever changes it
/// (Super+Shift+T in the compositor, gsettings), and the key from them.
pub fn wire_tile(
    tile: &Tile,
    header_icon: &gtk::Image,
    items: Vec<(Layout, gtk::Button, gtk::Image)>,
    settings: Option<&gio::Settings>,
) {
    let Some(settings) = settings else {
        tile.present(false);
        return;
    };
    for (layout, button, _) in &items {
        let (settings, layout) = (settings.clone(), *layout);
        button.connect_clicked(move |_| set(&settings, layout));
    }
    let sync = {
        let (tile, header_icon) = (tile.clone(), header_icon.clone());
        move |settings: &gio::Settings| {
            let layout = current(settings);
            remember(settings);
            tile.show_state(layout != Layout::Windowed, Some(layout.label()));
            tile.icon.set_icon_name(Some(layout.icon()));
            header_icon.set_icon_name(Some(layout.icon()));
            for (item, _, ornament) in &items {
                ornament.set_visible(*item == layout);
            }
        }
    };
    sync(settings);
    {
        let (settings, sync) = (settings.clone(), sync.clone());
        tile.on_user_toggle(move |_| {
            set(&settings, after_press(&settings));
            // Also when the key could not be written: the press alone
            // must not leave the tile showing another layout.
            sync(&settings);
        });
    }
    settings.connect_changed(Some(layout_mode::KEY), move |settings, _| sync(settings));
}
