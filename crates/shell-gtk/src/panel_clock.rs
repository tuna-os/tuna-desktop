//! The top bar clock's text for screen readers (P-A11Y-06).
//!
//! The clock is named "Date and Time" and its text is the accessible
//! description, which a reader speaks after the name and role when the
//! keyboard reaches the clock.

use gtk::prelude::*;
use gtk4 as gtk;

/// Describe the clock's menu button, and the toggle inside it that takes
/// the keyboard, by the clock's `text`.
///
/// GTK answers for the toggle with the button's own name and description
/// (`gtk_at_context_is_nested_button`), so the button comes first. The
/// toggle's change signal is what refreshes a reader's cached copy.
/// A focused toggle is left alone: Orca speaks a changed description of the
/// focused control and of its ancestors, so the button's change is already
/// heard there, and the toggle's would say the same time again.
pub fn describe(button: &gtk::MenuButton, text: &str) {
    let description = [gtk::accessible::Property::Description(text)];
    button.update_property(&description);
    if let Some(toggle) = button.first_child().filter(|toggle| !toggle.has_focus()) {
        toggle.update_property(&description);
    }
}
