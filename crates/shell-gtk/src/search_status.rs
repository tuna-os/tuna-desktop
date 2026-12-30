//! The line under the overview's search entry when a query finds nothing
//! (GNOME Shell's search.js `_updateStatusText`).

use std::cell::Cell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;

/// The message and what decides whether it shows. Clones share both.
#[derive(Clone)]
pub struct SearchStatus {
    label: gtk::Label,
    /// The app row, with the system action and tour tiles.
    row: gtk::Box,
    /// The provider and extension sections.
    sections: gtk::Box,
    searching: Rc<Cell<bool>>,
    /// Providers yet to answer.
    pending: Rc<Cell<usize>>,
}

impl SearchStatus {
    pub fn new(row: &gtk::Box, sections: &gtk::Box) -> Self {
        let label = gtk::Label::new(Some(&crate::i18n::tr("No results.")));
        label.add_css_class("search-status");
        label.set_visible(false);
        Self {
            label,
            row: row.clone(),
            sections: sections.clone(),
            searching: Rc::default(),
            pending: Rc::default(),
        }
    }

    pub fn widget(&self) -> &gtk::Label {
        &self.label
    }

    /// A new query, with `pending` providers asked.
    pub fn start(&self, pending: usize) {
        self.searching.set(true);
        self.pending.set(pending);
        self.update();
    }

    /// One of the providers asked has answered.
    pub fn answered(&self) {
        self.pending.set(self.pending.get().saturating_sub(1));
        self.update();
    }

    /// The results changed. A cleared search keeps what it drew while it
    /// fades out, so nothing but [`Self::start`] follows it.
    pub fn update(&self) {
        // Each widget's own flag: `is_visible` also asks its parents.
        let mut section = self.sections.first_child();
        let mut shown = false;
        while let Some(child) = section {
            shown |= child.get_visible();
            section = child.next_sibling();
        }
        self.label.set_visible(nothing_found(
            self.searching.get(),
            self.pending.get(),
            self.row.get_visible(),
            shown,
        ));
    }
}

/// Whether to say "No results.": a query is running, no provider is still
/// to answer, and neither the app row nor a provider section shows anything.
fn nothing_found(searching: bool, pending: usize, row: bool, sections: bool) -> bool {
    searching && pending == 0 && !row && !sections
}

#[cfg(test)]
mod tests {
    use super::nothing_found;

    #[test]
    fn no_results_is_said_only_once_a_query_has_found_nothing() {
        assert!(nothing_found(true, 0, false, false));
        // Apps, system actions and tour tiles.
        assert!(!nothing_found(true, 0, true, false));
        // Providers and extensions.
        assert!(!nothing_found(true, 0, false, true));
        // A provider has yet to answer.
        assert!(!nothing_found(true, 1, false, false));
        // The query was cleared.
        assert!(!nothing_found(false, 0, false, false));
    }
}
