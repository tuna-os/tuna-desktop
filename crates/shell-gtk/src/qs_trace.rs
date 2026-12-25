//! Opt-in trace of pointer presses on Quick Settings, so that a proof can
//! tell a click that missed from one that did nothing (#3164). Off unless
//! `TUNA_QS_TRACE` is set. It only observes: capture phase, nothing claimed.

use gtk4::prelude::*;
use gtk4::{self as gtk, glib};
use std::cell::RefCell;

thread_local! {
    /// Traced menu buttons and their accessible labels, which GTK cannot
    /// read back.
    static NAMES: RefCell<Vec<(glib::WeakRef<gtk::Widget>, String)>> = Default::default();
}

fn enabled() -> bool {
    std::env::var_os("TUNA_QS_TRACE").is_some()
}

/// Log each press on `popover`: where, and the widget picked there.
pub fn presses(popover: &gtk::Popover) {
    if !enabled() {
        return;
    }
    let click = gtk::GestureClick::new();
    click.set_button(0);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    click.connect_pressed(|click, _, x, y| {
        let Some(popover) = click.widget() else {
            return;
        };
        let (dx, dy) = popover
            .downcast_ref::<gtk::Popover>()
            .map_or((0.0, 0.0), |popover| popover.surface_transform());
        let mut widget = popover.pick(x, y, gtk::PickFlags::DEFAULT);
        let mut chain = Vec::new();
        while let Some(current) = widget.filter(|widget| *widget != popover) {
            chain.push(describe(&current));
            widget = current.parent();
        }
        chain.truncate(4);
        eprintln!(
            "tuna-shell-gtk: qs-trace: press at surface {:.0} {:.0} on {}",
            x + dx,
            y + dy,
            chain.join(" < ")
        );
    });
    popover.add_controller(click);
}

/// Log `button`'s toggles under its accessible label, `name`.
pub fn menu_button(button: &gtk::ToggleButton, name: &str) {
    if !enabled() {
        return;
    }
    NAMES.with_borrow_mut(|names| {
        names.push((
            button.upcast_ref::<gtk::Widget>().downgrade(),
            name.to_owned(),
        ))
    });
    let name = name.to_owned();
    button.connect_toggled(move |button| {
        eprintln!(
            "tuna-shell-gtk: qs-trace: \"{name}\" toggled, active={}",
            button.is_active()
        );
    });
}

/// A widget's type, CSS classes and label.
fn describe(widget: &gtk::Widget) -> String {
    let label = NAMES
        .with_borrow(|names| {
            names
                .iter()
                .find(|(named, _)| named.upgrade().as_ref() == Some(widget))
                .map(|(_, name)| name.clone())
        })
        .or_else(|| widget.downcast_ref::<gtk::Label>().map(|l| l.text().into()))
        .or_else(|| widget.tooltip_text().map(Into::into));
    let mut text = widget.type_().name().to_owned();
    for class in widget.css_classes() {
        text.push('.');
        text.push_str(&class);
    }
    if let Some(label) = label {
        text.push_str(&format!(" \"{label}\""));
    }
    text
}
