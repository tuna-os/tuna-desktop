//! Workspace names from GNOME's `org.gnome.desktop.wm.preferences
//! workspace-names` (#2006), by position as mutter reads them: the first
//! entry names the first workspace. A name stays with its position when
//! dynamic workspaces are compacted. It creates or keeps a workspace only in
//! scroll mode with `org.tuna.shell.strip keep-named-workspaces` on, which
//! the compositor applies (`WindowManager::set_kept_workspaces`).
//!
//! In scroll mode (`layout-mode`) the panel shows the active workspace's
//! name after Activities, as PaperWM does. GNOME's panel shows none, so the
//! label is hidden in every other layout.

use std::cell::Cell;
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::layout_mode;

const SCHEMA: &str = "org.gnome.desktop.wm.preferences";
const KEY: &str = "workspace-names";
/// The panel label's CSS class, which also tells extension placement that
/// the label is no panel item of its own.
pub const LABEL_CLASS: &str = "workspace-name";
const MAX_WIDTH_CHARS: i32 = 20;

/// The name of the workspace at `position`; `None` when its entry is
/// missing or blank.
pub fn name_at(names: &[String], position: usize) -> Option<&str> {
    names
        .get(position)
        .map(String::as_str)
        .filter(|name| !name.trim().is_empty())
}

/// The panel's text: the active workspace's name, in scroll mode only.
pub fn panel_text(scrolling: bool, names: &[String], active: Option<usize>) -> Option<&str> {
    active
        .filter(|_| scrolling)
        .and_then(|position| name_at(names, position))
}

/// The names setting; `None` when the schema or key is not installed.
pub fn settings() -> Option<gio::Settings> {
    crate::settings(SCHEMA).filter(|settings| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(KEY))
    })
}

type Show = Box<dyn Fn(Option<&str>)>;

/// The names and the active position, shown again whenever either or the
/// layout changes.
pub struct WorkspaceNames {
    names: Option<gio::Settings>,
    layout: Option<gio::Settings>,
    active: Cell<Option<usize>>,
    show: Show,
}

impl WorkspaceNames {
    /// Follow `names` and `layout`, handing `show` the panel's text (`None`:
    /// hidden) now and after each change.
    pub fn new(
        names: Option<gio::Settings>,
        layout: Option<gio::Settings>,
        show: impl Fn(Option<&str>) + 'static,
    ) -> Rc<Self> {
        let this = Rc::new(Self {
            names,
            layout,
            active: Cell::new(None),
            show: Box::new(show),
        });
        for (settings, key) in [(&this.names, KEY), (&this.layout, layout_mode::KEY)] {
            if let Some(settings) = settings {
                let weak = Rc::downgrade(&this);
                settings.connect_changed(Some(key), move |_, _| {
                    if let Some(this) = weak.upgrade() {
                        this.refresh();
                    }
                });
            }
        }
        this.refresh();
        this
    }

    /// Reads both keys every time, even while hidden: GSettings reports a
    /// key's changes only once it was read with a handler connected.
    fn refresh(&self) {
        let names = self.names();
        let scrolling = self.layout.as_ref().is_some_and(layout_mode::scrolling);
        (self.show)(panel_text(scrolling, &names, self.active.get()));
    }

    /// The names by position; empty without the setting.
    pub fn names(&self) -> Vec<String> {
        self.names.as_ref().map_or_else(Vec::new, |settings| {
            settings.strv(KEY).iter().map(ToString::to_string).collect()
        })
    }

    /// The active workspace moved to `position` (`None`: not known).
    pub fn set_active(&self, position: Option<usize>) {
        if self.active.replace(position) != position {
            self.refresh();
        }
    }

    /// Run `changed` after the names change.
    pub fn connect_names_changed(&self, changed: impl Fn() + 'static) {
        if let Some(names) = &self.names {
            names.connect_changed(Some(KEY), move |_, _| changed());
        }
    }
}

/// The hidden panel label.
pub fn label() -> gtk::Label {
    let label = gtk::Label::new(None);
    label.add_css_class(LABEL_CLASS);
    label.set_single_line_mode(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(MAX_WIDTH_CHARS);
    label.set_visible(false);
    label
}

/// Show `text` (plain, never markup) on `label`, or hide it.
pub fn show(label: &gtk::Label, text: Option<&str>) {
    let name = text.unwrap_or_default();
    label.set_text(name);
    label.update_property(&[gtk::accessible::Property::Label(name)]);
    label.set_visible(text.is_some());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::{dispatch_until, SettingsFixture};
    use std::cell::RefCell;

    const NAMES_XML: &str = r#"<schemalist>
  <schema id="org.gnome.desktop.wm.preferences" path="/org/gnome/desktop/wm/preferences/">
    <key name="workspace-names" type="as"><default>[]</default></key>
  </schema>
</schemalist>"#;

    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn workspace_names_go_by_position_and_blank_means_unnamed() {
        let names = list(&["Mail", "", " \t", "Code <b>"]);
        assert_eq!(name_at(&names, 0), Some("Mail"));
        assert_eq!(name_at(&names, 1), None);
        assert_eq!(name_at(&names, 2), None);
        assert_eq!(name_at(&names, 3), Some("Code <b>"));
        assert_eq!(name_at(&names, 4), None, "a short list");
        assert_eq!(name_at(&[], 0), None);
    }

    #[test]
    fn workspace_name_shows_in_scroll_mode_only() {
        let names = list(&["Mail", ""]);
        assert_eq!(panel_text(true, &names, Some(0)), Some("Mail"));
        assert_eq!(panel_text(false, &names, Some(0)), None, "GNOME mode");
        assert_eq!(panel_text(true, &names, Some(1)), None, "unnamed");
        assert_eq!(panel_text(true, &names, None), None, "no session");
    }

    #[test]
    fn workspace_name_follows_the_names_the_layout_and_the_switch() {
        let _guard = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let names_fixture = SettingsFixture::new(NAMES_XML);
        let layout_fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let names = names_fixture.settings(SCHEMA);
        let layout = layout_fixture.settings("org.tuna.shell.wm");
        let shown = Rc::new(RefCell::new(Some("never shown".to_owned())));
        let ui = {
            let shown = shown.clone();
            WorkspaceNames::new(Some(names.clone()), Some(layout.clone()), move |text| {
                *shown.borrow_mut() = text.map(str::to_owned);
            })
        };
        let renamed = Rc::new(Cell::new(0));
        {
            let renamed = renamed.clone();
            ui.connect_names_changed(move || renamed.set(renamed.get() + 1));
        }
        let shows = |want: Option<&str>| {
            dispatch_until(&context, || shown.borrow().as_deref() == want);
        };
        shows(None);
        ui.set_active(Some(0));
        // Set while hidden: the change still counts once it shows.
        names.set_strv(KEY, ["Mail", "Code"]).unwrap();
        dispatch_until(&context, || renamed.get() == 1);
        assert_eq!(ui.names(), ["Mail", "Code"]);
        shows(None);
        layout.set_string(layout_mode::KEY, "scrolling").unwrap();
        shows(Some("Mail"));
        ui.set_active(Some(1));
        shows(Some("Code"));
        names.set_strv(KEY, ["Mail", "Chat"]).unwrap();
        shows(Some("Chat"));
        names.set_strv(KEY, ["Mail"]).unwrap();
        shows(None);
        ui.set_active(Some(0));
        shows(Some("Mail"));
        layout.set_string(layout_mode::KEY, "windowed").unwrap();
        shows(None);
    }

    #[test]
    fn workspace_name_stays_hidden_without_its_settings() {
        let _guard = crate::test_dispatch_guard();
        let shown = Rc::new(Cell::new(true));
        let ui = {
            let shown = shown.clone();
            WorkspaceNames::new(None, None, move |text| shown.set(text.is_some()))
        };
        ui.set_active(Some(0));
        assert!(!shown.get());
        assert!(ui.names().is_empty());
    }
}
