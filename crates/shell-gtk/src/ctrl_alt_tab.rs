//! Ctrl+Alt+Tab ("Switch system controls", `switch-panels`): GNOME 51's
//! `CtrlAltTabPopup` (gnome-shell 51.0 `js/ui/ctrlAltTab.js`, on
//! `js/ui/switcherPopup.js`).
//!
//! The chord lists the shell's focus groups. Outside the overview they
//! are Windows and the Top Bar. In the overview they are the Top Bar,
//! the Dash, Apps, Windows and Search. Held modifiers keep the popup
//! open: the chord or Right steps forward, the chord with Shift or Left
//! steps back. Releasing the binding's modifier, Enter or Space moves
//! the keyboard into the selected group. Escape, or Tab without the
//! binding's modifiers, closes it and changes nothing. A quick press
//! picks the initial selection without showing the popup: the Top Bar
//! outside the overview, the Dash in it.
//!
//! Orca: each item is a list item named for its group, with the
//! selected item marked selected, and each newly selected group is
//! announced once the popup shows. GNOME's items are St.Buttons whose
//! `selected` style class sets ATK's SELECTED state (st-widget.c
//! `check_pseudo_class`), which Orca's gnome-shell script presents.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4 as gtk;
use gtk4::gdk::{Key, ModifierType};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};

use crate::input_sources::{
    initial_selection, primary_modifier, released, NO_MODS_TIMEOUT, POPUP_DELAY,
};

pub use tuna_shell_control::CTRL_ALT_TAB_NAMESPACE as NAMESPACE;

/// `POPUP_APPICON_SIZE`.
const ICON_SIZE: i32 = 96;
/// Give up waiting for the keyboard after this long, so a popup that
/// never gets it cannot hold the session's keys.
const FOCUS_TIMEOUT: Duration = Duration::from_millis(1000);

/// A focus group GNOME 51 registers with `Main.ctrlAltTabManager`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// The session's windows (`CtrlAltTabManager` constructor):
    /// `global.display.focus_default_window`.
    Windows,
    /// panel.js: the top bar, its first control focused.
    TopBar,
    /// dash.js: the overview's dash, its first item focused.
    Dash,
    /// searchController.js: the overview's search entry.
    Search,
    /// overviewControls.js: the app grid (Show Apps checked), its first
    /// icon focused.
    Apps,
    /// overviewControls.js: the window picker (Show Apps unchecked), its
    /// first window preview focused.
    OverviewWindows,
}

/// `SortGroup`: the panel first, everything else after it by position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SortGroup {
    Top,
    Middle,
}

/// Registration order: the manager's own Windows group, then the panel,
/// then the overview's groups as `ControlsManager` builds them (the Dash
/// and the search controller before its Apps and Windows groups).
const REGISTERED: [Group; 6] = [
    Group::Windows,
    Group::TopBar,
    Group::Dash,
    Group::Search,
    Group::Apps,
    Group::OverviewWindows,
];

impl Group {
    /// The label under the icon, which is also the item's accessible name.
    pub fn name(self) -> String {
        crate::i18n::tr(self.msgid())
    }

    fn msgid(self) -> &'static str {
        match self {
            Group::Windows | Group::OverviewWindows => "Windows",
            Group::TopBar => "Top Bar",
            Group::Dash => "Dash",
            Group::Search => "Search",
            Group::Apps => "Apps",
        }
    }

    /// The group's icon (gnome-shell's `data/icons/scalable/actions`).
    pub fn icon(self) -> &'static str {
        match self {
            Group::Windows | Group::OverviewWindows => "shell-focus-windows-symbolic",
            Group::TopBar => "shell-focus-top-bar-symbolic",
            Group::Dash => "shell-focus-dash-symbolic",
            Group::Search => "shell-focus-search-symbolic",
            Group::Apps => "shell-focus-app-grid-symbolic",
        }
    }

    fn sort_group(self) -> SortGroup {
        match self {
            Group::Windows | Group::TopBar => SortGroup::Top,
            _ => SortGroup::Middle,
        }
    }
}

/// What is on screen when the chord fires.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scene {
    /// The overview is open: the session's windows are hidden
    /// (layout.js `_updateVisibility`) and the overview's groups mapped.
    pub overview: bool,
    /// The top bar is mapped.
    pub panel: bool,
    /// The search entry's left edge on the monitor. Every other group's
    /// position is the monitor's left edge: the window group, the panel,
    /// the dash (ControlsManagerLayout allocates it the full width) and
    /// the controls, the Apps and Windows groups' proxy.
    pub search_x: f64,
}

/// `CtrlAltTabManager.popup`'s list: the mapped groups sorted by
/// `_sortItems`, by sort group and then by position. The sort is stable,
/// so groups at one position keep their registration order. (GNOME also
/// appends the dock and desktop windows of Mutter's `DOCKS` tab list;
/// Tuna's windows carry no such type, and a Wayland session has none.)
pub fn groups(scene: Scene) -> Vec<Group> {
    let mut items: Vec<(Group, f64)> = REGISTERED
        .iter()
        .copied()
        .filter(|group| match group {
            Group::Windows => !scene.overview,
            Group::TopBar => scene.panel,
            _ => scene.overview,
        })
        .map(|group| {
            let x = if group == Group::Search {
                scene.search_x
            } else {
                0.0
            };
            (group, x)
        })
        .collect();
    items.sort_by(|(a, ax), (b, bx)| {
        a.sort_group()
            .cmp(&b.sort_group())
            .then(ax.partial_cmp(bx).unwrap_or(std::cmp::Ordering::Equal))
    });
    items.into_iter().map(|(group, _)| group).collect()
}

/// What a key press does while the popup holds the keyboard
/// (`CtrlAltTabPopup._keyPressHandler`, `SwitcherPopup._onKeyPress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    Next,
    Previous,
    /// Space or Enter: focus the selected group.
    Finish,
    /// Escape, or a Tab that is not the binding: close, change nothing.
    Cancel,
    /// Swallowed.
    Ignore,
}

/// A GNOME accelerator (`<Control><Alt>Tab`) as GDK's key and modifiers.
pub fn parse(accelerator: &str) -> Option<(Key, ModifierType)> {
    let mut rest = accelerator.trim();
    let mut mods = ModifierType::empty();
    while let Some(after) = rest.strip_prefix('<') {
        let (token, tail) = after.split_once('>')?;
        mods |= match token.to_ascii_lowercase().as_str() {
            "shift" => ModifierType::SHIFT_MASK,
            "control" | "ctrl" | "primary" => ModifierType::CONTROL_MASK,
            "alt" | "mod1" => ModifierType::ALT_MASK,
            "super" | "mod4" => ModifierType::SUPER_MASK,
            "hyper" => ModifierType::HYPER_MASK,
            "meta" => ModifierType::META_MASK,
            _ => return None,
        };
        rest = tail;
    }
    Some((Key::from_name(rest)?, mods))
}

/// GNOME's default `switch-panels`.
const DEFAULT_BINDING: (Key, ModifierType) = (
    Key::Tab,
    ModifierType::CONTROL_MASK.union(ModifierType::ALT_MASK),
);

/// The binding's key and modifiers, from the accelerator that fired
/// (Shift dropped: with Shift the same key steps back, as
/// `switch-panels-backward`).
pub fn binding(accelerator: &str) -> (Key, ModifierType) {
    parse(accelerator)
        .map(|(key, mods)| (key, mods - ModifierType::SHIFT_MASK))
        .unwrap_or(DEFAULT_BINDING)
}

/// `primaryModifier(binding.get_mask())`: the binding's highest modifier,
/// whose release finishes (Alt for Ctrl+Alt+Tab).
pub fn primary_mask(accelerator: &str) -> ModifierType {
    let mods = parse(accelerator).map_or(DEFAULT_BINDING.1, |(_, mods)| mods);
    ModifierType::from_bits_truncate(primary_modifier(mods.bits()))
}

/// Classify a key press with `state` held against the `binding`.
pub fn classify(key: Key, state: ModifierType, binding: (Key, ModifierType)) -> KeyOutcome {
    let (key, shift) = match key {
        Key::ISO_Left_Tab => (Key::Tab, true),
        other => (other, state.contains(ModifierType::SHIFT_MASK)),
    };
    let (bound_key, bound_mods) = binding;
    if key.to_lower() == bound_key.to_lower() && state.contains(bound_mods) {
        return if shift {
            KeyOutcome::Previous
        } else {
            KeyOutcome::Next
        };
    }
    match key {
        Key::Left | Key::KP_Left => KeyOutcome::Previous,
        Key::Right | Key::KP_Right => KeyOutcome::Next,
        Key::Escape | Key::Tab => KeyOutcome::Cancel,
        Key::space | Key::Return | Key::KP_Enter | Key::ISO_Enter => KeyOutcome::Finish,
        _ => KeyOutcome::Ignore,
    }
}

/// `SwitcherPopup._next` / `_previous`.
pub fn step(index: usize, len: usize, backward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    if backward {
        (index + len - 1) % len
    } else {
        (index + 1) % len
    }
}

/// Where a finished popup moves the keyboard.
pub type Choose = Rc<dyn Fn(Group)>;

/// The popup's timers.
#[derive(Debug, Clone, Copy)]
enum Timer {
    /// `POPUP_DELAY_TIMEOUT`: show.
    Delay,
    /// `NO_MODS_TIMEOUT`: finish a binding without modifiers.
    NoMods,
    /// [`FOCUS_TIMEOUT`].
    FocusWait,
}

/// The popup.
pub struct CtrlAltTab {
    window: gtk::ApplicationWindow,
    row: gtk::Box,
    items: RefCell<Vec<(Group, gtk::Box)>>,
    selected: Cell<usize>,
    /// The binding's primary modifier: its release finishes.
    mask: Cell<ModifierType>,
    binding: Cell<(Key, ModifierType)>,
    open: Cell<bool>,
    /// Shown (after `POPUP_DELAY` or a key): selections are announced.
    shown: Cell<bool>,
    /// The popup has had the keyboard since it opened.
    focused: Cell<bool>,
    delay: RefCell<Option<glib::SourceId>>,
    no_mods: RefCell<Option<glib::SourceId>>,
    focus_wait: RefCell<Option<glib::SourceId>>,
    choose: RefCell<Option<Choose>>,
}

impl CtrlAltTab {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.add_css_class("tuna-switcher");
        window.add_css_class("tuna-ctrl-alt-tab");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(NAMESPACE));
        // SwitcherPopup is modal: it holds the keyboard to see the
        // binding's modifier released.
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.set_exclusive_zone(-1);
        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .accessible_role(gtk::AccessibleRole::List)
            .build();
        list.add_css_class("switcher-list");
        list.add_css_class("ctrl-alt-tab-switcher");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.set_halign(gtk::Align::Center);
        list.append(&row);
        window.set_child(Some(&list));
        let ui = Rc::new(Self {
            window,
            row,
            items: RefCell::new(Vec::new()),
            selected: Cell::new(0),
            mask: Cell::new(ModifierType::empty()),
            binding: Cell::new(binding("<Control><Alt>Tab")),
            open: Cell::new(false),
            shown: Cell::new(false),
            focused: Cell::new(false),
            delay: RefCell::new(None),
            no_mods: RefCell::new(None),
            focus_wait: RefCell::new(None),
            choose: RefCell::new(None),
        });
        let keys = gtk::EventControllerKey::new();
        {
            let weak = Rc::downgrade(&ui);
            keys.connect_key_pressed(move |_, key, _, state| {
                if let Some(ui) = weak.upgrade() {
                    ui.key_pressed(key, state);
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
            // A key event carries the state from before it: a released
            // modifier shows in the seat's state once the compositor's
            // modifiers event lands (`_onModifierChange`).
            let weak = Rc::downgrade(&ui);
            keys.connect_key_released(move |_, _, _, _| {
                if let Some(ui) = weak.upgrade() {
                    Self::check_seat_modifiers(&Rc::downgrade(&ui));
                }
            });
        }
        ui.window.add_controller(keys);
        {
            // `show`'s race check: a modifier released before the popup
            // held the keyboard is never reported, so look when it takes
            // the keyboard (not `is-active`, which GTK leaves set on a
            // hidden window; input_sources.rs).
            let focus = gtk::EventControllerLegacy::new();
            let weak = Rc::downgrade(&ui);
            focus.connect_event(move |_, event| {
                let focused = event
                    .downcast_ref::<gtk::gdk::FocusEvent>()
                    .is_some_and(|focus| focus.is_in());
                if focused {
                    if let Some(ui) = weak.upgrade() {
                        if ui.open.get() {
                            ui.focused.set(true);
                            if let Some(id) = ui.focus_wait.borrow_mut().take() {
                                id.remove();
                            }
                            Self::check_seat_modifiers(&weak);
                        }
                    }
                }
                glib::Propagation::Proceed
            });
            ui.window.add_controller(focus);
        }
        ui
    }

    /// Where a finished popup moves the keyboard.
    pub fn set_choose(&self, choose: Choose) {
        *self.choose.borrow_mut() = Some(choose);
    }

    /// `CtrlAltTabManager.popup(backward, binding, mask)` with the
    /// `groups` of [`groups`] and the `accelerator` that fired. While it
    /// is open, the chord steps instead.
    pub fn popup(self: &Rc<Self>, groups: Vec<Group>, backward: bool, accelerator: &str) {
        if self.open.get() {
            self.select_step(backward);
            return;
        }
        if groups.is_empty() {
            return;
        }
        while let Some(child) = self.row.first_child() {
            self.row.remove(&child);
        }
        let mut items = Vec::new();
        for group in groups {
            let name = group.name();
            let item = gtk::Box::new(gtk::Orientation::Vertical, 0);
            item.add_css_class("item-box");
            item.add_css_class("alt-tab-app");
            let icon = gtk::Image::from_icon_name(group.icon());
            icon.set_pixel_size(ICON_SIZE);
            icon.set_accessible_role(gtk::AccessibleRole::Presentation);
            let text = gtk::Label::new(Some(&name));
            text.set_halign(gtk::Align::Center);
            text.set_accessible_role(gtk::AccessibleRole::Presentation);
            item.append(&icon);
            item.append(&text);
            item.set_accessible_role(gtk::AccessibleRole::ListItem);
            item.update_property(&[gtk::accessible::Property::Label(&name)]);
            self.row.append(&item);
            items.push((group, item));
        }
        let len = items.len();
        *self.items.borrow_mut() = items;
        let (key, mods) = binding(accelerator);
        self.binding.set((key, mods));
        let mask = primary_mask(accelerator);
        self.mask.set(mask);
        self.open.set(true);
        self.shown.set(false);
        self.focused.set(false);
        self.select(initial_selection(len, backward));
        // Held for the keyboard but invisible for POPUP_DELAY, so a quick
        // press never flashes it.
        self.window.set_opacity(0.0);
        self.window.present();
        eprintln!(
            "tuna-shell-gtk: ctrl-alt-tab popup {}",
            self.items
                .borrow()
                .iter()
                .map(|(group, _)| group.msgid())
                .collect::<Vec<_>>()
                .join(",")
        );
        self.restart(Timer::Delay, POPUP_DELAY, |ui| ui.show_now());
        self.restart(Timer::FocusWait, FOCUS_TIMEOUT, |ui| {
            if !ui.focused.get() {
                eprintln!("tuna-shell-gtk: ctrl-alt-tab popup never got the keyboard");
                ui.finish();
            }
        });
        if mask.is_empty() {
            self.reset_no_mods();
        }
    }

    fn slot(&self, timer: Timer) -> &RefCell<Option<glib::SourceId>> {
        match timer {
            Timer::Delay => &self.delay,
            Timer::NoMods => &self.no_mods,
            Timer::FocusWait => &self.focus_wait,
        }
    }

    /// Run `f` after `after`, replacing the `timer` running.
    fn restart(
        self: &Rc<Self>,
        timer: Timer,
        after: Duration,
        f: impl FnOnce(&Rc<Self>) + 'static,
    ) {
        if let Some(old) = self.slot(timer).borrow_mut().take() {
            old.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(after, move || {
            if let Some(ui) = weak.upgrade() {
                // The source ran: forget its id before acting.
                ui.slot(timer).borrow_mut().take();
                f(&ui);
            }
        });
        *self.slot(timer).borrow_mut() = Some(id);
    }

    fn reset_no_mods(self: &Rc<Self>) {
        self.restart(Timer::NoMods, NO_MODS_TIMEOUT, |ui| ui.finish());
    }

    /// `_showImmediately`.
    fn show_now(&self) {
        if let Some(id) = self.delay.borrow_mut().take() {
            id.remove();
        }
        if !self.open.get() || self.shown.replace(true) {
            return;
        }
        self.window.set_opacity(1.0);
        self.announce_selected();
    }

    fn announce_selected(&self) {
        if !self.shown.get() {
            return;
        }
        if let Some((group, _)) = self.items.borrow().get(self.selected.get()) {
            crate::accessibility::announce(&self.window, &group.name());
        }
    }

    fn select(&self, index: usize) {
        self.selected.set(index);
        for (i, (_, item)) in self.items.borrow().iter().enumerate() {
            let selected = i == index;
            if selected {
                item.add_css_class("selected");
            } else {
                item.remove_css_class("selected");
            }
            item.update_state(&[gtk::accessible::State::Selected(Some(selected))]);
        }
    }

    fn select_step(self: &Rc<Self>, backward: bool) {
        let len = self.items.borrow().len();
        if !self.open.get() || len == 0 {
            return;
        }
        self.select(step(self.selected.get(), len, backward));
        // A key press shows the popup at once.
        self.show_now();
        self.announce_selected();
        if self.mask.get().is_empty() {
            self.reset_no_mods();
        }
    }

    fn key_pressed(self: &Rc<Self>, key: Key, state: ModifierType) {
        if !self.open.get() {
            return;
        }
        match classify(key, state, self.binding.get()) {
            KeyOutcome::Next => self.select_step(false),
            KeyOutcome::Previous => self.select_step(true),
            KeyOutcome::Finish => self.finish(),
            KeyOutcome::Cancel => self.close(None),
            KeyOutcome::Ignore => {}
        }
    }

    /// Read the seat keyboard's modifiers a moment later, after the
    /// compositor's `wl_keyboard.modifiers` for the latest key or enter.
    fn check_seat_modifiers(weak: &Weak<Self>) {
        let weak = weak.clone();
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let state = gtk::gdk::Display::default()
                .and_then(|d| d.default_seat())
                .and_then(|s| s.keyboard())
                .map(|k| k.modifier_state())
                .unwrap_or_else(ModifierType::empty);
            ui.modifiers_changed(state);
        });
    }

    fn modifiers_changed(self: &Rc<Self>, state: ModifierType) {
        if !self.open.get() {
            return;
        }
        let mask = self.mask.get();
        if mask.is_empty() {
            self.reset_no_mods();
        } else if released(mask.bits(), state.bits()) {
            self.finish();
        }
    }

    /// `CtrlAltTabPopup._finish`: focus the selected group.
    fn finish(&self) {
        let chosen = self
            .items
            .borrow()
            .get(self.selected.get())
            .map(|(group, _)| *group);
        self.close(chosen);
    }

    fn close(&self, chosen: Option<Group>) {
        if !self.open.replace(false) {
            return;
        }
        for slot in [&self.delay, &self.no_mods, &self.focus_wait] {
            if let Some(id) = slot.borrow_mut().take() {
                id.remove();
            }
        }
        self.shown.set(false);
        self.window.set_visible(false);
        eprintln!(
            "tuna-shell-gtk: ctrl-alt-tab {}",
            chosen.map_or("cancelled", |group| group.msgid())
        );
        if let Some(group) = chosen {
            let choose = self.choose.borrow().clone();
            if let Some(choose) = choose {
                choose(group);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(overview: bool) -> Scene {
        Scene {
            overview,
            panel: true,
            search_x: 455.0,
        }
    }

    #[test]
    fn the_session_lists_windows_then_the_top_bar() {
        assert_eq!(groups(scene(false)), [Group::Windows, Group::TopBar]);
    }

    #[test]
    fn the_overview_lists_the_top_bar_dash_apps_windows_and_search() {
        assert_eq!(
            groups(scene(true)),
            [
                Group::TopBar,
                Group::Dash,
                Group::Apps,
                Group::OverviewWindows,
                Group::Search
            ]
        );
    }

    #[test]
    fn a_search_entry_at_the_left_edge_keeps_its_registration_place() {
        let mut at_edge = scene(true);
        at_edge.search_x = 0.0;
        assert_eq!(
            groups(at_edge),
            [
                Group::TopBar,
                Group::Dash,
                Group::Search,
                Group::Apps,
                Group::OverviewWindows
            ]
        );
    }

    #[test]
    fn without_a_panel_only_windows_remain() {
        let mut hidden = scene(false);
        hidden.panel = false;
        assert_eq!(groups(hidden), [Group::Windows]);
    }

    #[test]
    fn a_quick_press_picks_the_top_bar_or_the_dash() {
        // `_initialSelection`: the second item forward, the last back.
        let session = groups(scene(false));
        assert_eq!(
            session[initial_selection(session.len(), false)],
            Group::TopBar
        );
        assert_eq!(
            session[initial_selection(session.len(), true)],
            Group::TopBar
        );
        let overview = groups(scene(true));
        assert_eq!(
            overview[initial_selection(overview.len(), false)],
            Group::Dash
        );
        assert_eq!(
            overview[initial_selection(overview.len(), true)],
            Group::Search
        );
    }

    #[test]
    fn names_and_icons_are_gnomes() {
        let names: Vec<&str> = REGISTERED.iter().map(|g| g.msgid()).collect();
        assert_eq!(
            names,
            ["Windows", "Top Bar", "Dash", "Search", "Apps", "Windows"]
        );
        assert_eq!(Group::TopBar.icon(), "shell-focus-top-bar-symbolic");
        assert_eq!(Group::Apps.icon(), "shell-focus-app-grid-symbolic");
        assert_eq!(
            Group::OverviewWindows.icon(),
            "shell-focus-windows-symbolic"
        );
    }

    #[test]
    fn steps_wrap() {
        assert_eq!(step(0, 5, false), 1);
        assert_eq!(step(4, 5, false), 0);
        assert_eq!(step(0, 5, true), 4);
        assert_eq!(step(0, 0, true), 0);
    }

    #[test]
    fn the_binding_steps_and_other_keys_follow_switcher_popup() {
        let bound = binding("<Control><Alt>Tab");
        let held = ModifierType::CONTROL_MASK | ModifierType::ALT_MASK;
        assert_eq!(classify(Key::Tab, held, bound), KeyOutcome::Next);
        assert_eq!(
            classify(Key::ISO_Left_Tab, held | ModifierType::SHIFT_MASK, bound),
            KeyOutcome::Previous
        );
        // Num Lock in the state does not stop the binding matching.
        assert_eq!(
            classify(
                Key::Tab,
                held | ModifierType::from_bits_truncate(1 << 4),
                bound
            ),
            KeyOutcome::Next
        );
        assert_eq!(classify(Key::Left, held, bound), KeyOutcome::Previous);
        assert_eq!(classify(Key::Right, held, bound), KeyOutcome::Next);
        // Tab without the binding's modifiers closes, as Escape does.
        assert_eq!(
            classify(Key::Tab, ModifierType::ALT_MASK, bound),
            KeyOutcome::Cancel
        );
        assert_eq!(classify(Key::Escape, held, bound), KeyOutcome::Cancel);
        assert_eq!(classify(Key::Return, held, bound), KeyOutcome::Finish);
        assert_eq!(classify(Key::space, held, bound), KeyOutcome::Finish);
        assert_eq!(classify(Key::a, held, bound), KeyOutcome::Ignore);
    }

    #[test]
    fn the_backward_accelerator_binds_the_same_key() {
        assert_eq!(
            binding("<Shift><Control><Alt>Tab"),
            (
                Key::Tab,
                ModifierType::CONTROL_MASK | ModifierType::ALT_MASK
            )
        );
        // Alt is the primary modifier of Ctrl+Alt (switcherPopup.js
        // `primaryModifier`): its release finishes.
        assert_eq!(primary_mask("<Control><Alt>Tab"), ModifierType::ALT_MASK);
        assert_eq!(primary_mask("<Super>Tab"), ModifierType::SUPER_MASK);
        assert_eq!(primary_mask("F6"), ModifierType::empty());
        assert_eq!(binding("<Bogus>Tab"), DEFAULT_BINDING);
    }
}
