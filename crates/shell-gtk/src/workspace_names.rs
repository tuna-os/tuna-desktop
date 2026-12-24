//! Workspace names from GNOME's `org.gnome.desktop.wm.preferences
//! workspace-names` (#2006), by position as mutter reads them: the first
//! entry names the first workspace. A name stays with its position when
//! dynamic workspaces are compacted. It creates or keeps a workspace only in
//! scroll mode with `org.tuna.shell.strip keep-named-workspaces` on, which
//! the compositor applies (`WindowManager::set_kept_workspaces`).
//!
//! In scroll mode (`layout-mode`) the panel shows the active workspace's
//! name after Activities, as PaperWM does. GNOME's panel shows none, so the
//! label is hidden in every other layout. `org.tuna.shell.strip
//! workspace-colors` puts a swatch of the name's colour before it, and its
//! `workspace-backgrounds` gives the active workspace a desktop picture of
//! its own, which `background_settings` publishes instead of GNOME's. Its
//! `workspace-directories` gives it a directory, where the shell starts
//! programs (`tuna_shell_host::apps::set_launch_directory`).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::background_settings::local_picture_uri;
use crate::layout_mode;

const SCHEMA: &str = "org.gnome.desktop.wm.preferences";
const KEY: &str = "workspace-names";
/// The panel label's CSS class, which also tells extension placement that
/// the label is no panel item of its own.
pub const LABEL_CLASS: &str = "workspace-name";
const MAX_WIDTH_CHARS: i32 = 20;
/// In `org.tuna.shell.strip`: workspace name to `#rrggbb`.
const COLORS_KEY: &str = "workspace-colors";
/// In `org.tuna.shell.strip`: workspace name to a picture's `file://` URI.
const BACKGROUNDS_KEY: &str = "workspace-backgrounds";
/// In `org.tuna.shell.strip`: workspace name to a directory's absolute path.
const DIRECTORIES_KEY: &str = "workspace-directories";
/// The swatch's CSS class, which tells extension placement the same.
pub const SWATCH_CLASS: &str = "workspace-swatch";
const SWATCH_SIZE: i32 = 10;

/// Red, green and blue, each 0 to 1.
pub type Rgb = [f64; 3];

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

/// `color` when it is exactly `#rrggbb`.
fn parse_color(color: &str) -> Option<Rgb> {
    let hex = color.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| crate::logic::hex_rgb(color))
}

/// The value `map` lists for the workspace `name`. Names compare without
/// surrounding spaces and are case-sensitive, as in `open-on-workspace`.
fn listed<'a>(map: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    map.iter()
        .find(|(listed, _)| listed.trim() == name.trim())
        .map(|(_, value)| value.as_str())
}

/// The valid colour `colors` gives the workspace `name`.
fn color_of(colors: &BTreeMap<String, String>, name: &str) -> Option<Rgb> {
    listed(colors, name).and_then(parse_color)
}

/// The canonical URI of the local picture `backgrounds` gives the workspace
/// `name`.
fn background_of(backgrounds: &BTreeMap<String, String>, name: &str) -> Option<String> {
    listed(backgrounds, name)
        .map(local_picture_uri)
        .filter(|uri| !uri.is_empty())
}

/// The absolute path `directories` gives the workspace `name`. Nothing is
/// expanded, and whether it exists counts only when a program starts.
fn directory_of(directories: &BTreeMap<String, String>, name: &str) -> Option<PathBuf> {
    listed(directories, name)
        .map(PathBuf::from)
        .filter(|directory| directory.is_absolute())
}

/// The names setting; `None` when the schema or key is not installed.
pub fn settings() -> Option<gio::Settings> {
    crate::settings(SCHEMA).filter(|settings| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(KEY))
    })
}

/// The `a{ss}` setting `key`; empty without it.
fn string_map(settings: Option<&gio::Settings>, key: &str) -> BTreeMap<String, String> {
    settings
        .and_then(|settings| settings.value(key).get())
        .unwrap_or_default()
}

type Show = Box<dyn Fn(Option<&str>, Option<Rgb>)>;
type DirectoryChanged = Rc<dyn Fn(Option<&Path>)>;

/// The names, their colours, backgrounds and directories and the active
/// position, shown again whenever any of them or the layout changes.
pub struct WorkspaceNames {
    names: Option<gio::Settings>,
    layout: Option<gio::Settings>,
    /// `org.tuna.shell.strip`, only when it has `workspace-colors`.
    colors: Option<gio::Settings>,
    /// `org.tuna.shell.strip`, only when it has `workspace-backgrounds`.
    backgrounds: Option<gio::Settings>,
    /// `org.tuna.shell.strip`, only when it has `workspace-directories`.
    directories: Option<gio::Settings>,
    active: Cell<Option<usize>>,
    show: Show,
    /// The active workspace's own picture, in scroll mode.
    background: RefCell<Option<String>>,
    background_changed: RefCell<Option<Rc<dyn Fn()>>>,
    /// The active workspace's directory, in scroll mode.
    directory: RefCell<Option<PathBuf>>,
    directory_changed: RefCell<Option<DirectoryChanged>>,
}

impl WorkspaceNames {
    /// Follow `names`, `layout` and the colours, backgrounds and directories
    /// in `strip`, handing `show` the panel's text (`None`: hidden) and its
    /// colour (`None`: no swatch) now and after each change. An older `strip`
    /// schema may lack any of the three keys.
    pub fn new(
        names: Option<gio::Settings>,
        layout: Option<gio::Settings>,
        strip: Option<gio::Settings>,
        show: impl Fn(Option<&str>, Option<Rgb>) + 'static,
    ) -> Rc<Self> {
        let strip_with = |key: &str| {
            strip.clone().filter(|settings| {
                settings
                    .settings_schema()
                    .is_some_and(|schema| schema.has_key(key))
            })
        };
        let this = Rc::new(Self {
            names,
            layout,
            colors: strip_with(COLORS_KEY),
            backgrounds: strip_with(BACKGROUNDS_KEY),
            directories: strip_with(DIRECTORIES_KEY),
            active: Cell::new(None),
            show: Box::new(show),
            background: RefCell::new(None),
            background_changed: RefCell::new(None),
            directory: RefCell::new(None),
            directory_changed: RefCell::new(None),
        });
        for (settings, key) in [
            (&this.names, KEY),
            (&this.layout, layout_mode::KEY),
            (&this.colors, COLORS_KEY),
            (&this.backgrounds, BACKGROUNDS_KEY),
            (&this.directories, DIRECTORIES_KEY),
        ] {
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

    /// Reads every key each time, even while hidden: GSettings reports a
    /// key's changes only once it was read with a handler connected.
    fn refresh(&self) {
        let names = self.names();
        let scrolling = self.layout.as_ref().is_some_and(layout_mode::scrolling);
        let colors = string_map(self.colors.as_ref(), COLORS_KEY);
        let backgrounds = string_map(self.backgrounds.as_ref(), BACKGROUNDS_KEY);
        let directories = string_map(self.directories.as_ref(), DIRECTORIES_KEY);
        let text = panel_text(scrolling, &names, self.active.get());
        (self.show)(text, text.and_then(|name| color_of(&colors, name)));
        let background = text.and_then(|name| background_of(&backgrounds, name));
        if self.background.replace(background.clone()) != background {
            // Out of the cell first: `changed` may read this again.
            let changed = self.background_changed.borrow().clone();
            if let Some(changed) = changed {
                changed();
            }
        }
        let directory = text.and_then(|name| directory_of(&directories, name));
        if self.directory.replace(directory.clone()) != directory {
            let changed = self.directory_changed.borrow().clone();
            if let Some(changed) = changed {
                changed(directory.as_deref());
            }
        }
    }

    /// The canonical `file://` URI of the active workspace's own picture;
    /// `None` shows GNOME's.
    pub fn background(&self) -> Option<String> {
        self.background.borrow().clone()
    }

    /// Run `changed` whenever [`background`](Self::background) changes, and
    /// not when a switch leaves it the same. [`set_active`](Self::set_active)
    /// can call it while the shell state is borrowed, so it must not borrow
    /// that.
    pub fn connect_background_changed(&self, changed: impl Fn() + 'static) {
        *self.background_changed.borrow_mut() = Some(Rc::new(changed));
    }

    /// Hand `changed` the active workspace's directory (`None`: it has none)
    /// now and whenever it changes. [`set_active`](Self::set_active) can call
    /// it while the shell state is borrowed, so it must not borrow that.
    pub fn connect_directory(&self, changed: impl Fn(Option<&Path>) + 'static) {
        let directory = self.directory.borrow().clone();
        changed(directory.as_deref());
        *self.directory_changed.borrow_mut() = Some(Rc::new(changed));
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

/// The colour mark before the name. It is decorative: the label carries the
/// name.
pub struct Swatch {
    area: gtk::DrawingArea,
    color: Rc<Cell<Option<Rgb>>>,
}

impl Swatch {
    /// The hidden swatch.
    pub fn new() -> Self {
        let color = Rc::new(Cell::new(None::<Rgb>));
        let area = gtk::DrawingArea::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .content_width(SWATCH_SIZE)
            .content_height(SWATCH_SIZE)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        area.add_css_class(SWATCH_CLASS);
        {
            let color = color.clone();
            area.set_draw_func(move |_, cr, w, h| {
                if let Some([r, g, b]) = color.get() {
                    let (w, h) = (f64::from(w), f64::from(h));
                    cr.arc(w / 2.0, h / 2.0, w.min(h) / 2.0, 0.0, std::f64::consts::TAU);
                    cr.set_source_rgb(r, g, b);
                    let _ = cr.fill();
                }
            });
        }
        Self { area, color }
    }

    pub fn widget(&self) -> &gtk::DrawingArea {
        &self.area
    }

    /// Show `color`, or hide the swatch.
    pub fn set(&self, color: Option<Rgb>) {
        if self.color.replace(color) != color {
            self.area.queue_draw();
            self.area.set_visible(color.is_some());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::{dispatch_until, SettingsFixture};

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
            WorkspaceNames::new(
                Some(names.clone()),
                Some(layout.clone()),
                None,
                move |text, _| {
                    *shown.borrow_mut() = text.map(str::to_owned);
                },
            )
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
            WorkspaceNames::new(None, None, None, move |text, color| {
                shown.set(text.is_some() || color.is_some())
            })
        };
        ui.set_active(Some(0));
        assert!(!shown.get());
        assert!(ui.names().is_empty());
    }

    const SHELL_XML: &str =
        include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
    const BLUE: Rgb = [0.0, 0.0, 1.0];
    const RED: Rgb = [1.0, 0.0, 0.0];

    fn map(colors: &[(&str, &str)]) -> BTreeMap<String, String> {
        colors
            .iter()
            .map(|(name, color)| (name.to_string(), color.to_string()))
            .collect()
    }

    #[test]
    fn workspace_color_is_exactly_rrggbb() {
        assert_eq!(parse_color("#0000ff"), Some(BLUE));
        assert_eq!(parse_color("#FF0000"), Some(RED));
        for invalid in [
            "",
            "#",
            "0000ff",
            "#00f",
            "#0000ff00",
            " #0000ff",
            "#0000ff ",
            "##0000ff",
            "#+1+1+1",
            "#00000g",
            "#0000é",
            "blue",
            "rgb(0,0,255)",
            "#0000ff;}",
        ] {
            assert_eq!(parse_color(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn workspace_color_goes_by_trimmed_case_sensitive_name() {
        let colors = map(&[(" Mail ", "#0000ff"), ("Code", "#ff0000"), ("Chat", "red")]);
        assert_eq!(color_of(&colors, "Mail"), Some(BLUE));
        assert_eq!(color_of(&colors, "\tCode "), Some(RED));
        assert_eq!(color_of(&colors, "mail"), None, "another case");
        assert_eq!(color_of(&colors, "Chat"), None, "not a colour");
        assert_eq!(color_of(&colors, "Music"), None, "not listed");
        assert_eq!(color_of(&map(&[]), "Mail"), None);
    }

    /// The live names, layout and strip settings, and what the panel shows.
    struct Panel {
        ui: Rc<WorkspaceNames>,
        names: gio::Settings,
        layout: gio::Settings,
        strip: gio::Settings,
        shown: Rc<RefCell<(Option<String>, Option<Rgb>)>>,
        _fixtures: [SettingsFixture; 2],
    }

    /// The first of 'Mail' and an unnamed workspace, in scroll mode.
    fn panel(shell_xml: &str) -> Panel {
        let names_fixture = SettingsFixture::new(NAMES_XML);
        let shell_fixture = SettingsFixture::new(shell_xml);
        let names = names_fixture.settings(SCHEMA);
        let layout = shell_fixture.settings("org.tuna.shell.wm");
        let strip = shell_fixture.settings("org.tuna.shell.strip");
        names.set_strv(KEY, ["Mail", ""]).unwrap();
        layout.set_string(layout_mode::KEY, "scrolling").unwrap();
        let shown = Rc::new(RefCell::new((None, None)));
        let ui = {
            let shown = shown.clone();
            WorkspaceNames::new(
                Some(names.clone()),
                Some(layout.clone()),
                Some(strip.clone()),
                move |text, color| *shown.borrow_mut() = (text.map(str::to_owned), color),
            )
        };
        ui.set_active(Some(0));
        Panel {
            ui,
            names,
            layout,
            strip,
            shown,
            _fixtures: [names_fixture, shell_fixture],
        }
    }

    #[test]
    fn workspace_color_follows_its_key_the_names_the_layout_and_the_switch() {
        let _guard = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let panel = panel(SHELL_XML);
        let shows = |text: Option<&str>, color: Option<Rgb>| {
            dispatch_until(&context, || {
                *panel.shown.borrow() == (text.map(str::to_owned), color)
            });
        };
        let set = |colors: &[(&str, &str)]| {
            panel
                .strip
                .set_value(COLORS_KEY, &map(colors).to_variant())
                .unwrap();
        };
        shows(Some("Mail"), None);
        set(&[("Mail", "#0000ff"), ("Code", "#ff0000"), ("", "#ff0000")]);
        shows(Some("Mail"), Some(BLUE));
        panel.ui.set_active(Some(1));
        shows(None, None);
        panel.names.set_strv(KEY, ["Mail", "Code"]).unwrap();
        shows(Some("Code"), Some(RED));
        panel
            .layout
            .set_string(layout_mode::KEY, "windowed")
            .unwrap();
        shows(None, None);
        // Changed while hidden: it counts once the name shows again.
        set(&[("Code", "#0000ff")]);
        panel
            .layout
            .set_string(layout_mode::KEY, "scrolling")
            .unwrap();
        shows(Some("Code"), Some(BLUE));
        set(&[("Code", "blue")]);
        shows(Some("Code"), None);
        set(&[("Code", "#ff0000")]);
        shows(Some("Code"), Some(RED));
        panel.strip.reset(COLORS_KEY);
        shows(Some("Code"), None);
    }

    #[test]
    fn workspace_name_shows_without_a_color_key_in_the_schema() {
        let _guard = crate::test_dispatch_guard();
        let (before, rest) = SHELL_XML
            .split_once("<key name=\"workspace-colors\"")
            .unwrap();
        let (_, after) = rest.split_once("</key>").unwrap();
        let panel = panel(&format!("{before}{after}"));
        assert!(panel.ui.colors.is_none());
        assert_eq!(*panel.shown.borrow(), (Some("Mail".to_owned()), None));
    }

    #[test]
    fn workspace_background_goes_by_trimmed_name_and_takes_local_files_only() {
        let backgrounds = map(&[
            (" Mail ", "file:///pics/a b.png"),
            ("Code", "file:///pics/100%25.png"),
            ("", "file:///pics/unnamed.png"),
        ]);
        let of = |name| background_of(&backgrounds, name);
        assert_eq!(of("Mail").as_deref(), Some("file:///pics/a%20b.png"));
        assert_eq!(of("\tCode ").as_deref(), Some("file:///pics/100%25.png"));
        assert_eq!(of("mail"), None, "another case");
        assert_eq!(of("Music"), None, "not listed");
        for invalid in [
            "",
            "/pics/a.png",
            "~/a.png",
            "file:a.png",
            "https://example.com/a.png",
            "resource:///org/gnome/a.png",
        ] {
            let listed = map(&[("Mail", invalid)]);
            assert_eq!(background_of(&listed, "Mail"), None, "{invalid:?}");
        }
    }

    #[test]
    fn workspace_background_follows_its_key_the_names_the_layout_and_the_switch() {
        const MAIL: &str = "file:///pics/mail.png";
        const CODE: &str = "file:///pics/code.png";
        let _guard = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let panel = panel(SHELL_XML);
        // What each change reported, read back as the publisher does.
        let reported = Rc::new(RefCell::new(Vec::new()));
        {
            let (ui, reported) = (Rc::downgrade(&panel.ui), reported.clone());
            panel.ui.connect_background_changed(move || {
                let background = ui.upgrade().unwrap().background();
                reported.borrow_mut().push(background);
            });
        }
        // Exactly one report, of `want`, since the last call.
        let reports = |want: Option<&str>| {
            dispatch_until(&context, || !reported.borrow().is_empty());
            assert_eq!(reported.take(), [want.map(str::to_owned)]);
            assert_eq!(panel.ui.background().as_deref(), want);
        };
        let set = |backgrounds: &[(&str, &str)]| {
            panel
                .strip
                .set_value(BACKGROUNDS_KEY, &map(backgrounds).to_variant())
                .unwrap();
        };
        assert_eq!(panel.ui.background(), None, "empty by default");
        set(&[("Mail", MAIL), ("Code", CODE), ("Chat", CODE), ("", CODE)]);
        reports(Some(MAIL));
        panel.ui.set_active(Some(1));
        reports(None);
        panel.names.set_strv(KEY, ["Mail", "Code", "Chat"]).unwrap();
        reports(Some(CODE));
        // The same picture, or none, on both sides of a switch: no report.
        panel.ui.set_active(Some(2));
        assert_eq!(panel.ui.background().as_deref(), Some(CODE));
        assert!(reported.borrow().is_empty());
        panel
            .layout
            .set_string(layout_mode::KEY, "windowed")
            .unwrap();
        reports(None);
        panel.ui.set_active(Some(0));
        assert!(reported.borrow().is_empty());
        panel
            .layout
            .set_string(layout_mode::KEY, "scrolling")
            .unwrap();
        reports(Some(MAIL));
        set(&[("Mail", "https://example.com/mail.png")]);
        reports(None);
        set(&[("Mail", CODE)]);
        reports(Some(CODE));
        panel.strip.reset(BACKGROUNDS_KEY);
        reports(None);
    }

    #[test]
    fn workspace_color_shows_without_a_background_key_in_the_schema() {
        let _guard = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let (before, rest) = SHELL_XML
            .split_once("<key name=\"workspace-backgrounds\"")
            .unwrap();
        let (_, after) = rest.split_once("</key>").unwrap();
        let panel = panel(&format!("{before}{after}"));
        assert!(panel.ui.backgrounds.is_none());
        let colors = map(&[("Mail", "#0000ff")]).to_variant();
        panel.strip.set_value(COLORS_KEY, &colors).unwrap();
        dispatch_until(&context, || {
            *panel.shown.borrow() == (Some("Mail".to_owned()), Some(BLUE))
        });
        assert_eq!(panel.ui.background(), None);
    }

    #[test]
    fn workspace_directory_goes_by_trimmed_name_and_takes_absolute_paths_only() {
        let directories = map(&[
            (" Mail ", "/home/me/a b"),
            ("Code", "/home/me/$SRC/~"),
            ("", "/unnamed"),
        ]);
        let of = |name| directory_of(&directories, name);
        assert_eq!(of("Mail"), Some("/home/me/a b".into()));
        assert_eq!(of("\tCode "), Some("/home/me/$SRC/~".into()), "as written");
        assert_eq!(of("mail"), None, "another case");
        assert_eq!(of("Music"), None, "not listed");
        for invalid in [
            "",
            " /home/me",
            "src",
            "./src",
            "~/src",
            "$HOME/src",
            "file:///home/me",
        ] {
            let listed = map(&[("Mail", invalid)]);
            assert_eq!(directory_of(&listed, "Mail"), None, "{invalid:?}");
        }
    }

    #[test]
    fn workspace_directory_follows_its_key_the_names_the_layout_and_the_switch() {
        const MAIL: &str = "/work/mail";
        const CODE: &str = "/work/code";
        let _guard = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let panel = panel(SHELL_XML);
        let set = |directories: &[(&str, &str)]| {
            panel
                .strip
                .set_value(DIRECTORIES_KEY, &map(directories).to_variant())
                .unwrap();
        };
        let reported = Rc::new(RefCell::new(Vec::new()));
        let connect = || {
            let reported = reported.clone();
            panel.ui.connect_directory(move |directory| {
                reported.borrow_mut().push(directory.map(Path::to_owned));
            });
        };
        // Exactly one report, of `want`, since the last call.
        let reports = |want: Option<&str>| {
            dispatch_until(&context, || !reported.borrow().is_empty());
            assert_eq!(reported.take(), [want.map(PathBuf::from)]);
        };
        connect();
        reports(None);
        set(&[("Mail", MAIL), ("Code", CODE), ("Chat", CODE), ("", CODE)]);
        reports(Some(MAIL));
        // Connecting reports the directory there is already, as at start-up.
        connect();
        reports(Some(MAIL));
        panel.ui.set_active(Some(1));
        reports(None);
        panel.names.set_strv(KEY, ["Mail", "Code", "Chat"]).unwrap();
        reports(Some(CODE));
        // The same directory on both sides of a switch: no report.
        panel.ui.set_active(Some(2));
        assert!(reported.borrow().is_empty());
        panel
            .layout
            .set_string(layout_mode::KEY, "windowed")
            .unwrap();
        reports(None);
        panel.ui.set_active(Some(0));
        assert!(reported.borrow().is_empty());
        panel
            .layout
            .set_string(layout_mode::KEY, "scrolling")
            .unwrap();
        reports(Some(MAIL));
        set(&[("Mail", "~/mail")]);
        reports(None);
        set(&[("Mail", CODE)]);
        reports(Some(CODE));
        panel.strip.reset(DIRECTORIES_KEY);
        reports(None);
    }

    #[test]
    fn workspace_color_and_background_show_without_a_directory_key_in_the_schema() {
        const MAIL: &str = "file:///pics/mail.png";
        let _guard = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let (before, rest) = SHELL_XML
            .split_once("<key name=\"workspace-directories\"")
            .unwrap();
        let (_, after) = rest.split_once("</key>").unwrap();
        let panel = panel(&format!("{before}{after}"));
        assert!(panel.ui.directories.is_none());
        let colors = map(&[("Mail", "#0000ff")]).to_variant();
        panel.strip.set_value(COLORS_KEY, &colors).unwrap();
        let backgrounds = map(&[("Mail", MAIL)]).to_variant();
        panel
            .strip
            .set_value(BACKGROUNDS_KEY, &backgrounds)
            .unwrap();
        dispatch_until(&context, || {
            *panel.shown.borrow() == (Some("Mail".to_owned()), Some(BLUE))
                && panel.ui.background().as_deref() == Some(MAIL)
        });
        panel
            .ui
            .connect_directory(|directory| assert_eq!(directory, None));
    }
}
