//! What GNOME's accessibility settings ask of the shell: how it looks, the screen reader, what is
//! said without anything getting the keyboard, and the top bar's menu for all of it.

use std::cell::{Cell, OnceCell};

use adw::shell::{self, Look};
use gio::prelude::*;
use rune::*;
use tuna_shell_control::gsettings::{COLOR_FILTER_SCHEMA, settings};
use tuna_shell_host::control::ControlClient;

use crate::core::has;
use crate::notices::Notice;
use crate::panel::MenuState;
use crate::session::{Access, Cmd, Session};
use crate::words::{later, tr};

const INTERFACE: &str = "org.gnome.desktop.interface";
const A11Y: &str = "org.gnome.desktop.a11y";
const A11Y_INTERFACE: &str = "org.gnome.desktop.a11y.interface";
const APPLICATIONS: &str = "org.gnome.desktop.a11y.applications";
const KEYBOARD: &str = "org.gnome.desktop.a11y.keyboard";
const SCALE: &str = "text-scaling-factor";
/// GNOME's Large Text.
const LARGE: f64 = 1.25;

/// The menu's switches, in GNOME's order, then Tuna's own.
const SWITCHES: [(&str, &str, &str); 11] = [
    (later("High Contrast"), A11Y_INTERFACE, "high-contrast"),
    (later("Zoom"), APPLICATIONS, "screen-magnifier-enabled"),
    (later("Large Text"), INTERFACE, SCALE),
    (
        later("Screen Reader"),
        APPLICATIONS,
        "screen-reader-enabled",
    ),
    (
        later("Screen Keyboard"),
        APPLICATIONS,
        "screen-keyboard-enabled",
    ),
    (
        later("Visual Alerts"),
        "org.gnome.desktop.wm.preferences",
        "visual-bell",
    ),
    (later("Sticky Keys"), KEYBOARD, "stickykeys-enable"),
    (later("Slow Keys"), KEYBOARD, "slowkeys-enable"),
    (later("Bounce Keys"), KEYBOARD, "bouncekeys-enable"),
    (later("Mouse Keys"), KEYBOARD, "mousekeys-enable"),
    ("Color Filter", COLOR_FILTER_SCHEMA, "enabled"),
];

struct Settings {
    interface: Option<gio::Settings>,
    a11y: Option<gio::Settings>,
    /// One per [`SWITCHES`]; `None` where it isn't installed.
    switches: Vec<Option<gio::Settings>>,
}

thread_local! {
    static SETTINGS: OnceCell<Settings> = const { OnceCell::new() };
    /// What the compositor was last told about the screen reader.
    static READER: Cell<Option<bool>> = const { Cell::new(None) };
}

fn with<T>(f: impl FnOnce(&Settings) -> T) -> T {
    let open = || Settings {
        interface: settings(INTERFACE),
        a11y: settings(A11Y),
        switches: SWITCHES
            .iter()
            .map(|(_, schema, key)| settings(schema).filter(|s| has(s, key)))
            .collect(),
    };
    SETTINGS.with(|s| f(s.get_or_init(open)))
}

/// Calls `changed` whenever one of the settings does, as long as this thread runs.
pub fn watch(changed: impl Fn() + Clone + 'static) {
    with(|s| {
        let all = [&s.interface, &s.a11y].into_iter().chain(&s.switches);
        for settings in all.flatten() {
            let changed = changed.clone();
            settings.connect_changed(None, move |_, _| changed());
        }
    });
}

fn is_on(settings: &gio::Settings, key: &str) -> bool {
    match key {
        SCALE => settings.double(key) > 1.0,
        key => settings.boolean(key),
    }
}

/// Puts what the settings say into the session.
pub fn read(session: &mut Session) {
    with(|s| {
        let on = |name: &str| {
            let at = SWITCHES.iter().position(|(label, ..)| *label == name);
            let at = at.and_then(|i| Some((s.switches[i].as_ref()?, SWITCHES[i].2)));
            at.is_some_and(|(settings, key)| is_on(settings, key))
        };
        let interface = s.interface.as_ref();
        let animated = interface.filter(|s| has(s, "enable-animations"));
        session.look = Look {
            high_contrast: on("High Contrast"),
            text_scale: interface.map_or(1.0, |s| s.double(SCALE)) as f32,
            still: animated.is_some_and(|s| !s.boolean("enable-animations")),
        };
        session.access = SWITCHES
            .iter()
            .zip(&s.switches)
            .map(|((_, _, key), s)| match s {
                Some(s) if s.is_writable(key) => Access::Switch(is_on(s, key)),
                Some(s) => Access::Fixed(is_on(s, key)),
                None => Access::Missing,
            })
            .collect();
        let always = "always-show-universal-access-status";
        let always = s
            .a11y
            .as_ref()
            .is_some_and(|s| has(s, always) && s.boolean(always));
        session.access_shown = always || session.access.iter().any(|a| a.on());
    });
}

/// Flips one of the menu's switches.
pub fn flip(index: usize) {
    let written = with(|s| {
        let (settings, key) = (s.switches.get(index)?.as_ref()?, SWITCHES[index].2);
        Some(match (key, is_on(settings, key)) {
            (SCALE, true) => {
                settings.reset(key);
                Ok(())
            }
            (SCALE, false) => settings.set_double(key, LARGE),
            (key, on) => settings.set_boolean(key, !on),
        })
    });
    if let Some(Err(e)) = written {
        eprintln!("runa-tuna: {}: {e}", SWITCHES[index].0);
    }
}

/// Tells the compositor, which runs Orca, whether the user wants a screen reader.
pub fn publish_reader(control: &mut ControlClient) {
    let on = with(|s| {
        let found = SWITCHES
            .iter()
            .position(|(label, ..)| *label == "Screen Reader");
        found.and_then(|i| Some(is_on(s.switches[i].as_ref()?, SWITCHES[i].2)))
    });
    let Some(on) = on.filter(|on| READER.get() != Some(*on)) else {
        return;
    };
    if on
        && let Some(interface) = with(|s| s.interface.clone())
        && let Err(e) = interface.set_boolean("toolkit-accessibility", true)
    {
        eprintln!("runa-tuna: apps don't talk to the screen reader: {e}");
    }
    if control.set_screen_reader(on).is_ok() {
        READER.set(Some(on));
    }
}

/// All that a banner says. Orca reads it by itself when one comes, after "notification".
pub fn banner_words(n: &Notice) -> String {
    let parts = [&n.app, &n.title, &n.body.text];
    let parts: Vec<&str> = parts
        .into_iter()
        .map(String::as_str)
        .filter(|p| !p.is_empty())
        .collect();
    parts.join(", ")
}

/// What a window is called in the switcher: its app, or that app's id, and its title.
pub fn window_words(s: &Session, id: u64) -> String {
    let Some(window) = s.window(id) else {
        return String::new();
    };
    let app = window.app.as_deref().unwrap_or(&window.title);
    let app = s.app(app).map_or(app, |a| &a.name);
    format!("{app}: {}", window.title)
}

/// What is chosen in the switcher, to say.
pub fn chosen(s: &Session) -> Option<String> {
    let id = s.switcher.as_ref()?.1?;
    Some(window_words(s, id)).filter(|w| !w.is_empty())
}

/// Says `text` once this surface has drawn, without moving the keyboard.
pub fn say<T: 'static>(surface: &OverlayHandle<T>, text: impl Into<String>) {
    let text = text.into();
    surface.update(move |_, tx| tx.announce(text, LiveRegion::Polite));
}

/// Names the surface for assistive technology, which otherwise gets its layer's name.
pub fn name<T: 'static>(surface: &OverlayHandle<T>, name: &'static str) {
    surface.update(move |_, tx| tx.set_title(name));
}

const WIDTH: f32 = 280.0;
const PADDING: f32 = 6.0;

/// How big the menu's surface is.
pub fn menu_size(s: &Session) -> (f32, f32) {
    let rows = (SWITCHES.len() + 1) as f32 * shell::window_menu_row_height();
    let width = WIDTH * s.look.text_scale.max(1.0);
    shell::menu_size((width, rows + shell::WINDOW_MENU_LINE), PADDING)
}

/// GNOME's accessibility menu.
pub fn menu(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let access = m.session.access.iter().enumerate();
    let rows = SWITCHES.iter().zip(access).map(|((label, ..), (i, a))| {
        let on = a.on();
        let row = shell::window_menu_row(&format!("access-{i}"), &tr(label), a.can_change(), on)
            .role("menuitemcheckbox")
            .checked(on)
            .on_press(move |m: &mut MenuState| m.cmds.send(Cmd::FlipAccess(i)));
        if i == 0 { m.first(row) } else { row }
    });
    let content = col()
        .directional_focus()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .children(rows);
    let content = match crate::panel::settings_app(&m.session) {
        Some(_) => {
            let row = shell::window_menu_row(
                "access-settings",
                &tr("Accessibility Settings"),
                true,
                false,
            );
            let ask = crate::services::Ask::Settings("universal-access");
            content
                .child(shell::window_menu_line())
                .child(m.does(row, Cmd::Ask(ask)))
        }
        None => content,
    };
    m.unfolding(shell::menu(20.0, PADDING, content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notices::Styled;
    use crate::session::Window;

    #[test]
    fn a_banner_says_all_of_itself() {
        let mut n = Notice {
            id: 1,
            app: "Tuna Proof".into(),
            title: "Build finished".into(),
            body: Styled::read("All tests passed"),
            ..Notice::default()
        };
        let all = "Tuna Proof, Build finished, All tests passed";
        assert_eq!(banner_words(&n), all);
        n.body = Styled::default();
        assert_eq!(banner_words(&n), "Tuna Proof, Build finished");
    }

    #[test]
    fn the_switcher_says_the_window() {
        let window = |id, title: &str| Window {
            id,
            title: title.into(),
            app: Some("org.example.App".into()),
            focused: false,
        };
        let mut s = Session {
            windows: vec![window(1, "One"), window(2, "Two")],
            ..Session::default()
        };
        assert_eq!(chosen(&s), None);
        s.switcher = Some((vec![1, 2], Some(1)));
        assert_eq!(chosen(&s).as_deref(), Some("org.example.App: One"));
        s.switcher = Some((vec![1, 2], Some(2)));
        assert_eq!(chosen(&s).as_deref(), Some("org.example.App: Two"));
    }
}
