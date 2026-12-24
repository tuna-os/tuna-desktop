//! The panel's input-source button, the switcher popup and what connects
//! them to the settings, the compositor and IBus. The rules they follow are
//! in [`crate::input_source_policy`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use tuna_osk::xkb::XkbNames;

use crate::ibus_property_menu::PropertyMenu;
pub use crate::input_source_policy::*;

/// The panel's keyboard indicator (keyboard.js `InputSourceIndicator`):
/// the current source's short name in a panel button and a menu listing
/// every source, "Show Keyboard Layout" and "Keyboard Settings".
struct Panel {
    button: gtk::MenuButton,
    label: gtk::Label,
    list: gtk::Box,
    rows: RefCell<Vec<gtk::CheckButton>>,
    separator: gtk::Separator,
    show_layout: gtk::Button,
    settings: gtk::Button,
    shape: RefCell<Vec<(String, String)>>,
    updating: Rc<Cell<bool>>,
    owner: std::cell::OnceCell<std::rc::Weak<InputSources>>,
}

impl Panel {
    fn new() -> Rc<Self> {
        let label = gtk::Label::new(None);
        label.add_css_class("input-source-label");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let popover = crate::transient::MenuPopover::new_popover();
        popover.set_child(Some(&list));
        let button = crate::panel_menu_button(&label, "Keyboard", &popover);
        button.set_visible(false);
        let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
        let show_layout = menu_button("Show Keyboard Layout", show_keyboard_layout);
        let settings = menu_button("Keyboard Settings", open_keyboard_settings);
        Rc::new(Self {
            button,
            label,
            list,
            rows: RefCell::new(Vec::new()),
            separator,
            show_layout,
            settings,
            shape: RefCell::new(Vec::new()),
            updating: Rc::new(Cell::new(false)),
            owner: std::cell::OnceCell::new(),
        })
    }

    /// Follow the manager. The menu is rebuilt only when the sources
    /// change, as `_sourcesChanged` does; a current-source change only
    /// moves the dot and the panel's short name.
    fn sync(&self, model: PanelModel) {
        let shape: Vec<(String, String)> = model
            .entries
            .iter()
            .map(|entry| (entry.name.clone(), entry.short.clone()))
            .collect();
        self.updating.set(true);
        if *self.shape.borrow() != shape {
            while let Some(child) = self.list.first_child() {
                self.list.remove(&child);
            }
            let mut rows = Vec::new();
            let mut group: Option<gtk::CheckButton> = None;
            for (index, entry) in model.entries.iter().enumerate() {
                let row = gtk::CheckButton::new();
                let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                let name = gtk::Label::new(Some(&entry.name));
                name.set_xalign(0.0);
                name.set_hexpand(true);
                let short = gtk::Label::new(Some(&entry.short));
                short.add_css_class("dim-label");
                content.append(&name);
                content.append(&short);
                row.set_child(Some(&content));
                row.update_property(&[gtk::accessible::Property::Label(&entry.name)]);
                // GTK's AT-SPI bridge gives a GtkCheckButton no Action:
                // without one, assistive technology (and G-INPUT-PANEL's
                // AT-SPI press) could read the rows but not choose one.
                crate::ibus_property_menu::expose_toggle_action(&row);
                if let Some(first) = &group {
                    row.set_group(Some(first));
                } else {
                    group = Some(row.clone());
                }
                let updating = self.updating.clone();
                let owner = self.owner.clone();
                row.connect_toggled(move |row| {
                    if !updating.get() && row.is_active() {
                        if let Some(ui) = owner.get().and_then(std::rc::Weak::upgrade) {
                            ui.choose_panel_source(index);
                        }
                    }
                });
                self.list.append(&row);
                rows.push(row);
            }
            self.list.append(&self.separator);
            self.list.append(&self.show_layout);
            self.list.append(&self.settings);
            *self.rows.borrow_mut() = rows;
            *self.shape.borrow_mut() = shape;
        }
        for (row, entry) in self.rows.borrow().iter().zip(&model.entries) {
            row.set_active(entry.current);
        }
        self.label
            .set_label(model.current_short().unwrap_or_default());
        let visible = model.visible();
        if !visible {
            if let Some(popover) = self.button.popover() {
                popover.popdown();
            }
        }
        self.button.set_visible(visible);
        self.updating.set(false);
    }
}

/// A flat button in a shell menu, GNOME's `addAction` row.
fn menu_button(label: &str, activate: fn()) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("flat");
    button.set_halign(gtk::Align::Fill);
    if let Some(child) = button.child().and_downcast::<gtk::Label>() {
        child.set_xalign(0.0);
    }
    button.connect_clicked(move |_| activate());
    button
}

/// `InputSourceIndicator._showLayout`: GNOME's keyboard layout viewer.
fn show_keyboard_layout() {
    let app = gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some("org.gnome.Tecla.desktop"));
    if let Some(app) = app {
        let context = tuna_shell_host::apps::application_launch_context();
        if let Err(error) = app.launch(&[], Some(&context)) {
            eprintln!("tuna-shell-gtk: keyboard layout: {error}");
        }
    }
    // Not installed: GNOME's launcher is a no-op too (`app?.activate()`).
}

/// The menu's "Keyboard Settings", like the on-screen keyboard's.
fn open_keyboard_settings() {
    if let Err(error) = tuna_shell_host::apps::application_command("gnome-control-center")
        .arg("keyboard")
        .spawn()
    {
        eprintln!("tuna-shell-gtk: could not open keyboard settings: {error}");
    }
}

/// The open switcher popup.
struct Popup {
    window: gtk::ApplicationWindow,
    row: gtk::Box,
    items: RefCell<Vec<(usize, gtk::Box)>>,
    selected: Cell<usize>,
    mask: Cell<gtk::gdk::ModifierType>,
    open: Cell<bool>,
    /// Pending timers; each clears its own slot when it fires, so a
    /// close never removes a source that already ran.
    delay: Rc<RefCell<Option<glib::SourceId>>>,
    no_mods: Rc<RefCell<Option<glib::SourceId>>>,
}

/// The shell's input-source manager: GNOME's policy over the compositor.
pub struct InputSources {
    manager: RefCell<Manager>,
    /// The panel's keyboard indicator.
    panel: Rc<Panel>,
    settings: Option<gio::Settings>,
    names: XkbNames,
    /// Sends one `SetInputSource` to the compositor.
    set: Rc<dyn Fn(u32)>,
    /// The shell's connection to IBus, and the engines last asked of it.
    ibus: std::cell::OnceCell<Rc<PropertyMenu>>,
    asked: RefCell<Vec<String>>,
    /// The control connection the current source was last sent on.
    connection: Cell<Option<u64>>,
    popup: Popup,
    /// Told whenever the current source changes (the on-screen keyboard's
    /// `current-source-changed`).
    changed: RefCell<Vec<Rc<dyn Fn()>>>,
}

impl InputSources {
    /// `set(index)` sends one `SetInputSource` to the compositor.
    pub fn new(app: &gtk::Application, set: Rc<dyn Fn(u32)>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.add_css_class("tuna-switcher");
        window.add_css_class("tuna-input-source-switcher");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some("tuna-input-source-switcher"));
        // GNOME's popup is modal: it holds the keyboard to see the
        // binding's modifier released.
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.set_exclusive_zone(-1);
        window.set_title(Some("Switch Input Source"));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("switcher-list");
        list.add_css_class("input-source-switcher");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.set_halign(gtk::Align::Center);
        list.append(&row);
        window.set_child(Some(&list));
        let ui = Rc::new(Self {
            manager: RefCell::new(Manager::default()),
            panel: Panel::new(),
            settings: schema(),
            names: XkbNames::system(),
            set,
            ibus: std::cell::OnceCell::new(),
            asked: RefCell::new(Vec::new()),
            connection: Cell::new(None),
            popup: Popup {
                window,
                row,
                items: RefCell::new(Vec::new()),
                selected: Cell::new(0),
                mask: Cell::new(gtk::gdk::ModifierType::empty()),
                open: Cell::new(false),
                delay: Rc::new(RefCell::new(None)),
                no_mods: Rc::new(RefCell::new(None)),
            },
            changed: RefCell::new(Vec::new()),
        });
        let _ = ui.panel.owner.set(Rc::downgrade(&ui));
        let keys = gtk::EventControllerKey::new();
        {
            let weak = Rc::downgrade(&ui);
            keys.connect_key_pressed(move |_, key, _, _| {
                let Some(ui) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                use gtk::gdk::Key;
                match key {
                    Key::Left | Key::KP_Left => ui.popup_step(true),
                    Key::Right | Key::KP_Right => ui.popup_step(false),
                    Key::Escape | Key::Tab => ui.popup_close(None),
                    Key::space | Key::Return | Key::KP_Enter | Key::ISO_Enter => ui.popup_finish(),
                    _ => {}
                }
                glib::Propagation::Stop
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            keys.connect_modifiers(move |_, state| {
                if let Some(ui) = weak.upgrade() {
                    ui.modifiers_changed(state);
                }
                glib::Propagation::Proceed
            });
        }
        {
            // A key event carries the state from before it, so a released
            // modifier shows only in the seat's state once the compositor's
            // modifiers event lands (`_onModifierChange`).
            let weak = Rc::downgrade(&ui);
            keys.connect_key_released(move |_, _, _, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.check_seat_modifiers();
                }
            });
        }
        ui.popup.window.add_controller(keys);
        {
            // `show`'s race check: a modifier released before the popup
            // held the keyboard is never reported, so look each time it
            // takes the keyboard. Not `is-active`: GTK drops the focus-out
            // a hidden window gets, so that stays true after the first
            // show and a later quick tap would leave the popup open.
            let focus = gtk::EventControllerLegacy::new();
            let weak = Rc::downgrade(&ui);
            focus.connect_event(move |_, event| {
                let focused = event
                    .downcast_ref::<gtk::gdk::FocusEvent>()
                    .is_some_and(|focus| focus.is_in());
                if focused {
                    if let Some(ui) = weak.upgrade() {
                        ui.check_seat_modifiers();
                    }
                }
                glib::Propagation::Proceed
            });
            ui.popup.window.add_controller(focus);
        }
        ui.install_actions();
        ui
    }

    /// Take IBus's engines from, and set its global engine over, the
    /// connection `ibus` holds.
    pub fn connect_ibus(self: &Rc<Self>, ibus: &Rc<PropertyMenu>) {
        let weak = Rc::downgrade(self);
        ibus.set_engines_changed(Rc::new(move |engines| {
            let Some(ui) = weak.upgrade() else { return };
            let ready = engines.is_some();
            ui.manager.borrow_mut().set_engines(engines);
            // A daemon that came back has its own engine set, also when
            // that changes no source.
            if !ui.follow_sources() && ready {
                ui.drive_engine();
            }
        }));
        let _ = self.ibus.set(ibus.clone());
    }

    /// The input-sources settings changed (or were sent first), and the
    /// compositor has their keymap: follow `per-window`, and on a new
    /// `sources` list re-run GNOME's MRU update.
    pub fn sync(&self) {
        let Some(settings) = self.settings.as_ref() else {
            return;
        };
        let per_window = settings
            .settings_schema()
            .is_some_and(|s| s.has_key("per-window"))
            && settings.boolean("per-window");
        self.manager.borrow_mut().set_per_window(per_window);
        let changed = self.follow_sources();
        let ids = ibus_ids(&source_list(settings, "sources"));
        if !changed && ids.is_empty() {
            // The last IBus source went without having been usable.
            self.drive_engine();
        }
        if *self.asked.borrow() != ids {
            self.asked.replace(ids.clone());
            if let Some(ibus) = self.ibus.get() {
                ibus.find_engines(ids);
            }
        }
    }

    /// Bring the manager up to `sources` and IBus's answers; whether the
    /// usable sources changed (the front one is then activated).
    fn follow_sources(&self) -> bool {
        let Some(settings) = self.settings.as_ref() else {
            return false;
        };
        let list = source_list(settings, "sources");
        let saved: Vec<Source> = source_list(settings, "mru-sources")
            .into_iter()
            .map(|(kind, id)| Source { kind, id })
            .collect();
        let activation = self.manager.borrow_mut().update(&list, &saved);
        let Some(activation) = activation else {
            self.sync_panel();
            return false;
        };
        self.popup_close(None);
        self.apply(activation);
        true
    }

    fn drive_engine(&self) {
        let Some(ibus) = self.ibus.get() else { return };
        let engine = self.manager.borrow_mut().engine_request();
        if let Some(engine) = engine {
            ibus.set_engine(&engine);
        }
    }

    /// The focused window or the overview, after every control update.
    pub fn focus(&self, holder: Option<Holder>) {
        let activation = self.manager.borrow_mut().focus(holder);
        if let Some(activation) = activation {
            self.apply(activation);
        }
    }

    /// `switch-input-source(-backward)` fired in `mode` from the
    /// accelerator `accelerator` (`_switchInputSource`).
    pub fn binding(&self, backward: bool, mode: u32, accelerator: &str) {
        if self.popup.open.get() {
            self.popup_step(backward);
            return;
        }
        if self.manager.borrow().mru().len() < 2 {
            return;
        }
        if mode & (tuna_shell_control::MODE_POPUP | tuna_shell_control::MODE_LOCK_SCREEN) != 0 {
            let xkb_only = mode & tuna_shell_control::MODE_LOCK_SCREEN != 0;
            let activation = self.manager.borrow_mut().next_by_position(xkb_only);
            if let Some(activation) = activation {
                self.apply(activation);
            }
            return;
        }
        let mask = gtk::accelerator_parse(accelerator)
            .map(|(_, mods)| mods.bits())
            .unwrap_or(0);
        self.popup_show(backward, primary_modifier(mask));
    }

    /// The compositor reports layout `index` active without a command of
    /// ours (`InputSourceChanged`).
    pub fn adopt(&self, index: u32) {
        let adopted =
            usize::try_from(index).is_ok_and(|index| self.manager.borrow_mut().adopt(index));
        if adopted {
            self.drive_engine();
            self.save_mru();
            self.current_changed();
        }
    }

    /// Send the current source again on a new control connection: a group
    /// toggle while there was none was reported to nobody.
    pub fn sync_connection(&self, generation: Option<u64>) {
        let Some(generation) = generation else {
            return;
        };
        let before = self.connection.replace(Some(generation));
        if before.is_some_and(|before| before != generation) {
            self.send_current();
        }
    }

    fn send_current(&self) {
        let layout = self.manager.borrow().current_layout();
        if let Some(index) = layout.and_then(|index| u32::try_from(index).ok()) {
            (self.set)(index);
        }
    }

    fn apply(&self, activation: Activation) {
        self.send_current();
        self.drive_engine();
        if activation.interactive {
            self.save_mru();
        }
        self.current_changed();
    }

    /// The panel and the listeners follow the current source.
    fn current_changed(&self) {
        self.sync_panel();
        let changed: Vec<Rc<dyn Fn()>> = self.changed.borrow().clone();
        for f in changed {
            f();
        }
    }

    /// The panel's keyboard indicator, in the panel's right box.
    pub fn button(&self) -> gtk::MenuButton {
        self.panel.button.clone()
    }

    /// `is.activate(true)` from the panel's menu. PopupMenu closes on
    /// activation, as a GNOME panel menu does.
    fn choose_panel_source(&self, index: usize) {
        if index >= self.manager.borrow().sources().len() {
            return;
        }
        if let Some(popover) = self.panel.button.popover() {
            popover.popdown();
        }
        let activation = self.manager.borrow_mut().activate(index, true);
        self.apply(activation);
    }

    /// Bring the panel's keyboard indicator up to the manager: its rows
    /// follow the sources, its dot and short name the current one.
    fn sync_panel(&self) {
        let manager = self.manager.borrow();
        let model = panel_model(
            manager.sources(),
            &self.names,
            manager.engines(),
            manager.current(),
        );
        drop(manager);
        self.panel.sync(model);
    }

    /// The current source's XKB id (`currentSource.xkbId`), the group the
    /// on-screen keyboard draws; `us` before any source is known.
    pub fn current_id(&self) -> String {
        self.manager.borrow().current_xkb_id()
    }

    /// Call `f` after every change of the current source.
    pub fn connect_changed(&self, f: Rc<dyn Fn()>) {
        self.changed.borrow_mut().push(f);
    }

    /// `_updateMruSettings`.
    fn save_mru(&self) {
        if !self.manager.borrow().complete() {
            return;
        }
        let Some(settings) = self.settings.as_ref() else {
            return;
        };
        if !settings
            .settings_schema()
            .is_some_and(|s| s.has_key("mru-sources"))
        {
            return;
        }
        let list: Vec<(String, String)> = self
            .manager
            .borrow()
            .mru()
            .iter()
            .map(|s| (s.kind.clone(), s.id.clone()))
            .collect();
        if source_list(settings, "mru-sources") != list {
            let _ = settings.set_value("mru-sources", &list.to_variant());
        }
    }

    fn popup_show(&self, backward: bool, mask: u32) {
        let manager = self.manager.borrow();
        let entries = panel_model(manager.sources(), &self.names, manager.engines(), None).entries;
        while let Some(child) = self.popup.row.first_child() {
            self.popup.row.remove(&child);
        }
        let mut items = Vec::new();
        for source in manager.mru() {
            let Some(index) = manager.index_of(source) else {
                continue;
            };
            let PanelEntry { name, short, .. } = &entries[index];
            let item = gtk::Box::new(gtk::Orientation::Vertical, 6);
            item.add_css_class("item-box");
            let symbol = gtk::Label::new(Some(short));
            symbol.add_css_class("input-source-switcher-symbol");
            symbol.set_size_request(96, 96);
            let text = gtk::Label::new(Some(name));
            item.append(&symbol);
            item.append(&text);
            item.update_property(&[gtk::accessible::Property::Label(name)]);
            self.popup.row.append(&item);
            items.push((index, item));
        }
        drop(manager);
        if items.is_empty() {
            return;
        }
        let selected = initial_selection(items.len(), backward);
        *self.popup.items.borrow_mut() = items;
        self.popup.open.set(true);
        self.popup
            .mask
            .set(gtk::gdk::ModifierType::from_bits_truncate(mask));
        self.select(selected);
        // Held for the keyboard but invisible for POPUP_DELAY, so a quick
        // tap never flashes it.
        self.popup.window.set_opacity(0.0);
        self.popup.window.present();
        if let Some(old) = self.popup.delay.borrow_mut().take() {
            old.remove();
        }
        let window = self.popup.window.downgrade();
        let slot = self.popup.delay.clone();
        let id = glib::timeout_add_local_once(POPUP_DELAY, move || {
            slot.borrow_mut().take();
            if let Some(window) = window.upgrade() {
                window.set_opacity(1.0);
            }
        });
        *self.popup.delay.borrow_mut() = Some(id);
        if mask == 0 {
            self.reset_no_mods();
        }
    }

    fn reset_no_mods(&self) {
        if let Some(old) = self.popup.no_mods.borrow_mut().take() {
            old.remove();
        }
        let window = self.popup.window.downgrade();
        let slot = self.popup.no_mods.clone();
        let id = glib::timeout_add_local_once(NO_MODS_TIMEOUT, move || {
            slot.borrow_mut().take();
            // The timer holds only the window: finish through its action.
            if let Some(window) = window.upgrade() {
                let _ = WidgetExt::activate_action(&window, "input-source.finish", None);
            }
        });
        *self.popup.no_mods.borrow_mut() = Some(id);
    }

    fn select(&self, index: usize) {
        self.popup.selected.set(index);
        for (i, (_, item)) in self.popup.items.borrow().iter().enumerate() {
            if i == index {
                item.add_css_class("selected");
            } else {
                item.remove_css_class("selected");
            }
        }
    }

    fn popup_step(&self, backward: bool) {
        let len = self.popup.items.borrow().len();
        if !self.popup.open.get() || len == 0 {
            return;
        }
        let current = self.popup.selected.get();
        let next = if backward {
            (current + len - 1) % len
        } else {
            (current + 1) % len
        };
        self.select(next);
        // A key press shows the popup at once (`_showImmediately`).
        self.popup.window.set_opacity(1.0);
        if self.popup.mask.get().is_empty() {
            self.reset_no_mods();
        }
    }

    /// Read the seat keyboard's modifiers a moment later (after the
    /// compositor's `wl_keyboard.modifiers` for the latest key).
    fn check_seat_modifiers(&self) {
        let window = self.popup.window.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            let Some(window) = window.upgrade() else {
                return;
            };
            let state = gtk::gdk::Display::default()
                .and_then(|d| d.default_seat())
                .and_then(|s| s.keyboard())
                .map(|k| k.modifier_state())
                .unwrap_or_else(gtk::gdk::ModifierType::empty);
            let _ = WidgetExt::activate_action(
                &window,
                "input-source.modifiers",
                Some(&state.bits().to_variant()),
            );
        });
    }

    fn modifiers_changed(&self, state: gtk::gdk::ModifierType) {
        if !self.popup.open.get() {
            return;
        }
        let mask = self.popup.mask.get();
        if mask.is_empty() {
            self.reset_no_mods();
        } else if released(mask.bits(), state.bits()) {
            self.popup_finish();
        }
    }

    /// `_finish`: activate the selected source, interactively.
    fn popup_finish(&self) {
        let chosen = self
            .popup
            .items
            .borrow()
            .get(self.popup.selected.get())
            .map(|(index, _)| *index);
        self.popup_close(chosen);
    }

    fn popup_close(&self, chosen: Option<usize>) {
        if !self.popup.open.replace(false) {
            return;
        }
        for slot in [&self.popup.delay, &self.popup.no_mods] {
            if let Some(id) = slot.borrow_mut().take() {
                id.remove();
            }
        }
        self.popup.window.set_visible(false);
        if let Some(index) = chosen {
            let activation = self.manager.borrow_mut().activate(index, true);
            self.apply(activation);
        }
    }

    /// The popup's finish as a window action, for timers that hold only
    /// the window.
    fn install_actions(self: &Rc<Self>) {
        let finish = gio::SimpleAction::new("finish", None);
        let weak = Rc::downgrade(self);
        finish.connect_activate(move |_, _| {
            if let Some(ui) = weak.upgrade() {
                ui.popup_finish();
            }
        });
        let modifiers = gio::SimpleAction::new("modifiers", Some(glib::VariantTy::UINT32));
        let weak = Rc::downgrade(self);
        modifiers.connect_activate(move |_, state| {
            let state = state.and_then(|v| v.get::<u32>()).unwrap_or(0);
            if let Some(ui) = weak.upgrade() {
                ui.modifiers_changed(gtk::gdk::ModifierType::from_bits_truncate(state));
            }
        });
        let group = gio::SimpleActionGroup::new();
        group.add_action(&finish);
        group.add_action(&modifiers);
        self.popup
            .window
            .insert_action_group("input-source", Some(&group));
    }
}

/// The on-screen keyboard's `LanguageSelectionPopup`.
impl tuna_osk::view::Languages for InputSources {
    /// Every source with its display name, and the current one's position.
    fn menu(&self) -> (Vec<String>, Option<usize>) {
        let manager = self.manager.borrow();
        let names = manager
            .sources()
            .iter()
            .map(|source| source_names(source, &self.names, manager.engines()).0)
            .collect();
        (names, manager.current())
    }

    /// `activateInputSource(is, true)`: the user picked source `index`.
    fn choose(&self, index: usize) {
        if index >= self.manager.borrow().sources().len() {
            return;
        }
        let activation = self.manager.borrow_mut().activate(index, true);
        self.apply(activation);
    }

    fn settings(&self) -> Option<Rc<dyn Fn()>> {
        Some(Rc::new(|| {
            if let Err(e) = tuna_shell_host::apps::application_command("gnome-control-center")
                .arg("keyboard")
                .spawn()
            {
                eprintln!("tuna-shell-gtk: could not open keyboard settings: {e}");
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The GTK side of the panel indicator under a real display:
    /// one source hides it, two show it with the current short name,
    /// and the menu lists both sources and the actions.
    #[test]
    fn the_panel_widget_follows_the_sources() {
        if std::env::var_os("TUNA_INPUT_PANEL_TEST_DISPLAY").is_none() {
            return;
        }
        gtk::init().expect("GTK display");
        let app = gtk::Application::builder()
            .application_id("org.tuna.InputPanelTest")
            .build();
        let sent = Rc::new(RefCell::new(Vec::new()));
        let ui = InputSources::new(&app, {
            let sent = sent.clone();
            Rc::new(move |index| sent.borrow_mut().push(index))
        });
        let settings = gio::Settings::new(SCHEMA);
        settings
            .set_value("sources", &vec![("xkb", "us")].to_variant())
            .unwrap();
        ui.sync();
        assert!(!ui.button().is_visible(), "one source hides the panel");
        settings
            .set_value("sources", &vec![("xkb", "us"), ("xkb", "de")].to_variant())
            .unwrap();
        // A fresh record sends its source though it never left the first.
        assert_eq!(sent.take(), [0]);
        ui.sync();
        assert_eq!(sent.take(), [0]);
        assert!(ui.button().is_visible(), "two sources show the panel");
        let names = XkbNames::system();
        let (us_name, us_short) = names.lookup("us");
        let (de_name, de_short) = names.lookup("de");
        assert_eq!(ui.panel.label.label(), us_short.as_str());
        let rows = ui.panel.rows.borrow();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].is_active());
        assert!(!rows[1].is_active());
        assert_eq!(
            ui.panel
                .button
                .popover()
                .and_then(|p| p.child())
                .and_then(|c| c.downcast::<gtk::Box>().ok())
                .map(|b| {
                    let mut names = Vec::new();
                    let mut child = b.first_child();
                    while let Some(c) = child {
                        child = c.next_sibling();
                        if let Some(row) = c.downcast_ref::<gtk::CheckButton>() {
                            if let Some(content) = row.child().and_downcast::<gtk::Box>() {
                                if let Some(name) =
                                    content.first_child().and_downcast::<gtk::Label>()
                                {
                                    names.push(name.label().to_string());
                                }
                            }
                        }
                    }
                    names
                }),
            Some(vec![us_name.clone(), de_name.clone()])
        );
        // Chosen as assistive technology chooses it: through the row's
        // exported action, a GtkCheckButton having none of its own.
        let german = rows[1].clone();
        drop(rows);
        assert!(
            german.activate_action("property.toggle", None).is_ok(),
            "the German row exports no toggle action"
        );
        assert_eq!(ui.panel.label.label(), de_short.as_str());
        assert_eq!(sent.take(), [1]);
        {
            let rows = ui.panel.rows.borrow();
            assert!(rows[1].is_active());
            assert!(!rows[0].is_active());
        }
        // A group toggle the compositor reports: the panel, the saved order
        // and the listeners follow, and nothing is sent back.
        let heard = Rc::new(Cell::new(0));
        ui.connect_changed({
            let heard = heard.clone();
            Rc::new(move || heard.set(heard.get() + 1))
        });
        ui.adopt(0);
        assert_eq!(ui.panel.label.label(), us_short.as_str());
        assert!(ui.panel.rows.borrow()[0].is_active());
        assert_eq!(
            source_list(&settings, "mru-sources"),
            [("xkb".into(), "us".into()), ("xkb".into(), "de".into())]
        );
        assert_eq!(heard.get(), 1);
        ui.adopt(2);
        assert_eq!(ui.current_id(), "us", "the keymap has no third layout");
        assert_eq!(heard.get(), 1);
        assert!(sent.borrow().is_empty());
        // Only a new control connection sends the source again.
        for generation in [None, Some(1), Some(1), None, Some(2)] {
            ui.sync_connection(generation);
        }
        assert_eq!(sent.take(), [0]);
    }
}
