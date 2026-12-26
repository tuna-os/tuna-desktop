//! Where a pointer event ends up in the login window, behind
//! `TUNA_GREETER_TRACE` (#3241: with GTK 4.22 the Accessibility button's
//! hover controller never fired, though the motion was on the wire).
//!
//! Capture-phase controllers on the window see an event before any widget
//! does: no line means GTK never handed it to the widget tree; a line names
//! the widgets under the pointer. No key event is traced.

use gtk4 as gtk;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

/// Trace every pointer event GTK dispatches in `window`.
pub fn attach(window: &gtk::Window) {
    if std::env::var_os("TUNA_GREETER_TRACE").is_none() {
        return;
    }
    let motion = gtk::EventControllerMotion::new();
    motion.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = window.downgrade();
    let trace_at = move |event: &str, x: f64, y: f64| {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let mut path = Vec::new();
        let mut widget = window.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(picked) = widget {
            path.push(widget_label(picked.type_().name(), &picked.css_classes()));
            widget = picked.parent();
        }
        let frame = window.frame_clock().map(|clock| clock.frame_counter());
        crate::trace(&motion_line(event, x, y, frame, &path));
    };
    let enter = trace_at.clone();
    motion.connect_enter(move |_, x, y| enter("enter", x, y));
    motion.connect_motion(move |_, x, y| trace_at("motion", x, y));
    motion.connect_leave(|_| crate::trace("greeter pointer leave"));
    window.add_controller(motion);

    let raw = gtk::EventControllerLegacy::new();
    raw.set_propagation_phase(gtk::PropagationPhase::Capture);
    raw.connect_event(|_, event| {
        use gdk::EventType;
        let kind = event.event_type();
        if matches!(
            kind,
            EventType::ButtonPress
                | EventType::ButtonRelease
                | EventType::TouchBegin
                | EventType::TouchEnd
                | EventType::TouchCancel
                | EventType::GrabBroken
        ) {
            crate::trace(&format!("greeter pointer event {kind:?}"));
        }
        glib::Propagation::Proceed
    });
    window.add_controller(raw);
}

/// A widget as `Type.class.class`.
fn widget_label(kind: &str, classes: &[impl AsRef<str>]) -> String {
    classes.iter().fold(kind.to_string(), |label, class| {
        format!("{label}.{}", class.as_ref())
    })
}

/// One crossing or motion: where, the frame clock's counter, and the
/// widgets under the pointer from the picked one up to the window.
fn motion_line(event: &str, x: f64, y: f64, frame: Option<i64>, path: &[String]) -> String {
    let frame = frame.map_or_else(|| "none".to_string(), |f| f.to_string());
    let path = if path.is_empty() {
        "nothing".to_string()
    } else {
        path.join(" < ")
    };
    format!("greeter pointer {event} at={x:.0},{y:.0} frame={frame} pick={path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_motion_line_names_the_widgets_under_the_pointer() {
        let path = [
            widget_label("GtkImage", &[] as &[&str]),
            widget_label("GtkMenuButton", &["login-dialog-button", "a11y-button"]),
        ];
        assert_eq!(
            motion_line("motion", 1188.0, 662.4, Some(42), &path),
            "greeter pointer motion at=1188,662 frame=42 \
             pick=GtkImage < GtkMenuButton.login-dialog-button.a11y-button"
        );
        assert_eq!(
            motion_line("enter", 0.0, 0.0, None, &[]),
            "greeter pointer enter at=0,0 frame=none pick=nothing"
        );
    }
}
