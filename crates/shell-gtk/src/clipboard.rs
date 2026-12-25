//! Clipboard history (#1556, `docs/design/clipboard-history.md`), after
//! GNOME's "Clipboard Feedback & History" concept (os-mockups
//! `25e84f26`): a top-bar clipboard indicator, shown only while the
//! clipboard holds something and flashing briefly on a new copy,
//! opening a popover with a search entry, the current clipboard (with
//! edit and clear buttons), the history (Clear All, a copy button per
//! row, picture thumbnails), and an auto-saving Edit sub-view.
//!
//! GNOME Shell 51 has no clipboard history, so it is off unless
//! `org.tuna.shell.clipboard enabled` is set (Ohio sets it). The history
//! itself lives in the compositor; the shell is only sent redacted
//! previews ([`ClipItem`]) and sends back what the user picked or
//! edited. A sensitive item never has a preview: it shows as a hidden
//! password with the mockup's reveal (eye) button, which asks the
//! compositor for its text once; the text is forgotten when the popover
//! closes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::gdk;
use gtk::prelude::*;
use gtk4 as gtk;
use gtk4::gio;

use tuna_shell_control::{ClipItem, ClipKind, ClipboardHistoryAction};

use crate::i18n::tr;
use crate::logic::ClockFormat;

const FLASH_MS: f64 = 600.0;
const EDIT_DEBOUNCE_MS: u64 = 500;
const STACK_TRANSITION_MS: f64 = 200.0;

pub const SCHEMA: &str = "org.tuna.shell.clipboard";
pub const ICON: &str = "edit-paste-symbolic";

/// `org.tuna.shell.clipboard`, when installed.
pub fn settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}

/// The history settings as the compositor takes them: enabled, max
/// items, max age in seconds. GNOME 51's (none: off) without the schema.
pub fn wire_settings(settings: Option<&gio::Settings>) -> (bool, u32, u32, u32) {
    match settings {
        Some(s) => (
            s.boolean("enabled"),
            s.uint("max-items"),
            s.uint("max-age").saturating_mul(60),
            s.uint("sensitive-max-age").saturating_mul(60),
        ),
        None => (false, 25, 3 * 3600, 5 * 60),
    }
}

/// The history shortcut's accelerators, empty while the history is off
/// (the key then reaches the focused window, as in GNOME 51).
pub fn accelerators(settings: Option<&gio::Settings>) -> Vec<String> {
    let Some(settings) = settings else {
        return Vec::new();
    };
    if !settings.boolean("enabled") {
        return Vec::new();
    }
    settings
        .strv("toggle-clipboard-history")
        .iter()
        .map(|a| a.to_string())
        .filter(|a| !a.is_empty())
        .collect()
}

/// What a row shows the item as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Text,
    Url,
    Picture,
    Password,
    Other,
}

impl Shown {
    pub fn of(item: &ClipItem) -> Self {
        match item.kind {
            ClipKind::Text if is_url(&item.preview) => Self::Url,
            ClipKind::Text => Self::Text,
            ClipKind::Image => Self::Picture,
            ClipKind::Sensitive => Self::Password,
            ClipKind::Other => Self::Other,
        }
    }

    /// The mockup's kind name ("Text · Copied 17:34").
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Url => "URL",
            Self::Picture => "Picture",
            Self::Password => "Password",
            Self::Other => "Content",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Text => "format-justify-left-symbolic",
            Self::Url => "web-browser-symbolic",
            Self::Picture => "image-x-generic-symbolic",
            Self::Password => "dialog-password-symbolic",
            Self::Other => ICON,
        }
    }
}

/// One line of text that is a web, FTP or mail address.
pub fn is_url(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return false;
    }
    ["http://", "https://", "ftp://", "mailto:"]
        .iter()
        .any(|scheme| {
            text.len() > scheme.len() && text[..scheme.len()].eq_ignore_ascii_case(scheme)
        })
}

/// The row's title: the first two non-empty lines, trimmed at the end.
pub fn title(item: &ClipItem) -> String {
    match Shown::of(item) {
        Shown::Password => "••••••••".to_owned(),
        Shown::Picture => "Picture".to_owned(),
        Shown::Other => "Copied content".to_owned(),
        Shown::Text | Shown::Url => {
            let lines: Vec<&str> = item
                .preview
                .lines()
                .map(str::trim_end)
                .skip_while(|line| line.trim().is_empty())
                .take(2)
                .collect();
            lines.join("\n")
        }
    }
}

/// "Copied 17:34", or "Copied 5:34 PM" with a 12-hour clock.
pub fn copied(copied_at: i64, clock: ClockFormat) -> String {
    let format = match clock {
        ClockFormat::TwelveHour => "%l:%M %p",
        ClockFormat::TwentyFourHour => "%H:%M",
    };
    let time = glib::DateTime::from_unix_local(copied_at)
        .ok()
        .and_then(|t| t.format(format).ok())
        .map(|t| t.trim().to_owned())
        .unwrap_or_default();
    format!("Copied {time}")
}

/// The row's accessible label: kind, time and text; a password only
/// once the user revealed it (`revealed`).
pub fn accessible_label(item: &ClipItem, clock: ClockFormat, revealed: Option<&str>) -> String {
    let shown = Shown::of(item);
    let time = copied(item.copied_at, clock).to_lowercase();
    let text = match (shown, revealed) {
        (Shown::Password, Some(text)) => text.replace('\n', " "),
        (Shown::Password, None) => "hidden".to_owned(),
        _ => title(item).replace('\n', " "),
    };
    format!("{}, {time}, {text}", shown.name())
}

/// The items whose text or kind name matches `query` (case-insensitive),
/// or every item for an empty query. Passwords never match.
pub fn filter<'a>(items: &'a [ClipItem], query: &str) -> Vec<&'a ClipItem> {
    let query = query.trim().to_lowercase();
    items
        .iter()
        .filter(|item| {
            query.is_empty()
                || (item.kind != ClipKind::Sensitive
                    && (item.preview.to_lowercase().contains(&query)
                        || Shown::of(item).name().to_lowercase().contains(&query)))
        })
        .collect()
}

/// Whether receiving `next` as the current clipboard after `prev` should
/// light up the indicator (`clipboard-flash` CSS class).
pub fn should_flash(
    prev: Option<&ClipItem>,
    next: Option<&ClipItem>,
    enabled: bool,
    editing: bool,
) -> bool {
    if !enabled || editing {
        return false;
    }
    let Some(next) = next else {
        return false;
    };
    let Some(prev) = prev else {
        return true;
    };
    // An entry ageing out of history while still on the clipboard drops
    // its id to 0 without a new copy.
    let aged_out = prev.id != 0
        && next.id == 0
        && prev.copied_at == next.copied_at
        && prev.preview == next.preview
        && prev.thumbnail == next.thumbnail;
    if aged_out {
        return false;
    }
    prev.id != next.id
        || prev.kind != next.kind
        || prev.copied_at != next.copied_at
        || prev.preview != next.preview
        || prev.thumbnail != next.thumbnail
}

pub struct Clipboard {
    pub button: gtk::MenuButton,
    popover: gtk::Popover,
    stack: gtk::Stack,
    search: gtk::SearchEntry,
    current: gtk::Box,
    list: gtk::ListBox,
    clear_all: gtk::Button,
    empty: gtk::Label,
    edit_back: gtk::Button,
    edit_view: gtk::TextView,
    state: RefCell<(Option<ClipItem>, Vec<ClipItem>)>,
    /// Passwords the user revealed, by entry id, until the popover closes.
    revealed: RefCell<std::collections::HashMap<u64, String>>,
    editing_id: Cell<Option<u64>>,
    loading_edit: Cell<bool>,
    edit_dirty: Cell<bool>,
    edit_timer: RefCell<Option<glib::SourceId>>,
    flash_timer: RefCell<Option<glib::SourceId>>,
    enabled: Cell<bool>,
    clock: Cell<ClockFormat>,
    send: Rc<dyn Fn(ClipboardHistoryAction)>,
}

impl Clipboard {
    pub fn new(send: Rc<dyn Fn(ClipboardHistoryAction)>) -> Rc<Self> {
        let popover = crate::transient::MenuPopover::new_popover();
        popover.add_css_class("tuna-shell-popover");
        popover.add_css_class("tuna-clipboard");
        popover.set_has_arrow(false);

        let stack = gtk::Stack::new();
        stack.set_vhomogeneous(false);
        stack.add_css_class("popup-menu-content");
        stack.add_css_class("clipboard-content");

        let list_page = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some(&tr("Search clipboard history…")));
        search.update_property(&[gtk::accessible::Property::Label("Search clipboard history")]);
        list_page.append(&search);

        let current_heading = heading("Current Clipboard");
        list_page.append(&current_heading);
        let current = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list_page.append(&current);

        let history_header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let history_heading = heading("History");
        history_heading.set_hexpand(true);
        history_header.append(&history_heading);
        let clear_all = gtk::Button::with_label(&tr("Clear All"));
        clear_all.add_css_class("clipboard-clear-all");
        history_header.append(&clear_all);
        list_page.append(&history_header);

        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::None);
        list.set_activate_on_single_click(true);
        list.add_css_class("clipboard-history");
        list.update_property(&[gtk::accessible::Property::Label("Clipboard history")]);
        let empty = gtk::Label::new(Some(&tr("Nothing copied yet")));
        empty.add_css_class("dimmed");
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(420)
            .child(&list)
            .build();
        list_page.append(&scroller);
        list_page.append(&empty);

        let edit_page = gtk::Box::new(gtk::Orientation::Vertical, 6);
        edit_page.add_css_class("clipboard-edit-page");
        // The mockup's sub-view header: a round back button and the
        // title centred over the popover.
        let edit_header = gtk::CenterBox::new();
        let edit_back = gtk::Button::from_icon_name("go-previous-symbolic");
        edit_back.add_css_class("circular");
        edit_back.update_property(&[gtk::accessible::Property::Label(&tr("Back"))]);
        edit_back.set_tooltip_text(Some(&tr("Back")));
        edit_header.set_start_widget(Some(&edit_back));
        let edit_heading = heading("Edit Clipboard");
        edit_heading.set_xalign(0.5);
        edit_header.set_center_widget(Some(&edit_heading));
        edit_page.append(&edit_header);

        let edit_view = gtk::TextView::new();
        edit_view.set_wrap_mode(gtk::WrapMode::WordChar);
        edit_view.set_accepts_tab(false);
        edit_view.add_css_class("clipboard-edit-view");
        edit_view.update_property(&[gtk::accessible::Property::Label("Edit clipboard")]);
        let edit_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(220)
            .max_content_height(380)
            .vexpand(true)
            .child(&edit_view)
            .build();
        edit_page.append(&edit_scroller);

        stack.add_named(&list_page, Some("list"));
        stack.add_named(&edit_page, Some("edit"));
        stack.set_visible_child_name("list");
        popover.set_child(Some(&stack));

        // The mockup's flash: the indicator lights up and a dot on the
        // icon says where the copy went.
        let image = gtk::Image::from_icon_name(ICON);
        image.add_css_class("system-status-icon");
        let badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        badge.add_css_class("clipboard-badge");
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::End);
        badge.set_can_target(false);
        let icon = gtk::Overlay::new();
        icon.set_child(Some(&image));
        icon.add_overlay(&badge);
        let button = crate::panel_menu_button(&icon, "Clipboard", &popover);
        button.add_css_class("clipboard-indicator");
        button.set_visible(false);

        let this = Rc::new(Self {
            button,
            popover,
            stack,
            search,
            current,
            list,
            clear_all,
            empty,
            edit_back,
            edit_view,
            state: RefCell::default(),
            revealed: RefCell::default(),
            editing_id: Cell::new(None),
            loading_edit: Cell::new(false),
            edit_dirty: Cell::new(false),
            edit_timer: RefCell::default(),
            flash_timer: RefCell::default(),
            enabled: Cell::new(false),
            clock: Cell::new(ClockFormat::TwentyFourHour),
            send,
        });
        this.connect();
        this
    }

    fn connect(self: &Rc<Self>) {
        // Escape in the search clears a query, else closes the history,
        // as Escape closes any GNOME menu. GtkSearchEntry takes Escape
        // for itself (stop-search), so without this the popover stayed
        // open, holding keyboard focus, whenever the search had it (as
        // it does after Back from the Edit sub-view).
        let weak = Rc::downgrade(self);
        self.search.connect_stop_search(move |search| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            if search.text().is_empty() {
                this.button.popdown();
            } else {
                search.set_text("");
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.fill_history();
            }
        });
        // Enter in the search entry picks the first match; Down moves
        // into the list.
        let weak = Rc::downgrade(self);
        self.search.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                if let Some(row) = this.list.row_at_index(0) {
                    row.emit_activate();
                }
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            use gtk::gdk::Key;
            let Some(this) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match key {
                Key::Down | Key::KP_Down => match this.list.row_at_index(0) {
                    Some(row) => {
                        row.grab_focus();
                        glib::Propagation::Stop
                    }
                    None => glib::Propagation::Proceed,
                },
                _ => glib::Propagation::Proceed,
            }
        });
        self.search.add_controller(keys);
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(this) = weak.upgrade() {
                if let Some(id) = row_id(row) {
                    this.activate(id);
                }
            }
        });
        // Delete removes the focused row.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            use gtk::gdk::Key;
            let Some(this) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if !matches!(key, Key::Delete | Key::KP_Delete) {
                return glib::Propagation::Proceed;
            }
            let focused = this
                .list
                .focus_child()
                .and_downcast::<gtk::ListBoxRow>()
                .and_then(|row| row_id(&row));
            match focused {
                Some(id) => {
                    (this.send)(ClipboardHistoryAction::Remove { id });
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
        self.list.add_controller(keys);
        let weak = Rc::downgrade(self);
        self.clear_all.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                (this.send)(ClipboardHistoryAction::Clear);
            }
        });
        let weak = Rc::downgrade(self);
        self.edit_back.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.leave_edit();
                this.search.grab_focus();
            }
        });
        let weak = Rc::downgrade(self);
        self.edit_view.buffer().connect_changed(move |_| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            if this.loading_edit.get() || this.editing_id.get().is_none() {
                return;
            }
            this.edit_dirty.set(true);
            if let Some(source) = this.edit_timer.borrow_mut().take() {
                source.remove();
            }
            let weak_save = Rc::downgrade(&this);
            let source =
                glib::timeout_add_local_once(Duration::from_millis(EDIT_DEBOUNCE_MS), move || {
                    if let Some(this) = weak_save.upgrade() {
                        this.edit_timer.borrow_mut().take();
                        this.flush_edit();
                    }
                });
            *this.edit_timer.borrow_mut() = Some(source);
        });
        // Each open starts with an empty search and the list view.
        let weak = Rc::downgrade(self);
        self.popover.connect_closed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.leave_edit();
                this.search.set_text("");
                // A revealed password is hidden again on every close.
                if !this.revealed.borrow().is_empty() {
                    this.revealed.borrow_mut().clear();
                    this.fill();
                }
                // Opened by the shortcut over an empty clipboard: the
                // indicator hides again.
                let shown = this.enabled.get() && this.state.borrow().0.is_some();
                this.button.set_visible(shown);
            }
        });
    }

    /// `org.tuna.shell.clipboard enabled` changed.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.set(enabled);
        if !enabled {
            self.clear_flash();
            self.button.popdown();
        }
        self.sync_visible();
    }

    /// GNOME's `clock-format` changed.
    pub fn set_clock(self: &Rc<Self>, clock: ClockFormat) {
        if self.clock.replace(clock) != clock {
            self.fill();
        }
    }

    #[cfg(test)]
    pub(crate) fn popover(&self) -> &gtk::Popover {
        &self.popover
    }

    /// The compositor's `ClipboardHistory`.
    pub fn update(self: &Rc<Self>, current: Option<ClipItem>, items: Vec<ClipItem>) {
        let prev_current = self.state.borrow().0.clone();
        let flash = should_flash(
            prev_current.as_ref(),
            current.as_ref(),
            self.enabled.get(),
            self.editing_id.get().is_some(),
        );
        // An entry that left (expired, removed, the screen locked) takes
        // its revealed text with it.
        self.revealed
            .borrow_mut()
            .retain(|id, _| items.iter().any(|item| item.id == *id));
        if let Some(editing) = self.editing_id.get() {
            if !items.iter().any(|item| item.id == editing) {
                self.leave_edit();
            }
        }
        *self.state.borrow_mut() = (current, items);
        self.fill();
        self.sync_visible();
        if flash {
            self.flash();
        }
    }

    /// The shortcut: open with the search focused, or close.
    pub fn toggle_from_keyboard(&self) {
        if !self.enabled.get() {
            return;
        }
        if self.button.is_active() {
            self.button.popdown();
            return;
        }
        self.sync_stack_transition();
        self.stack.set_visible_child_name("list");
        // The shortcut opens the history even while the clipboard is
        // empty, so the user learns it is there.
        self.button.set_visible(true);
        self.button.popup();
        self.search.grab_focus();
        if let Some(window) = self.button.root().and_downcast::<gtk::Window>() {
            window.set_focus_visible(true);
        }
    }

    fn sync_visible(&self) {
        let shown = self.enabled.get() && self.state.borrow().0.is_some();
        if !shown && self.button.is_active() && !self.enabled.get() {
            self.button.popdown();
        }
        self.button.set_visible(shown || self.button.is_active());
    }

    fn sync_stack_transition(&self) {
        let policy = crate::motion::current();
        let kind = if !crate::transient::animations() {
            gtk::StackTransitionType::None
        } else if crate::transient::motion_allowed() {
            gtk::StackTransitionType::SlideLeftRight
        } else {
            gtk::StackTransitionType::Crossfade
        };
        let duration = policy.adjust_ms(STACK_TRANSITION_MS).round() as u32;
        self.stack.set_transition_type(kind);
        self.stack.set_transition_duration(duration);
    }

    fn clear_flash(&self) {
        if let Some(source) = self.flash_timer.borrow_mut().take() {
            source.remove();
        }
        self.button.remove_css_class("clipboard-flash");
    }

    fn flash(self: &Rc<Self>) {
        let policy = crate::motion::current();
        let ms = policy.adjust_ms(FLASH_MS);
        if !policy.allows_motion() || ms <= 0.0 {
            self.clear_flash();
            return;
        }
        self.clear_flash();
        self.button.add_css_class("clipboard-flash");
        let ms = ms.round() as u64;
        eprintln!("tuna-shell-gtk: clipboard indicator flash ({ms} ms)");
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(Duration::from_millis(ms), move || {
            if let Some(this) = weak.upgrade() {
                this.flash_timer.borrow_mut().take();
                this.button.remove_css_class("clipboard-flash");
            }
        });
        *self.flash_timer.borrow_mut() = Some(source);
    }

    fn open_edit(&self, id: u64) {
        self.flush_edit();
        self.editing_id.set(Some(id));
        self.edit_dirty.set(false);
        self.loading_edit.set(true);
        self.edit_view.buffer().set_text("");
        self.loading_edit.set(false);
        self.edit_view.set_sensitive(false);
        self.sync_stack_transition();
        self.stack.set_visible_child_name("edit");
        (self.send)(ClipboardHistoryAction::PrepareEdit { id });
    }

    fn flush_edit(&self) {
        if let Some(source) = self.edit_timer.borrow_mut().take() {
            source.remove();
        }
        if !self.edit_dirty.replace(false) {
            return;
        }
        let Some(id) = self.editing_id.get() else {
            return;
        };
        let buf = self.edit_view.buffer();
        let text = buf
            .text(&buf.start_iter(), &buf.end_iter(), false)
            .to_string();
        (self.send)(ClipboardHistoryAction::Edit { id, text });
    }

    fn leave_edit(&self) {
        self.flush_edit();
        self.editing_id.set(None);
        self.loading_edit.set(true);
        self.edit_view.buffer().set_text("");
        self.loading_edit.set(false);
        self.edit_view.set_sensitive(false);
        self.sync_stack_transition();
        self.stack.set_visible_child_name("list");
    }

    /// The compositor's `ClipboardRevealed`: populate the Edit sub-view
    /// if editing `id`, else show the revealed password while the popover
    /// stays open.
    pub fn revealed(self: &Rc<Self>, id: u64, text: String) {
        if !self.button.is_active() {
            return;
        }
        if self.editing_id.get() == Some(id)
            && self.stack.visible_child_name().as_deref() == Some("edit")
        {
            self.loading_edit.set(true);
            let buf = self.edit_view.buffer();
            buf.set_text(&text);
            let end = buf.end_iter();
            buf.place_cursor(&end);
            self.loading_edit.set(false);
            self.edit_dirty.set(false);
            self.edit_view.set_sensitive(true);
            self.edit_view.grab_focus();
            return;
        }
        let known = self.state.borrow().1.iter().any(|item| item.id == id);
        if known {
            self.revealed.borrow_mut().insert(id, text);
            self.fill();
        }
    }

    fn edit_button(self: &Rc<Self>, item: &ClipItem) -> Option<gtk::Button> {
        if item.kind != ClipKind::Text || item.id == 0 {
            return None;
        }
        let edit = gtk::Button::from_icon_name("document-edit-symbolic");
        edit.add_css_class("flat");
        edit.add_css_class("circular");
        edit.update_property(&[gtk::accessible::Property::Label(&tr("Edit"))]);
        edit.set_tooltip_text(Some(&tr("Edit")));
        let (weak, id) = (Rc::downgrade(self), item.id);
        edit.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.open_edit(id);
            }
        });
        Some(edit)
    }

    /// The eye button: reveal (ask the compositor) or hide again.
    fn eye(self: &Rc<Self>, item: &ClipItem) -> Option<gtk::ToggleButton> {
        if item.kind != ClipKind::Sensitive || item.id == 0 {
            return None;
        }
        let shown = self.revealed.borrow().contains_key(&item.id);
        let eye = gtk::ToggleButton::new();
        eye.set_icon_name(if shown {
            "view-conceal-symbolic"
        } else {
            "view-reveal-symbolic"
        });
        eye.add_css_class("flat");
        eye.add_css_class("circular");
        eye.set_active(shown);
        eye.update_property(&[gtk::accessible::Property::Label(&tr("Show password"))]);
        eye.set_tooltip_text(Some(&tr("Show password")));
        let (weak, id) = (Rc::downgrade(self), item.id);
        eye.connect_toggled(move |eye| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            if eye.is_active() {
                (this.send)(ClipboardHistoryAction::Reveal { id });
            } else if this.revealed.borrow_mut().remove(&id).is_some() {
                this.fill();
            }
        });
        Some(eye)
    }

    fn activate(&self, id: u64) {
        (self.send)(ClipboardHistoryAction::Activate { id });
        crate::accessibility::announce(&self.button, "Copied to clipboard");
        self.button.popdown();
    }

    fn fill(self: &Rc<Self>) {
        self.fill_current();
        self.fill_history();
    }

    fn fill_current(self: &Rc<Self>) {
        while let Some(child) = self.current.first_child() {
            self.current.remove(&child);
        }
        let current = self.state.borrow().0.clone();
        let Some(item) = current else {
            let none = gtk::Label::new(Some(&tr("The clipboard is empty")));
            none.add_css_class("dimmed");
            none.set_xalign(0.0);
            self.current.append(&none);
            return;
        };
        let clear = gtk::Button::from_icon_name("edit-clear-symbolic");
        clear.add_css_class("flat");
        clear.add_css_class("circular");
        clear.update_property(&[gtk::accessible::Property::Label(&tr("Clear clipboard"))]);
        clear.set_tooltip_text(Some(&tr("Clear clipboard")));
        let send = self.send.clone();
        clear.connect_clicked(move |_| send(ClipboardHistoryAction::ClearCurrent));
        let revealed = self.revealed.borrow().get(&item.id).cloned();
        let eye = self.eye(&item);
        let edit = self.edit_button(&item);
        let row = item_row(
            &item,
            self.clock.get(),
            revealed.as_deref(),
            eye.as_ref(),
            edit.as_ref(),
            &clear,
        );
        row.add_css_class("clipboard-current");
        self.current.append(&row);
    }

    fn fill_history(self: &Rc<Self>) {
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        let items = self.state.borrow().1.clone();
        let query = self.search.text();
        let shown = filter(&items, &query);
        self.clear_all.set_sensitive(!items.is_empty());
        self.empty.set_visible(shown.is_empty());
        self.empty.set_label(&tr(if items.is_empty() {
            "Nothing copied yet"
        } else {
            "No matches"
        }));
        for item in shown {
            let copy = gtk::Button::from_icon_name("edit-copy-symbolic");
            copy.add_css_class("flat");
            copy.add_css_class("circular");
            copy.update_property(&[gtk::accessible::Property::Label(&tr("Copy"))]);
            copy.set_tooltip_text(Some(&tr("Copy")));
            let row = gtk::ListBoxRow::new();
            row.set_widget_name(&format!("clip-{}", item.id));
            let revealed = self.revealed.borrow().get(&item.id).cloned();
            let eye = self.eye(item);
            row.set_child(Some(&item_row(
                item,
                self.clock.get(),
                revealed.as_deref(),
                eye.as_ref(),
                None,
                &copy,
            )));
            row.update_property(&[gtk::accessible::Property::Label(&accessible_label(
                item,
                self.clock.get(),
                revealed.as_deref(),
            ))]);
            let row_weak = row.downgrade();
            copy.connect_clicked(move |_| {
                if let Some(row) = row_weak.upgrade() {
                    row.emit_activate();
                }
            });
            self.list.append(&row);
        }
    }
}

fn heading(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(&tr(text)));
    label.add_css_class("heading");
    label.add_css_class("clipboard-heading");
    label.set_xalign(0.0);
    label
}

fn row_id(row: &gtk::ListBoxRow) -> Option<u64> {
    row.widget_name().strip_prefix("clip-")?.parse().ok()
}

/// The mockup's row: kind icon (or thumbnail for an image), two-line
/// title (a password's text once `revealed`), "Kind · Copied HH:MM",
/// then optional `eye`, `edit`, and `action`.
fn item_row(
    item: &ClipItem,
    clock: ClockFormat,
    revealed: Option<&str>,
    eye: Option<&gtk::ToggleButton>,
    edit: Option<&gtk::Button>,
    action: &gtk::Button,
) -> gtk::Box {
    let shown = Shown::of(item);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("clipboard-item");
    if let Some(thumb) = item.thumbnail.as_ref() {
        let texture = gdk::MemoryTexture::new(
            i32::from(thumb.width),
            i32::from(thumb.height),
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from(&thumb.rgba),
            usize::from(thumb.width) * 4,
        );
        // A square the size of the kind icons' wells, as the mockup
        // draws it; a GtkPicture took the thumbnail's own width.
        let pic = gtk::Image::from_paintable(Some(&texture));
        pic.set_pixel_size(36);
        pic.set_overflow(gtk::Overflow::Hidden);
        pic.set_valign(gtk::Align::Center);
        pic.add_css_class("clipboard-item-thumb");
        pic.update_property(&[gtk::accessible::Property::Label("Thumbnail")]);
        row.append(&pic);
    } else {
        let icon = gtk::Image::from_icon_name(shown.icon());
        icon.add_css_class("clipboard-item-icon");
        icon.set_valign(gtk::Align::Center);
        row.append(&icon);
    }
    let text = gtk::Box::new(gtk::Orientation::Vertical, 6);
    text.set_hexpand(true);
    let title_label = gtk::Label::new(Some(&revealed.map_or_else(|| title(item), str::to_owned)));
    title_label.set_xalign(0.0);
    title_label.set_wrap(true);
    title_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    title_label.set_lines(2);
    title_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title_label.set_max_width_chars(36);
    title_label.set_width_chars(24);
    title_label.add_css_class("clipboard-item-title");
    text.append(&title_label);
    let subtitle = gtk::Label::new(Some(&format!(
        "{} · {}",
        shown.name(),
        copied(item.copied_at, clock)
    )));
    subtitle.set_xalign(0.0);
    subtitle.add_css_class("dimmed");
    subtitle.add_css_class("caption");
    text.append(&subtitle);
    row.append(&text);
    if let Some(eye) = eye {
        eye.set_valign(gtk::Align::Center);
        row.append(eye);
    }
    if let Some(edit) = edit {
        edit.set_valign(gtk::Align::Center);
        row.append(edit);
    }
    action.set_valign(gtk::Align::Center);
    row.append(action);
    row.update_property(&[gtk::accessible::Property::Label(&accessible_label(
        item, clock, revealed,
    ))]);
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: ClipKind, preview: &str) -> ClipItem {
        ClipItem {
            id: 1,
            kind,
            preview: preview.into(),
            copied_at: 0,
            thumbnail: None,
        }
    }

    #[test]
    fn urls_are_single_line_addresses() {
        assert!(is_url("https://en.wikipedia.org/wiki/GNOME"));
        assert!(is_url("  HTTP://example.org\n"));
        assert!(is_url("mailto:someone@example.org"));
        assert!(!is_url("https://"));
        assert!(!is_url("see https://example.org"));
        assert!(!is_url("example.org"));
        assert_eq!(Shown::of(&item(ClipKind::Text, "https://a.b")), Shown::Url);
        assert_eq!(Shown::of(&item(ClipKind::Text, "IBAN: DE34")), Shown::Text);
    }

    #[test]
    fn titles_show_two_lines_and_never_a_password() {
        let list = item(
            ClipKind::Text,
            "\n\nShopping list:\n - 2kg carrots  \n - leeks",
        );
        assert_eq!(title(&list), "Shopping list:\n - 2kg carrots");
        let secret = item(ClipKind::Sensitive, "");
        assert_eq!(title(&secret), "••••••••");
        let label = |revealed| accessible_label(&secret, ClockFormat::TwentyFourHour, revealed);
        assert!(label(None).starts_with("Password, copied "));
        assert!(label(None).ends_with(", hidden"));
        assert!(label(Some("hunter2")).ends_with(", hunter2"));
        assert_eq!(Shown::of(&secret).name(), "Password");
    }

    #[test]
    fn copied_follows_the_clock_format() {
        let at = glib::DateTime::from_local(2026, 12, 9, 17, 34, 0.0)
            .unwrap()
            .to_unix();
        assert_eq!(copied(at, ClockFormat::TwentyFourHour), "Copied 17:34");
        assert_eq!(copied(at, ClockFormat::TwelveHour), "Copied 5:34 PM");
    }

    #[test]
    fn search_matches_text_case_insensitively_and_never_passwords() {
        let items = vec![
            ClipItem {
                id: 1,
                ..item(ClipKind::Text, "Alpha")
            },
            ClipItem {
                id: 2,
                ..item(ClipKind::Text, "beta")
            },
            ClipItem {
                id: 3,
                ..item(ClipKind::Sensitive, "")
            },
        ];
        let ids = |query: &str| {
            filter(&items, query)
                .iter()
                .map(|i| i.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(""), [1, 2, 3]);
        assert_eq!(ids("alp"), [1]);
        assert_eq!(ids(" BET "), [2]);
        assert!(ids("zzz").is_empty());
    }

    #[test]
    fn without_the_schema_the_history_is_off_and_unbound() {
        assert!(!wire_settings(None).0);
        assert!(accelerators(None).is_empty());
    }

    #[test]
    fn search_also_matches_picture_kind_name() {
        let items = vec![
            ClipItem {
                id: 1,
                ..item(ClipKind::Text, "hello")
            },
            ClipItem {
                id: 2,
                ..item(ClipKind::Image, "")
            },
            ClipItem {
                id: 3,
                ..item(ClipKind::Sensitive, "")
            },
        ];
        let ids = |query: &str| {
            filter(&items, query)
                .iter()
                .map(|i| i.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("pic"), [2]);
        assert!(ids("pass").is_empty());
    }

    #[test]
    fn indicator_flash_only_fires_for_new_copies_while_enabled() {
        let a = ClipItem {
            id: 1,
            copied_at: 100,
            ..item(ClipKind::Text, "alpha")
        };
        let b = ClipItem {
            id: 2,
            copied_at: 101,
            ..item(ClipKind::Text, "beta")
        };
        let aged = ClipItem {
            id: 0,
            copied_at: 100,
            ..item(ClipKind::Text, "alpha")
        };
        assert!(!should_flash(None, None, true, false));
        assert!(!should_flash(None, Some(&a), false, false));
        assert!(!should_flash(None, Some(&a), true, true));
        assert!(should_flash(None, Some(&a), true, false));
        assert!(!should_flash(Some(&a), Some(&a), true, false));
        assert!(!should_flash(Some(&a), Some(&aged), true, false));
        assert!(should_flash(Some(&a), Some(&b), true, false));
        assert!(!should_flash(Some(&a), None, true, false));
    }
}
