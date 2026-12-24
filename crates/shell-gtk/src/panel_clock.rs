//! The top bar clock's text for screen readers (P-A11Y-06).
//!
//! The clock is named "Date and Time" and its text is the accessible
//! description, which a reader speaks after the name when the keyboard
//! reaches the clock.

use gtk::prelude::*;
use gtk4 as gtk;

/// Describe the clock's menu button by the clock's `text`.
///
/// The keyboard rests on the toggle inside the button. GTK answers for that
/// toggle with the button's own name and description
/// (`gtk_at_context_is_nested_button`), so only the button is described.
pub fn describe(button: &gtk::MenuButton, text: &str) {
    button.update_property(&[gtk::accessible::Property::Description(text)]);
}
