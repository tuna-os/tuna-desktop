//! GNOME's prompt list as a GTK widget (`js/gdm/authList.js`): the
//! prompt's title over one row for each choice, shared by the unlock
//! dialog and the login dialog (feature `gtk`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::{Ask, Choice, View};

/// An [`Ask::Choices`] list: Up and Down move between its rows, Return
/// chooses one.
pub struct ChoiceList {
    pub root: gtk::Box,
    title: gtk::Label,
    list: gtk::ListBox,
    /// The prompt and choices on screen, if any.
    shown: RefCell<Option<(String, Vec<Choice>)>>,
    /// Something modal over the prompt has the focus.
    focus_held: Rc<Cell<bool>>,
}

impl ChoiceList {
    pub fn new() -> Rc<Self> {
        let title = gtk::Label::new(None);
        title.add_css_class("login-dialog-auth-list-title-label");
        title.set_wrap(true);
        let list = gtk::ListBox::new();
        list.add_css_class("login-dialog-auth-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.add_css_class("login-dialog-auth-list-view");
        root.append(&title);
        root.append(&list);
        root.set_visible(false);
        Rc::new(Self {
            root,
            title,
            list,
            shown: RefCell::default(),
            focus_held: Rc::default(),
        })
    }

    /// `choose(key)` when a row is activated.
    pub fn connect(self: &Rc<Self>, choose: impl Fn(String) + 'static) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |list, row| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            // A row that left the list has no index: before GTK 4.18 (4.14
            // seen) asking for it reads the freed sequence node and crashes.
            if row.parent().as_ref() != Some(list.upcast_ref()) {
                return;
            }
            let key = usize::try_from(row.index()).ok().and_then(|i| {
                let shown = ui.shown.borrow();
                shown.as_ref()?.1.get(i).map(|choice| choice.key.clone())
            });
            if let Some(key) = key {
                choose(key);
            }
        });
    }

    /// Show the machine's list, or nothing when it shows another step. A
    /// new list's first row takes the focus once it is mapped, unless
    /// [`Self::hold_focus`] is on by then.
    pub fn render(&self, view: &View) {
        let wanted = match &view.ask {
            Some(Ask::Choices { prompt, choices }) => Some((prompt.clone(), choices.clone())),
            _ => None,
        };
        let changed = *self.shown.borrow() != wanted;
        if changed {
            self.fill(wanted);
        }
        self.list.set_sensitive(view.sensitive);
        if changed && view.sensitive {
            if let Some(row) = self.list.row_at_index(0) {
                let held = self.focus_held.clone();
                glib::idle_add_local_once(move || {
                    if !held.get() {
                        row.grab_focus();
                    }
                });
            }
        }
    }

    fn fill(&self, wanted: Option<(String, Vec<Choice>)>) {
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        self.root.set_visible(wanted.is_some());
        if let Some((prompt, choices)) = &wanted {
            self.title.set_label(prompt);
            self.list
                .update_property(&[gtk::accessible::Property::Label(prompt)]);
            for choice in choices {
                self.list.append(&row(choice));
            }
            self.list.set_visible(!choices.is_empty());
        }
        *self.shown.borrow_mut() = wanted;
    }

    /// While held, a new list does not take the focus by itself: a modal
    /// dialog over the prompt has it.
    pub fn hold_focus(&self, held: bool) {
        self.focus_held.set(held);
    }

    /// Whether a list is on screen.
    pub fn is_shown(&self) -> bool {
        self.shown.borrow().is_some()
    }

    /// Give the list the keyboard focus: the row that has it keeps it.
    pub fn focus(&self) {
        let held = self
            .list
            .root()
            .and_then(|root| root.focus())
            .is_some_and(|focus| focus.is_ancestor(&self.list));
        if !held {
            if let Some(row) = self.list.row_at_index(0) {
                row.grab_focus();
            }
        }
    }
}

/// authList.js `addItem`.
fn row(choice: &Choice) -> gtk::ListBoxRow {
    let item = gtk::Box::new(gtk::Orientation::Vertical, 2);
    item.add_css_class("login-dialog-auth-list-item");
    let title = gtk::Label::new(Some(&choice.title));
    title.set_xalign(0.0);
    title.add_css_class("login-dialog-auth-list-label");
    item.append(&title);
    if let Some(subtitle) = &choice.subtitle {
        let label = gtk::Label::new(Some(subtitle));
        label.set_xalign(0.0);
        label.add_css_class("dim-label");
        item.append(&label);
    }
    let row = gtk::ListBoxRow::new();
    row.set_child(Some(&item));
    row.update_property(&[gtk::accessible::Property::Label(&choice.title)]);
    row
}
