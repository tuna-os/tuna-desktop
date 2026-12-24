//! GNOME's `ParentalControlsShield` (authPrompt.js 51): what the lock
//! screen's prompt shows in place of its input well (the entry, or the list
//! or web login standing in for it, and the messages) while a parent's
//! session limit is reached.

use gtk4 as gtk;
use gtk4::prelude::*;

const TITLE: &str = "Screen Time Limit Reached";
const DESCRIPTION: &str =
    "Daily limit for screen time on this device has been reached. Resume tomorrow.";
const IGNORE: &str = "Ignore";

/// One monitor's shield and the input well it stands in for: one of the two
/// is on screen.
pub struct Shield {
    /// Takes the focus itself, so that a password typed blindly presses
    /// nothing: Ignore is one Tab further.
    root: gtk::Box,
    well: gtk::Box,
}

impl Shield {
    /// `ignore` runs when the button is pressed.
    pub fn new(well: &gtk::Box, ignore: impl Fn() + 'static) -> Self {
        let title = gtk::Label::new(Some(TITLE));
        title.add_css_class("parental-controls-shield-title");
        let description = gtk::Label::new(Some(DESCRIPTION));
        description.add_css_class("parental-controls-shield-description");
        description.set_wrap(true);
        description.set_justify(gtk::Justification::Center);
        let button = gtk::Button::with_label(IGNORE);
        button.add_css_class("parental-controls-shield-button");
        button.set_halign(gtk::Align::Center);
        button.set_focus_on_click(false);
        button.connect_clicked(move |_| ignore());
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .accessible_role(gtk::AccessibleRole::Group)
            .focusable(true)
            .visible(false)
            .build();
        root.add_css_class("parental-controls-shield");
        root.update_property(&[
            gtk::accessible::Property::Label(TITLE),
            gtk::accessible::Property::Description(DESCRIPTION),
        ]);
        root.append(&title);
        root.append(&description);
        root.append(&button);
        Self {
            root,
            well: well.clone(),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    /// The shield's own state, also while its page of the curtain is hidden
    /// (`is_visible` asks the ancestors too).
    pub fn is_shown(&self) -> bool {
        self.root.get_visible()
    }

    /// Swap the well and the shield. The focus is dropped from the one that
    /// goes first: GTK would otherwise pass it on, to Ignore for one.
    pub fn set_shown(&self, shown: bool) {
        if self.is_shown() == shown {
            return;
        }
        let gone = if shown { &self.well } else { &self.root };
        if let Some(root) = gone.root() {
            let inside = |focus: gtk::Widget| focus == *gone || focus.is_ancestor(gone);
            if root.focus().is_some_and(inside) {
                root.set_focus(gtk::Widget::NONE);
            }
        }
        self.well.set_visible(!shown);
        self.root.set_visible(shown);
    }

    /// Whether the focus is on Ignore.
    fn ignore_focused(&self) -> bool {
        self.root
            .root()
            .and_then(|root| root.focus())
            .is_some_and(|focus| focus.is_ancestor(&self.root))
    }

    /// Whether Return has no control to press: the focus is on the shield
    /// itself, or nowhere.
    pub fn stops_return(&self) -> bool {
        self.is_shown()
            && self.root.root().is_some_and(|window| {
                window
                    .focus()
                    .is_none_or(|focus| focus == *self.root.upcast_ref::<gtk::Widget>())
            })
    }

    /// Give the shield the keyboard focus; Ignore keeps it if it has it.
    pub fn focus(&self) {
        if !self.ignore_focused() {
            self.root.grab_focus();
        }
    }
}
