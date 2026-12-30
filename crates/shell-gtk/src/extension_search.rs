//! Extensions' results in the overview's search (`add-search-provider`,
//! docs/extensions.md "Answering searches", #1911).
//!
//! The query goes to [`Host::search`], which sends an extension only the
//! words after the prefix its manifest declares, and only once that prefix
//! is typed. This draws one section per extension asked, named after it,
//! and drops the section when the extension stops.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use tuna_extension::protocol::SearchResult;

use crate::extensions::{Host, SearchUpdate, NOTICE_ICON};
use crate::search_nav::Selection;
use crate::search_status::SearchStatus;

pub struct ExtensionSearch {
    host: Rc<Host>,
    /// The overview's provider sections, shared with the D-Bus providers.
    parent: gtk::Box,
    selection: Rc<Selection>,
    status: SearchStatus,
    close_overview: Rc<dyn Fn()>,
    /// The extensions asked for this query, with their sections.
    sections: RefCell<Vec<(String, gtk::Box)>>,
}

impl ExtensionSearch {
    pub fn new(
        host: Rc<Host>,
        parent: gtk::Box,
        selection: Rc<Selection>,
        status: SearchStatus,
        close_overview: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        let me = Rc::new(Self {
            host,
            parent,
            selection,
            status,
            close_overview,
            sections: RefCell::new(Vec::new()),
        });
        let weak = Rc::downgrade(&me);
        me.host.set_search_sink(move |update| {
            let Some(me) = weak.upgrade() else { return };
            match update {
                SearchUpdate::Results { extension, results } => me.fill(extension, results),
                SearchUpdate::Gone { extension } => me.remove(extension),
            }
        });
        me
    }

    /// The query changed (`""` when the search is over): drop the old
    /// sections and ask the extensions it addresses.
    pub fn query(&self, query: &str) {
        for (_, section) in self.sections.take() {
            if section.parent().as_ref() == Some(self.parent.upcast_ref()) {
                self.parent.remove(&section);
            }
        }
        // A dropped row must not stay Enter's target.
        self.selection.refresh();
        let asked = self.host.search(query);
        let sections = asked
            .into_iter()
            .map(|(id, name)| {
                let section = section(&name, &self.host.icon(&id));
                self.parent.append(&section);
                (id, section)
            })
            .collect();
        self.sections.replace(sections);
    }

    fn section(&self, extension: &str) -> Option<gtk::Box> {
        self.sections
            .borrow()
            .iter()
            .find(|(id, _)| id == extension)
            .map(|(_, section)| section.clone())
    }

    fn fill(&self, extension: &str, results: &[SearchResult]) {
        let Some(section) = self.section(extension).filter(|_| !results.is_empty()) else {
            return;
        };
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 4);
        for result in results {
            let icon = if result.icon.is_empty() {
                NOTICE_ICON
            } else {
                &result.icon
            };
            let subtitle = (!result.subtitle.is_empty()).then_some(result.subtitle.as_str());
            let button = crate::overview::result_row(
                &gtk::Image::from_icon_name(icon),
                &result.label,
                subtitle,
            );
            let (host, close) = (Rc::downgrade(&self.host), self.close_overview.clone());
            let (extension, id) = (extension.to_owned(), result.id.clone());
            button.connect_clicked(move |_| {
                if let Some(host) = host.upgrade() {
                    host.activate_search_result(&extension, &id);
                }
                close();
            });
            rows.append(&button);
        }
        section.append(&rows);
        section.set_visible(true);
        self.parent.set_visible(true);
        self.status.update();
        self.selection.refresh();
    }

    /// The extension stopped: its rows go at once.
    fn remove(&self, extension: &str) {
        let Some(section) = self.section(extension) else {
            return;
        };
        self.sections.borrow_mut().retain(|(id, _)| id != extension);
        self.parent.remove(&section);
        self.status.update();
        self.selection.refresh();
    }
}

/// An empty, hidden section headed by the extension's icon and name: rows are
/// always attributed to who sent them.
fn section(name: &str, icon: &str) -> gtk::Box {
    let section = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    section.add_css_class("provider-section");
    section.set_visible(false);
    let source = gtk::Box::new(gtk::Orientation::Vertical, 6);
    source.add_css_class("provider-app");
    source.set_valign(gtk::Align::Start);
    let icon = gtk::Image::from_icon_name(icon);
    icon.set_pixel_size(48);
    source.append(&icon);
    let label = gtk::Label::new(Some(name));
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(16);
    source.append(&label);
    section.append(&source);
    section
}
