//! The switch and progress rows of an extension's menu, the subtitle line
//! every text row can have, and updating those rows without rebuilding the
//! menu around them (#1971).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;
use tuna_extension::protocol::{MenuItem, MenuItemKind};

/// How often an indeterminate bar moves while it is on screen.
const PULSE: Duration = Duration::from_millis(120);

/// A drawn menu: its rows, and the ones that can change in place.
pub struct MenuList {
    pub list: gtk::Box,
    items: RefCell<Vec<MenuItem>>,
    live: RefCell<BTreeMap<String, LiveRow>>,
}

impl MenuList {
    pub fn new(list: gtk::Box) -> Self {
        Self {
            list,
            items: RefCell::default(),
            live: RefCell::default(),
        }
    }

    /// Show `items` on the rows already drawn, when they differ only in
    /// what a switch or progress row shows. An open menu then keeps its
    /// keyboard focus while a download advances.
    pub fn update(&self, items: &[MenuItem]) -> bool {
        if !same_rows(&self.items.borrow(), items) {
            return false;
        }
        let live = self.live.borrow();
        for item in items {
            if let Some(row) = live.get(&item.id).filter(|_| is_live(item)) {
                row.show(item);
            }
        }
        *self.items.borrow_mut() = items.to_vec();
        true
    }

    /// Remove every row; the caller draws `items` next.
    pub fn clear(&self, items: &[MenuItem]) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.live.borrow_mut().clear();
        *self.items.borrow_mut() = items.to_vec();
    }

    /// Whether the progress row `id`'s timer is running.
    #[cfg(test)]
    pub fn pulsing(&self, id: &str) -> bool {
        let live = self.live.borrow();
        let State::Progress(progress) = &live[id].state else {
            panic!("{id} is no progress row");
        };
        let timer = progress.pulse.timer.take();
        let running = timer.is_some();
        progress.pulse.timer.set(timer);
        running
    }

    pub fn keep(&self, id: &str, row: LiveRow) {
        self.live.borrow_mut().insert(id.to_owned(), row);
    }
}

fn is_live(item: &MenuItem) -> bool {
    matches!(item.kind, MenuItemKind::Switch | MenuItemKind::Progress)
}

/// Whether the rows drawn for `old` can show `new`.
fn same_rows(old: &[MenuItem], new: &[MenuItem]) -> bool {
    // What a live row shows does not count.
    let fixed = |item: &MenuItem| {
        let mut item = item.clone();
        if is_live(&item) {
            item.label.clear();
            item.subtitle.clear();
            item.detail.clear();
            item.checked = false;
            item.sensitive = true;
            item.fraction = None;
        }
        item
    };
    old.len() == new.len()
        && new.iter().any(is_live)
        // The user moves these themselves: an extension that refuses the
        // choice sends the same rows to put them back.
        && !new
            .iter()
            .any(|i| matches!(i.kind, MenuItemKind::Slider | MenuItemKind::Segment))
        && old.iter().zip(new).all(|(o, n)| fixed(o) == fixed(n))
}

/// The label and, under it, the subtitle.
struct Text {
    column: gtk::Box,
    label: gtk::Label,
    subtitle: gtk::Label,
}

impl Text {
    fn new() -> Self {
        let line = || {
            let label = gtk::Label::new(None);
            label.set_xalign(0.0);
            label
        };
        let (label, subtitle) = (line(), line());
        subtitle.add_css_class("dimmed");
        subtitle.add_css_class("tuna-extension-subtitle");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.set_hexpand(true);
        column.set_valign(gtk::Align::Center);
        column.append(&label);
        column.append(&subtitle);
        Self {
            column,
            label,
            subtitle,
        }
    }

    fn show(&self, item: &MenuItem) {
        self.label.set_text(&item.label);
        show_line(&self.subtitle, &item.subtitle);
    }
}

fn show_line(label: &gtk::Label, text: &str) {
    label.set_text(text);
    label.set_visible(!text.is_empty());
}

/// A row's text, for a row that is rebuilt when it changes.
pub fn text(item: &MenuItem) -> gtk::Box {
    let text = Text::new();
    text.show(item);
    text.column
}

/// The subtitle as the row's accessible description.
pub fn describe(row: &impl IsA<gtk::Accessible>, item: &MenuItem) {
    if item.subtitle.is_empty() {
        row.reset_property(gtk::AccessibleProperty::Description);
    } else {
        row.update_property(&[gtk::accessible::Property::Description(&item.subtitle)]);
    }
}

/// A drawn row that [`MenuList::update`] can change.
pub struct LiveRow {
    /// Greyed out as a whole.
    row: gtk::Widget,
    text: Text,
    detail: gtk::Label,
    state: State,
}

enum State {
    Switch(gtk::Switch),
    Progress(Progress),
}

impl LiveRow {
    fn show(&self, item: &MenuItem) {
        self.text.show(item);
        show_line(&self.detail, &item.detail);
        self.row.set_sensitive(item.sensitive);
        let name = if item.detail.is_empty() {
            item.label.clone()
        } else {
            format!("{}, {}", item.label, item.detail)
        };
        let name = [gtk::accessible::Property::Label(&name)];
        match &self.state {
            State::Switch(switch) => {
                switch.set_active(item.checked);
                self.row.update_property(&name);
                describe(&self.row, item);
                self.row
                    .update_state(&[gtk::accessible::State::Checked(if item.checked {
                        gtk::AccessibleTristate::True
                    } else {
                        gtk::AccessibleTristate::False
                    })]);
            }
            State::Progress(progress) => {
                progress.show(item.fraction);
                progress.bar.update_property(&name);
                describe(&progress.bar, item);
            }
        }
    }
}

/// The icon, text and detail every row starts with.
fn line(item: &MenuItem) -> (gtk::Box, Text, gtk::Label) {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let icon = |name: &str| {
        if !name.is_empty() {
            let icon = gtk::Image::from_icon_name(name);
            icon.add_css_class("popup-menu-icon");
            line.append(&icon);
        }
    };
    icon(&item.icon);
    let text = Text::new();
    line.append(&text.column);
    icon(&item.detail_icon);
    let detail = gtk::Label::new(None);
    detail.add_css_class("dimmed");
    line.append(&detail);
    (line, text, detail)
}

/// GNOME's `PopupSwitchMenuItem`: the whole row is the control and the
/// switch at its end only shows the state, which is the extension's.
pub fn switch(item: &MenuItem, class: &str) -> (gtk::Button, LiveRow) {
    let (line, text, detail) = line(item);
    let switch = gtk::Switch::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .valign(gtk::Align::Center)
        .can_target(false)
        .can_focus(false)
        .build();
    crate::status_shapes::mark(&switch);
    line.append(&switch);
    let button = gtk::Button::builder()
        .accessible_role(gtk::AccessibleRole::Switch)
        .child(&line)
        .build();
    button.add_css_class(class);
    let live = LiveRow {
        row: button.clone().upcast(),
        text,
        detail,
        state: State::Switch(switch),
    };
    live.show(item);
    (button, live)
}

/// The row's text over a progress bar. Nothing in it can be chosen.
pub fn progress(item: &MenuItem) -> (gtk::Box, LiveRow) {
    let (line, text, detail) = line(item);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    column.add_css_class("tuna-extension-progress");
    column.append(&line);
    let progress = Progress::new();
    column.append(&progress.bar);
    let live = LiveRow {
        row: column.clone().upcast(),
        text,
        detail,
        state: State::Progress(progress),
    };
    live.show(item);
    (column, live)
}

struct Progress {
    bar: gtk::ProgressBar,
    pulse: Rc<Pulse>,
}

/// The timer that moves an indeterminate bar, running only while the bar
/// is on screen.
#[derive(Default)]
struct Pulse {
    busy: Cell<bool>,
    timer: Cell<Option<glib::SourceId>>,
}

impl Pulse {
    fn sync(&self, bar: &gtk::ProgressBar) {
        let timer = self.timer.take();
        let run = self.busy.get() && bar.is_mapped();
        self.timer.set(match timer {
            Some(timer) if !run => {
                timer.remove();
                None
            }
            None if run => {
                let bar = bar.downgrade();
                // Unmapping the bar, which destroying it does, removes this.
                Some(glib::timeout_add_local(PULSE, move || {
                    if let Some(bar) = bar.upgrade() {
                        bar.pulse();
                    }
                    glib::ControlFlow::Continue
                }))
            }
            timer => timer,
        });
    }
}

impl Progress {
    fn new() -> Self {
        let bar = gtk::ProgressBar::new();
        let pulse = Rc::new(Pulse::default());
        let sync = pulse.clone();
        bar.connect_map(move |bar| sync.sync(bar));
        let sync = pulse.clone();
        bar.connect_unmap(move |bar| sync.sync(bar));
        Self { bar, pulse }
    }

    fn show(&self, fraction: Option<f64>) {
        match fraction {
            Some(fraction) => self.bar.set_fraction(fraction),
            None => self.bar.pulse(),
        }
        self.pulse.busy.set(fraction.is_none());
        self.pulse.sync(&self.bar);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_live_rows_state_is_updated_in_place() {
        let rows = |on, done| {
            vec![
                MenuItem::action("a", "A"),
                MenuItem::switch("s", "S", on),
                MenuItem::progress("p", "P", done).with_subtitle("x"),
            ]
        };
        let old = rows(false, Some(0.1));
        assert!(same_rows(&old, &rows(true, None)));
        let mut changed = rows(false, Some(0.1));
        changed[0].label = "B".into();
        assert!(!same_rows(&old, &changed), "an action row changed");
        let mut icon = rows(false, Some(0.1));
        icon[2].icon = "a-symbolic".into();
        assert!(!same_rows(&old, &icon), "an icon is not live");
        assert!(!same_rows(&old, &old[..2]), "a row went away");
        assert!(!same_rows(&[], &[]), "nothing live");
        let mut slider = old.clone();
        slider[0].kind = MenuItemKind::Slider;
        assert!(!same_rows(&slider, &slider), "a slider must snap back");
    }
}
