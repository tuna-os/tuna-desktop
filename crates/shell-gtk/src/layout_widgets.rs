//! The widgets that show how windows are laid out: the Window Layout tile
//! ([`layout_mode`]) and scroll mode's two panel icons ([`strip_position`],
//! [`strip_focus_mode`]). What they show is in those files, which have no
//! GTK in them.

use gio::prelude::*;
use gtk::prelude::{BoxExt, ButtonExt, CheckButtonExt, PopoverExt, WidgetExt};
use gtk4 as gtk;
use gtk4::prelude::AccessibleExtManual;

use crate::layout_mode::{self, after_press, current, remember, set, Layout};
use crate::services::Tile;
use crate::strip_choices::{self, Choices};
use crate::{strip_focus_mode, strip_position};

/// Counts with the item before it for the places extensions ask for.
pub const INDICATOR_CLASS: &str = "strip-indicator";

/// What a panel icon shows: (visible, icon, tooltip).
type Indicator = fn(&gio::Settings, &gio::Settings) -> (bool, &'static str, &'static str);

pub fn position_button() -> gtk::MenuButton {
    indicator_button(&strip_position::CHOICES)
}

pub fn focus_mode_button() -> gtk::MenuButton {
    indicator_button(&strip_focus_mode::CHOICES)
}

pub fn wire_position(
    button: &gtk::MenuButton,
    strip: Option<&gio::Settings>,
    layout: Option<&gio::Settings>,
) {
    let choices = &strip_position::CHOICES;
    wire_icon(button, strip, layout, choices, strip_position::indicator);
}

pub fn wire_focus_mode(
    button: &gtk::MenuButton,
    strip: Option<&gio::Settings>,
    layout: Option<&gio::Settings>,
) {
    let choices = &strip_focus_mode::CHOICES;
    wire_icon(button, strip, layout, choices, strip_focus_mode::indicator);
}

fn indicator_button(choices: &Choices) -> gtk::MenuButton {
    let image = gtk::Image::new();
    image.add_css_class("system-status-icon");
    let popover = crate::transient::MenuPopover::new_popover();
    popover.add_css_class("panel-menu");
    popover.add_css_class("tuna-shell-popover");
    popover.set_has_arrow(false);
    popover.set_child(Some(&choices_list(choices, &popover)));
    let button = crate::panel_menu_button(&image, choices.title, &popover);
    button.add_css_class(INDICATOR_CLASS);
    button.set_visible(false);
    button
}

fn choices_list(choices: &Choices, popover: &gtk::Popover) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.add_css_class("popup-menu-content");
    list.set_widget_name(choices.key);
    let title = gtk::Label::new(Some(choices.title));
    title.add_css_class("heading");
    title.set_halign(gtk::Align::Start);
    list.append(&title);
    let mut group: Option<gtk::CheckButton> = None;
    for (nick, label) in choices.options {
        let item = gtk::CheckButton::with_label(label);
        item.add_css_class("popup-menu-item");
        item.set_widget_name(nick);
        item.set_group(group.as_ref());
        group.get_or_insert_with(|| item.clone());
        let popover = popover.downgrade();
        item.connect_toggled(move |item| {
            if item.is_active() {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            }
        });
        list.append(&item);
    }
    let hint = gtk::Label::new(Some(choices.shortcut_hint));
    hint.add_css_class("dim-label");
    hint.set_halign(gtk::Align::Start);
    list.append(&hint);
    list
}

fn radio_items(button: &gtk::MenuButton) -> Vec<gtk::CheckButton> {
    let list = button
        .popover()
        .and_then(|popover| popover.child())
        .and_then(|child| child.downcast::<gtk::Box>().ok());
    let mut items = Vec::new();
    let mut child = list.and_then(|list| list.first_child());
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(item) = widget.downcast::<gtk::CheckButton>() {
            items.push(item);
        }
    }
    items
}

/// Drive `button` from `strip` and `layout`, and the key from its menu. Without their keys (an
/// older installed schema) the indicator stays hidden.
fn wire_icon(
    button: &gtk::MenuButton,
    strip: Option<&gio::Settings>,
    layout: Option<&gio::Settings>,
    choices: &'static Choices,
    indicator: Indicator,
) {
    button.set_visible(false);
    let (Some(strip), Some(layout)) = (strip, layout) else {
        return;
    };
    let key = choices.key;
    if !strip
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key) && schema.has_key(strip_choices::KEY_SHOW))
    {
        return;
    }
    let image = button.child().and_downcast::<gtk::Image>();
    let refresh = move |button: &gtk::MenuButton, strip: &gio::Settings, layout: &gio::Settings| {
        let (shown, name, tip) = indicator(strip, layout);
        if let Some(image) = &image {
            image.set_icon_name(Some(name));
        }
        button.set_tooltip_text(Some(tip));
        button.update_property(&[gtk::accessible::Property::Label(tip)]);
        let nick = strip_choices::current(strip, choices);
        for item in radio_items(button) {
            item.set_active(item.widget_name() == nick);
        }
        button.set_visible(shown);
    };
    for item in radio_items(button) {
        let strip = strip.clone();
        item.connect_toggled(move |item| {
            if item.is_active() {
                strip_choices::choose(&strip, choices, &item.widget_name());
            }
        });
    }
    refresh(button, strip, layout);
    {
        let (button, layout, refresh) = (button.downgrade(), layout.clone(), refresh.clone());
        strip.connect_changed(Some(key), move |strip, _| {
            if let Some(button) = button.upgrade() {
                refresh(&button, strip, &layout);
            }
        });
    }
    {
        let (button, layout, refresh) = (button.downgrade(), layout.clone(), refresh.clone());
        strip.connect_changed(Some(strip_choices::KEY_SHOW), move |strip, _| {
            if let Some(button) = button.upgrade() {
                refresh(&button, strip, &layout);
            }
        });
    }
    {
        let (button, strip) = (button.downgrade(), strip.clone());
        layout.connect_changed(Some(layout_mode::KEY), move |layout, _| {
            if let Some(button) = button.upgrade() {
                refresh(&button, &strip, layout);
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
