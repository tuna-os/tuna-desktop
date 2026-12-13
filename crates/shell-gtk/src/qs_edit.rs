//! Editable Quick Settings: ahead of GNOME (`gnome-shell!4522` draft),
//! off by default (#1645).
//!
//! Gated by `org.tuna.shell.quick-settings editable` (default `false`).
//! When false, Quick Settings keeps GNOME 51's fixed grid with no edit
//! button. When true, an Edit button in the Quick Settings header swaps
//! the toggle grid for an editor that adds, removes and reorders toggles,
//! grouped by Connectivity, Device, Personalization, Privacy,
//! Accessibility and Extensions.
//!
//! Stored layout: `toggle-order` (ordered ID list) and `hidden-toggles`
//! (hidden ID set) under `org.tuna.shell.quick-settings`. Unknown IDs
//! (including newly appearing extension toggles) append at the end;
//! absent IDs stay in the stored order so an extension toggle that
//! disappears and returns keeps its position and hidden state.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::prelude::*;

use crate::accessibility;

pub const SCHEMA: &str = "org.tuna.shell.quick-settings";
pub const KEY_EDITABLE: &str = "editable";
pub const KEY_ORDER: &str = "toggle-order";
pub const KEY_HIDDEN: &str = "hidden-toggles";

const FALLBACK_ICON: &str = "application-x-addon-symbolic";

/// Category groups shown in the Quick Settings editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ToggleGroup {
    Connectivity,
    Device,
    Personalization,
    Privacy,
    Accessibility,
    Extensions,
}

impl ToggleGroup {
    pub const ALL: &'static [ToggleGroup] = &[
        ToggleGroup::Connectivity,
        ToggleGroup::Device,
        ToggleGroup::Personalization,
        ToggleGroup::Privacy,
        ToggleGroup::Accessibility,
        ToggleGroup::Extensions,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ToggleGroup::Connectivity => "Connectivity",
            ToggleGroup::Device => "Device",
            ToggleGroup::Personalization => "Personalization",
            ToggleGroup::Privacy => "Privacy",
            ToggleGroup::Accessibility => "Accessibility",
            ToggleGroup::Extensions => "Extensions",
        }
    }
}

/// Static metadata for a registered Quick Settings toggle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToggleMeta {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub group: ToggleGroup,
}

impl ToggleMeta {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        icon: impl Into<String>,
        group: ToggleGroup,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            icon: icon.into(),
            group,
        }
    }
}

/// Stable toggle ID for an out-of-process extension's toggle contribution.
pub fn extension_toggle_id(ext_id: &str, key: &str) -> String {
    format!("ext:{ext_id}:{key}")
}

/// Persisted layout settings for Quick Settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutConfig {
    pub editable: bool,
    pub order: Vec<String>,
    pub hidden: BTreeSet<String>,
}

/// Registered toggle entry used by pure layout resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToggleEntry {
    pub id: String,
    pub available: bool,
}

/// Resolve the display order of `registered_ids` against `stored_order`.
///
/// IDs present in `stored_order` appear first in that order (deduplicated);
/// any registered ID missing from `stored_order` appends at the end in its
/// registration order.
pub fn resolve_order(registered_ids: &[&str], stored_order: &[String]) -> Vec<String> {
    let registered: HashSet<&str> = registered_ids.iter().copied().collect();
    let mut seen: HashSet<String> = HashSet::with_capacity(registered_ids.len());
    let mut out = Vec::with_capacity(registered_ids.len());

    for id in stored_order {
        if registered.contains(id.as_str()) && seen.insert(id.clone()) {
            out.push(id.clone());
        }
    }
    for &id in registered_ids {
        if seen.insert(id.to_owned()) {
            out.push(id.to_owned());
        }
    }
    out
}

/// Indices into `entries` that should be shown in the Quick Settings grid.
///
/// When `config.editable` is false, returns all available entries in their
/// GNOME 51 registration order and ignores `config.order` and `config.hidden`.
pub fn resolve_active_indices(entries: &[ToggleEntry], config: &LayoutConfig) -> Vec<usize> {
    if !config.editable {
        return entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.available.then_some(i))
            .collect();
    }

    let registered_ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    let ordered = resolve_order(&registered_ids, &config.order);
    let by_id: HashMap<&str, usize> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.as_str(), i))
        .collect();

    ordered
        .into_iter()
        .filter_map(|id| {
            let idx = *by_id.get(id.as_str())?;
            let entry = &entries[idx];
            (entry.available && !config.hidden.contains(&entry.id)).then_some(idx)
        })
        .collect()
}

/// Preserve IDs from `old_stored_order` that are absent from `new_live_order`
/// (e.g. a temporarily disabled extension), anchoring each absent ID after the
/// nearest preceding live ID it followed.
pub fn merge_absent_ids(new_live_order: Vec<String>, old_stored_order: &[String]) -> Vec<String> {
    let live_set: HashSet<String> = new_live_order.iter().cloned().collect();
    let mut seen: HashSet<String> = live_set.clone();
    // Map anchor (None = start, Some(live_id)) -> absent IDs following it.
    let mut buckets: HashMap<Option<String>, Vec<String>> = HashMap::new();
    let mut last_live: Option<String> = None;

    for id in old_stored_order {
        if live_set.contains(id) {
            last_live = Some(id.clone());
        } else if seen.insert(id.clone()) {
            buckets
                .entry(last_live.clone())
                .or_default()
                .push(id.clone());
        }
    }

    let mut merged = Vec::with_capacity(seen.len());
    if let Some(leading) = buckets.remove(&None) {
        merged.extend(leading);
    }
    for id in new_live_order {
        merged.push(id.clone());
        if let Some(trailing) = buckets.remove(&Some(id)) {
            merged.extend(trailing);
        }
    }
    merged
}

/// Move an active toggle by `delta` (-1 earlier, +1 later) among currently
/// active toggles, skipping hidden or unavailable toggles in between.
/// Returns the item's new 0-based index among active toggles.
pub fn move_active_item(
    entries: &[ToggleEntry],
    config: &mut LayoutConfig,
    id: &str,
    delta: isize,
) -> Option<usize> {
    let active_indices = resolve_active_indices(entries, config);
    let active_ids: Vec<String> = active_indices
        .iter()
        .map(|&i| entries[i].id.clone())
        .collect();
    let pos = active_ids.iter().position(|x| x == id)?;
    let target = pos.checked_add_signed(delta)?;
    if target >= active_ids.len() || target == pos {
        return None;
    }
    let partner_id = active_ids[target].clone();

    let registered_ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    let mut live_order = resolve_order(&registered_ids, &config.order);
    live_order.retain(|x| x != id);
    let partner_pos = live_order.iter().position(|x| x == &partner_id)?;
    let insert_at = if delta < 0 {
        partner_pos
    } else {
        partner_pos + 1
    };
    live_order.insert(insert_at, id.to_owned());

    config.order = merge_absent_ids(live_order, &config.order);
    Some(target)
}

/// Show (`visible = true`) or hide (`visible = false`) a toggle in `config`.
pub fn set_item_visible(config: &mut LayoutConfig, id: &str, visible: bool) -> bool {
    if visible {
        config.hidden.remove(id)
    } else {
        config.hidden.insert(id.to_owned())
    }
}

/// Clear any custom order and hidden toggles back to defaults.
pub fn reset_layout(config: &mut LayoutConfig) -> bool {
    if config.order.is_empty() && config.hidden.is_empty() {
        return false;
    }
    config.order.clear();
    config.hidden.clear();
    true
}

/// Read `org.tuna.shell.quick-settings` when the installed schema carries
/// the editable Quick Settings keys.
pub fn settings() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    let schema = source.lookup(SCHEMA, true)?;
    (schema.has_key(KEY_EDITABLE) && schema.has_key(KEY_ORDER) && schema.has_key(KEY_HIDDEN))
        .then(|| gio::Settings::new(SCHEMA))
}

fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

pub fn read_config(settings: Option<&gio::Settings>) -> LayoutConfig {
    let Some(s) = settings else {
        return LayoutConfig::default();
    };
    let editable = has_key(s, KEY_EDITABLE) && s.boolean(KEY_EDITABLE);
    let order = if has_key(s, KEY_ORDER) {
        s.strv(KEY_ORDER)
            .into_iter()
            .map(|v| v.to_string())
            .collect()
    } else {
        Vec::new()
    };
    let hidden = if has_key(s, KEY_HIDDEN) {
        s.strv(KEY_HIDDEN)
            .into_iter()
            .map(|v| v.to_string())
            .collect()
    } else {
        BTreeSet::new()
    };
    LayoutConfig {
        editable,
        order,
        hidden,
    }
}

pub fn write_order(settings: Option<&gio::Settings>, order: &[String]) {
    let Some(s) = settings else { return };
    if !has_key(s, KEY_ORDER) {
        return;
    }
    let current: Vec<String> = s
        .strv(KEY_ORDER)
        .into_iter()
        .map(|v| v.to_string())
        .collect();
    if current == order {
        return;
    }
    let refs: Vec<&str> = order.iter().map(String::as_str).collect();
    let _ = s.set_strv(KEY_ORDER, refs.as_slice());
    gio::Settings::sync();
}

pub fn write_hidden(settings: Option<&gio::Settings>, hidden: &BTreeSet<String>) {
    let Some(s) = settings else { return };
    if !has_key(s, KEY_HIDDEN) {
        return;
    }
    let next: Vec<String> = hidden.iter().cloned().collect();
    let current: Vec<String> = s
        .strv(KEY_HIDDEN)
        .into_iter()
        .map(|v| v.to_string())
        .collect();
    if current == next {
        return;
    }
    let refs: Vec<&str> = next.iter().map(String::as_str).collect();
    let _ = s.set_strv(KEY_HIDDEN, refs.as_slice());
    gio::Settings::sync();
}

/// One toggle item rendered inside the editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorItem {
    pub meta: ToggleMeta,
    pub visible: bool,
}

/// Current editor view model projected from the live `QsGrid`.
#[derive(Clone, Debug)]
pub struct EditorSnapshot {
    pub active: Vec<EditorItem>,
    pub all: Vec<EditorItem>,
    pub has_custom_layout: bool,
}

/// Callbacks from the editor UI back to `QsGrid` and the Quick Settings popover.
pub struct EditorHooks {
    pub snapshot: Rc<dyn Fn() -> EditorSnapshot>,
    pub move_item: Rc<dyn Fn(&str, isize) -> Option<(usize, usize)>>,
    pub set_visible: Rc<dyn Fn(&str, bool)>,
    pub reset: Rc<dyn Fn()>,
    pub on_done: Rc<dyn Fn()>,
}

#[derive(Clone, Debug)]
enum FocusTarget {
    ActiveUp(String),
    ActiveDown(String),
    ActiveAtIndex(usize),
    CategorySwitch(String),
    Done,
}

/// Interactive Quick Settings layout editor widget.
pub struct Editor {
    pub root: gtk::Box,
    hooks: EditorHooks,
    done_btn: gtk::Button,
    reset_btn: gtk::Button,
    active_list: gtk::Box,
    groups_box: gtk::Box,
    active_controls: RefCell<HashMap<String, (gtk::Button, gtk::Button, gtk::Button)>>,
    active_order: RefCell<Vec<String>>,
    category_signature: RefCell<Vec<ToggleMeta>>,
    category_switches: RefCell<HashMap<String, gtk::Switch>>,
    pending_focus: RefCell<Option<FocusTarget>>,
    syncing: Rc<Cell<bool>>,
}

impl Editor {
    pub fn new(hooks: EditorHooks) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.add_css_class("qs-editor");
        root.set_visible(false);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = gtk::Label::new(Some("Customize Quick Settings"));
        title.add_css_class("qs-editor-heading");
        title.set_hexpand(true);
        title.set_xalign(0.0);
        header.append(&title);

        let reset_btn = gtk::Button::with_label("Reset");
        reset_btn.add_css_class("qs-editor-pill");
        reset_btn.update_property(&[gtk::accessible::Property::Label(
            "Reset Quick Settings layout",
        )]);
        reset_btn.set_tooltip_text(Some("Reset Quick Settings layout"));
        reset_btn.set_sensitive(false);
        header.append(&reset_btn);

        let done_btn = gtk::Button::with_label("Done");
        done_btn.add_css_class("qs-editor-pill");
        done_btn.add_css_class("qs-editor-done");
        done_btn.update_property(&[gtk::accessible::Property::Label(
            "Done editing Quick Settings",
        )]);
        done_btn.set_tooltip_text(Some("Done editing Quick Settings"));
        header.append(&done_btn);
        root.append(&header);

        let active_heading = gtk::Label::new(Some("Shown in Quick Settings"));
        active_heading.add_css_class("qs-editor-group");
        active_heading.set_xalign(0.0);
        root.append(&active_heading);

        let active_list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        active_list.add_css_class("qs-editor-card");
        active_list.set_accessible_role(gtk::AccessibleRole::List);
        active_list.update_property(&[gtk::accessible::Property::Label("Shown in Quick Settings")]);
        root.append(&active_list);

        let catalog_heading = gtk::Label::new(Some("Toggles by Category"));
        catalog_heading.add_css_class("qs-editor-group");
        catalog_heading.set_xalign(0.0);
        root.append(&catalog_heading);

        let groups_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.append(&groups_box);

        let this = Rc::new(Self {
            root,
            hooks,
            done_btn,
            reset_btn,
            active_list,
            groups_box,
            active_controls: RefCell::new(HashMap::new()),
            active_order: RefCell::new(Vec::new()),
            category_signature: RefCell::new(Vec::new()),
            category_switches: RefCell::new(HashMap::new()),
            pending_focus: RefCell::new(None),
            syncing: Rc::new(Cell::new(false)),
        });

        {
            let weak = Rc::downgrade(&this);
            this.done_btn.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    (me.hooks.on_done)();
                }
            });
        }
        {
            let weak = Rc::downgrade(&this);
            this.reset_btn.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    *me.pending_focus.borrow_mut() = Some(FocusTarget::Done);
                    (me.hooks.reset)();
                    accessibility::announce(&me.root, "Quick Settings layout reset to default");
                }
            });
        }

        this
    }

    pub fn focus_initial(&self) {
        if let Some(first_id) = self.active_order.borrow().first() {
            if let Some((up, down, remove)) = self.active_controls.borrow().get(first_id) {
                if down.is_sensitive() {
                    down.grab_focus();
                    return;
                }
                if up.is_sensitive() {
                    up.grab_focus();
                    return;
                }
                remove.grab_focus();
                return;
            }
        }
        self.done_btn.grab_focus();
    }

    pub fn announce_enter(&self) {
        accessibility::announce(&self.root, "Editing Quick Settings");
    }

    pub fn refresh_if_visible(self: &Rc<Self>) {
        if self.root.is_visible() {
            self.refresh();
        }
    }

    pub fn refresh(self: &Rc<Self>) {
        let had_focus = self.root.focus_child().is_some();
        let pending = self.pending_focus.borrow_mut().take();
        let snap = (self.hooks.snapshot)();
        self.reset_btn.set_sensitive(snap.has_custom_layout);

        self.rebuild_active(&snap.active);
        self.sync_categories(&snap.all);
        self.restore_focus(pending, had_focus);
    }

    fn rebuild_active(self: &Rc<Self>, active: &[EditorItem]) {
        while let Some(child) = self.active_list.first_child() {
            self.active_list.remove(&child);
        }
        self.active_controls.borrow_mut().clear();
        self.active_order.borrow_mut().clear();

        if active.is_empty() {
            let empty = gtk::Label::new(Some(
                "No toggles shown. Add toggles from the categories below.",
            ));
            empty.add_css_class("dim-label");
            empty.set_wrap(true);
            empty.set_xalign(0.0);
            empty.set_margin_top(6);
            empty.set_margin_bottom(6);
            empty.set_margin_start(8);
            empty.set_margin_end(8);
            self.active_list.append(&empty);
            return;
        }

        let total = active.len();
        for (idx, item) in active.iter().enumerate() {
            let id = item.meta.id.clone();
            let title = item.meta.title.clone();
            let icon_name = if item.meta.icon.is_empty() {
                FALLBACK_ICON
            } else {
                &item.meta.icon
            };

            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.add_css_class("qs-editor-row");
            row.set_accessible_role(gtk::AccessibleRole::ListItem);
            row.update_property(&[gtk::accessible::Property::Label(&title)]);

            let icon = gtk::Image::from_icon_name(icon_name);
            icon.set_valign(gtk::Align::Center);
            row.append(&icon);

            let label = gtk::Label::new(Some(&title));
            label.set_hexpand(true);
            label.set_xalign(0.0);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.append(&label);

            let up_btn = gtk::Button::from_icon_name("go-up-symbolic");
            up_btn.add_css_class("qs-editor-action");
            let up_label = format!("Move {title} up");
            up_btn.update_property(&[gtk::accessible::Property::Label(&up_label)]);
            up_btn.set_tooltip_text(Some(&up_label));
            up_btn.set_sensitive(idx > 0);
            row.append(&up_btn);

            let down_btn = gtk::Button::from_icon_name("go-down-symbolic");
            down_btn.add_css_class("qs-editor-action");
            let down_label = format!("Move {title} down");
            down_btn.update_property(&[gtk::accessible::Property::Label(&down_label)]);
            down_btn.set_tooltip_text(Some(&down_label));
            down_btn.set_sensitive(idx + 1 < total);
            row.append(&down_btn);

            let remove_btn = gtk::Button::from_icon_name("list-remove-symbolic");
            remove_btn.add_css_class("qs-editor-action");
            let remove_label = format!("Remove {title}");
            remove_btn.update_property(&[gtk::accessible::Property::Label(&remove_label)]);
            remove_btn.set_tooltip_text(Some(&remove_label));
            row.append(&remove_btn);

            {
                let (weak, id, title) = (Rc::downgrade(self), id.clone(), title.clone());
                up_btn.connect_clicked(move |_| {
                    let Some(me) = weak.upgrade() else { return };
                    *me.pending_focus.borrow_mut() = Some(FocusTarget::ActiveUp(id.clone()));
                    if let Some((pos, total)) = (me.hooks.move_item)(&id, -1) {
                        accessibility::announce(
                            &me.root,
                            &format!("Moved {title} to position {} of {total}", pos + 1),
                        );
                    }
                });
            }
            {
                let (weak, id, title) = (Rc::downgrade(self), id.clone(), title.clone());
                down_btn.connect_clicked(move |_| {
                    let Some(me) = weak.upgrade() else { return };
                    *me.pending_focus.borrow_mut() = Some(FocusTarget::ActiveDown(id.clone()));
                    if let Some((pos, total)) = (me.hooks.move_item)(&id, 1) {
                        accessibility::announce(
                            &me.root,
                            &format!("Moved {title} to position {} of {total}", pos + 1),
                        );
                    }
                });
            }
            {
                let (weak, id, title) = (Rc::downgrade(self), id.clone(), title.clone());
                remove_btn.connect_clicked(move |_| {
                    let Some(me) = weak.upgrade() else { return };
                    *me.pending_focus.borrow_mut() = Some(FocusTarget::ActiveAtIndex(idx));
                    (me.hooks.set_visible)(&id, false);
                    accessibility::announce(
                        &me.root,
                        &format!("Removed {title} from Quick Settings"),
                    );
                });
            }
            {
                let keys = gtk::EventControllerKey::new();
                let (weak, id, title) = (Rc::downgrade(self), id.clone(), title.clone());
                keys.connect_key_pressed(move |_, key, _, state| {
                    if !state.contains(gtk::gdk::ModifierType::ALT_MASK) {
                        return glib::Propagation::Proceed;
                    }
                    let delta = match key {
                        gtk::gdk::Key::Up => -1,
                        gtk::gdk::Key::Down => 1,
                        _ => return glib::Propagation::Proceed,
                    };
                    let Some(me) = weak.upgrade() else {
                        return glib::Propagation::Proceed;
                    };
                    *me.pending_focus.borrow_mut() = Some(if delta < 0 {
                        FocusTarget::ActiveUp(id.clone())
                    } else {
                        FocusTarget::ActiveDown(id.clone())
                    });
                    if let Some((pos, total)) = (me.hooks.move_item)(&id, delta) {
                        accessibility::announce(
                            &me.root,
                            &format!("Moved {title} to position {} of {total}", pos + 1),
                        );
                    }
                    glib::Propagation::Stop
                });
                row.add_controller(keys);
            }

            self.active_controls
                .borrow_mut()
                .insert(id.clone(), (up_btn, down_btn, remove_btn));
            self.active_order.borrow_mut().push(id);
            self.active_list.append(&row);
        }
    }

    fn sync_categories(self: &Rc<Self>, all: &[EditorItem]) {
        let signature: Vec<ToggleMeta> = all.iter().map(|i| i.meta.clone()).collect();
        if *self.category_signature.borrow() == signature {
            self.syncing.set(true);
            let switches = self.category_switches.borrow();
            for item in all {
                if let Some(switch) = switches.get(&item.meta.id) {
                    if switch.is_active() != item.visible {
                        switch.set_active(item.visible);
                    }
                }
            }
            self.syncing.set(false);
            return;
        }

        while let Some(child) = self.groups_box.first_child() {
            self.groups_box.remove(&child);
        }
        self.category_switches.borrow_mut().clear();
        *self.category_signature.borrow_mut() = signature;

        self.syncing.set(true);
        for &group in ToggleGroup::ALL {
            let group_items: Vec<&EditorItem> =
                all.iter().filter(|i| i.meta.group == group).collect();
            if group_items.is_empty() {
                continue;
            }

            let heading = gtk::Label::new(Some(group.label()));
            heading.add_css_class("qs-editor-group");
            heading.set_xalign(0.0);
            self.groups_box.append(&heading);

            let card = gtk::Box::new(gtk::Orientation::Vertical, 2);
            card.add_css_class("qs-editor-card");
            card.set_accessible_role(gtk::AccessibleRole::Group);
            card.update_property(&[gtk::accessible::Property::Label(group.label())]);

            for item in group_items {
                let id = item.meta.id.clone();
                let title = item.meta.title.clone();
                let icon_name = if item.meta.icon.is_empty() {
                    FALLBACK_ICON
                } else {
                    &item.meta.icon
                };

                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                row.add_css_class("qs-editor-row");

                let icon = gtk::Image::from_icon_name(icon_name);
                icon.set_valign(gtk::Align::Center);
                row.append(&icon);

                let label = gtk::Label::new(Some(&title));
                label.set_hexpand(true);
                label.set_xalign(0.0);
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                row.append(&label);

                let switch = gtk::Switch::builder()
                    .valign(gtk::Align::Center)
                    .active(item.visible)
                    .build();
                switch
                    .update_property(&[gtk::accessible::Property::Label(&format!("Show {title}"))]);
                row.append(&switch);

                {
                    let (weak, id, title) = (Rc::downgrade(self), id.clone(), title.clone());
                    switch.connect_active_notify(move |sw| {
                        let Some(me) = weak.upgrade() else { return };
                        if me.syncing.get() {
                            return;
                        }
                        let active = sw.is_active();
                        *me.pending_focus.borrow_mut() =
                            Some(FocusTarget::CategorySwitch(id.clone()));
                        (me.hooks.set_visible)(&id, active);
                        let (verb, prep) = if active {
                            ("Added", "to")
                        } else {
                            ("Removed", "from")
                        };
                        accessibility::announce(
                            &me.root,
                            &format!("{verb} {title} {prep} Quick Settings"),
                        );
                    });
                }

                self.category_switches.borrow_mut().insert(id, switch);
                card.append(&row);
            }

            self.groups_box.append(&card);
        }
        self.syncing.set(false);
    }

    fn restore_focus(&self, target: Option<FocusTarget>, had_focus: bool) {
        let Some(target) = target else {
            if had_focus && self.root.focus_child().is_none() {
                self.done_btn.grab_focus();
            }
            return;
        };
        match target {
            FocusTarget::ActiveUp(id) => {
                if let Some((up, down, remove)) = self.active_controls.borrow().get(&id) {
                    if up.is_sensitive() {
                        up.grab_focus();
                    } else if down.is_sensitive() {
                        down.grab_focus();
                    } else {
                        remove.grab_focus();
                    }
                } else {
                    self.done_btn.grab_focus();
                }
            }
            FocusTarget::ActiveDown(id) => {
                if let Some((up, down, remove)) = self.active_controls.borrow().get(&id) {
                    if down.is_sensitive() {
                        down.grab_focus();
                    } else if up.is_sensitive() {
                        up.grab_focus();
                    } else {
                        remove.grab_focus();
                    }
                } else {
                    self.done_btn.grab_focus();
                }
            }
            FocusTarget::ActiveAtIndex(idx) => {
                let order = self.active_order.borrow();
                if let Some(id) = (!order.is_empty()).then(|| &order[idx.min(order.len() - 1)]) {
                    if let Some((_, _, remove)) = self.active_controls.borrow().get(id) {
                        remove.grab_focus();
                        return;
                    }
                }
                self.done_btn.grab_focus();
            }
            FocusTarget::CategorySwitch(id) => {
                if let Some(switch) = self.category_switches.borrow().get(&id) {
                    switch.grab_focus();
                }
            }
            FocusTarget::Done => {
                self.done_btn.grab_focus();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::SettingsFixture;

    fn entry(id: &str, available: bool) -> ToggleEntry {
        ToggleEntry {
            id: id.to_owned(),
            available,
        }
    }

    #[test]
    fn resolve_order_keeps_stored_order_and_appends_unknown_ids() {
        let registered = [
            "wifi",
            "wired",
            "bluetooth",
            "dark-style",
            "ext:hello:toggle",
        ];
        let stored = vec![
            "dark-style".to_owned(),
            "missing-ext".to_owned(),
            "wifi".to_owned(),
            "dark-style".to_owned(),
        ];
        assert_eq!(
            resolve_order(&registered, &stored),
            vec![
                "dark-style",
                "wifi",
                "wired",
                "bluetooth",
                "ext:hello:toggle"
            ]
        );
    }

    #[test]
    fn resolve_active_indices_follows_gnome_51_when_not_editable() {
        let entries = vec![
            entry("wifi", true),
            entry("wwan", false),
            entry("dark-style", true),
        ];
        let config = LayoutConfig {
            editable: false,
            order: vec!["dark-style".into(), "wifi".into()],
            hidden: BTreeSet::from(["wifi".to_owned()]),
        };
        assert_eq!(resolve_active_indices(&entries, &config), vec![0, 2]);
    }

    #[test]
    fn resolve_active_indices_skips_hidden_and_unavailable_items() {
        let entries = vec![
            entry("wifi", true),
            entry("wwan", false),
            entry("night-light", true),
            entry("dark-style", true),
        ];
        let config = LayoutConfig {
            editable: true,
            order: vec![
                "dark-style".into(),
                "wwan".into(),
                "night-light".into(),
                "wifi".into(),
            ],
            hidden: BTreeSet::from(["night-light".to_owned()]),
        };
        assert_eq!(resolve_active_indices(&entries, &config), vec![3, 0]);
    }

    #[test]
    fn move_active_item_skips_hidden_and_unavailable_neighbors() {
        let entries = vec![
            entry("wifi", true),
            entry("wwan", false),
            entry("night-light", true),
            entry("dark-style", true),
        ];
        let mut config = LayoutConfig {
            editable: true,
            order: vec![
                "wifi".into(),
                "wwan".into(),
                "night-light".into(),
                "dark-style".into(),
            ],
            hidden: BTreeSet::from(["night-light".to_owned()]),
        };

        // Active items are [wifi, dark-style]; moving dark-style up swaps it
        // past hidden night-light and unavailable wwan directly before wifi.
        let pos = move_active_item(&entries, &mut config, "dark-style", -1);
        assert_eq!(pos, Some(0));
        let active: Vec<&str> = resolve_active_indices(&entries, &config)
            .into_iter()
            .map(|i| entries[i].id.as_str())
            .collect();
        assert_eq!(active, vec!["dark-style", "wifi"]);
    }

    #[test]
    fn absent_extension_id_preserves_position_and_hidden_state_across_disappearance() {
        let ext = extension_toggle_id("org.tuna.extensions.Hello", "toggle");
        let entries_with_ext = vec![
            entry("wifi", true),
            entry("night-light", true),
            entry("dark-style", true),
            entry(&ext, true),
        ];
        let mut config = LayoutConfig {
            editable: true,
            order: vec![
                "wifi".into(),
                ext.clone(),
                "night-light".into(),
                "dark-style".into(),
            ],
            hidden: BTreeSet::new(),
        };

        // Extension disappears, user reorders dark-style before night-light.
        let entries_without_ext = vec![
            entry("wifi", true),
            entry("night-light", true),
            entry("dark-style", true),
        ];
        let pos = move_active_item(&entries_without_ext, &mut config, "dark-style", -1);
        assert_eq!(pos, Some(1));
        assert!(config.order.contains(&ext));

        // Extension reappears: it keeps its stored spot after wifi.
        let active: Vec<&str> = resolve_active_indices(&entries_with_ext, &config)
            .into_iter()
            .map(|i| entries_with_ext[i].id.as_str())
            .collect();
        assert_eq!(
            active,
            vec!["wifi", ext.as_str(), "dark-style", "night-light"]
        );

        // Hidden state also survives disappearance and reappearance.
        assert!(set_item_visible(&mut config, &ext, false));
        let active_hidden: Vec<&str> = resolve_active_indices(&entries_with_ext, &config)
            .into_iter()
            .map(|i| entries_with_ext[i].id.as_str())
            .collect();
        assert_eq!(active_hidden, vec!["wifi", "dark-style", "night-light"]);
    }

    #[test]
    fn set_item_visible_and_reset_layout() {
        let mut config = LayoutConfig {
            editable: true,
            order: vec!["dark-style".into(), "wifi".into()],
            hidden: BTreeSet::new(),
        };
        assert!(set_item_visible(&mut config, "wifi", false));
        assert!(!set_item_visible(&mut config, "wifi", false));
        assert!(config.hidden.contains("wifi"));
        assert!(set_item_visible(&mut config, "wifi", true));
        assert!(!config.hidden.contains("wifi"));

        assert!(reset_layout(&mut config));
        assert!(config.order.is_empty());
        assert!(config.hidden.is_empty());
        assert!(!reset_layout(&mut config));
    }

    #[test]
    fn toggle_groups_cover_all_five_gnome_groups_and_extensions() {
        let labels: Vec<&str> = ToggleGroup::ALL.iter().map(|g| g.label()).collect();
        assert_eq!(
            labels,
            vec![
                "Connectivity",
                "Device",
                "Personalization",
                "Privacy",
                "Accessibility",
                "Extensions",
            ]
        );
    }

    #[test]
    fn the_schema_ships_editable_off_by_default() {
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let schema = xml
            .split("<schema id=\"org.tuna.shell.quick-settings\"")
            .nth(1)
            .and_then(|rest| rest.split("</schema>").next())
            .expect("org.tuna.shell.quick-settings schema");
        let editable = schema
            .split("<key name=\"editable\" type=\"b\">")
            .nth(1)
            .expect("editable key");
        assert!(editable
            .trim_start()
            .starts_with("<default>false</default>"));
        let order = schema
            .split("<key name=\"toggle-order\" type=\"as\">")
            .nth(1)
            .expect("toggle-order key");
        assert!(order.trim_start().starts_with("<default>[]</default>"));
        let hidden = schema
            .split("<key name=\"hidden-toggles\" type=\"as\">")
            .nth(1)
            .expect("hidden-toggles key");
        assert!(hidden.trim_start().starts_with("<default>[]</default>"));
    }

    #[test]
    fn settings_fixture_roundtrips_editable_order_and_hidden() {
        let _guard = crate::test_dispatch_guard();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let fixture = SettingsFixture::new(xml);
        let settings = fixture.settings(SCHEMA);

        let initial = read_config(Some(&settings));
        assert!(!initial.editable);
        assert!(initial.order.is_empty());
        assert!(initial.hidden.is_empty());

        settings.set_boolean(KEY_EDITABLE, true).unwrap();
        let order = vec!["dark-style".to_owned(), "wifi".to_owned()];
        write_order(Some(&settings), &order);
        let hidden = BTreeSet::from(["do-not-disturb".to_owned()]);
        write_hidden(Some(&settings), &hidden);

        let roundtrip = read_config(Some(&settings));
        assert!(roundtrip.editable);
        assert_eq!(roundtrip.order, order);
        assert_eq!(roundtrip.hidden, hidden);
    }
}
