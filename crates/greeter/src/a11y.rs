//! The login dialog's accessibility menu and what its toggles do at the
//! login screen (#1164).
//!
//! gnome-shell 51.1 `js/gdm/loginDialog.js` `A11yMenuButton`: a round
//! button in the bottom-right group with
//! `org.gnome.Settings-accessibility-symbolic`, named "Accessibility",
//! opening a two-column quick-settings menu of `status/accessibility.js`'s
//! toggles in this order: High Contrast, Zoom, Large Text, Screen Reader,
//! Screen Keyboard, Visual Alerts, Sticky Keys, Slow Keys, Bounce Keys,
//! Mouse Keys. Each is bound to its GSettings key (Large Text sets
//! `text-scaling-factor` to `DPI_FACTOR_LARGE` or resets it), so GDM's
//! greeter user keeps them across boots as in GNOME.
//!
//! GNOME's login screen runs inside Mutter, which follows those keys
//! itself; here each key reaches whoever draws it:
//! - Screen Reader: the compositor's trusted Orca (`SetScreenReader`).
//! - Zoom: the compositor's magnifier, through the session snapshot
//!   `tuna_magnifier::gsettings` publishes (as the shell does).
//! - Screen Keyboard: at the login screen the prompt's own keyboard
//!   (`tuna_osk`'s `PromptKeyboard`), which edits only the prompt; in
//!   GNOME Initial Setup's session the session keyboard (`tuna_osk`'s
//!   `SessionKeyboard`, as the shell's), which types into
//!   gnome-initial-setup through the compositor (#1503).
//! - Large Text: this process's font DPI (`gtk-xft-dpi`).
//! - High Contrast: the login screen's high-contrast style.
//! - Visual Alerts and the keyboard aids: the compositor, inside the
//!   greeter user's input settings (`input.rs`).
//!
//! GNOME Initial Setup's session (#1442) shows the same toggles from the
//! panel instead: gnome-initial-setup 51.1's `data/initial-setup.json`
//! puts `a11y` (`status/accessibility.js` `ATIndicator`) first on the
//! panel's right. [`panel_button`] is that indicator over this menu,
//! shown while `always-show-universal-access-status` is set (as
//! gnome-initial-setup's dconf defaults set it) or any toggle is on
//! (`_syncMenuVisibility`).
//!
//! Super+Alt+S (gsd-media-keys' `screenreader`, `SHELL_ACTION_MODE_ALL`)
//! flips `screen-reader-enabled` in both sessions ([`screen_reader_key`]).

use std::rc::Rc;

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::prelude::*;
use tuna_osk::prompt::PromptKeyboard;
use tuna_osk::session::SessionKeyboard;
use tuna_shell_control::gsettings::settings;

use crate::control::Control;
use crate::i18n::tr;

pub const APPLICATIONS_SCHEMA: &str = "org.gnome.desktop.a11y.applications";
const INTERFACE_SCHEMA: &str = "org.gnome.desktop.interface";
const A11Y_INTERFACE_SCHEMA: &str = "org.gnome.desktop.a11y.interface";
/// accessibility.js `A11Y_SCHEMA` and `KEY_ALWAYS_SHOW`.
const A11Y_SCHEMA: &str = "org.gnome.desktop.a11y";
const ALWAYS_SHOW: &str = "always-show-universal-access-status";
/// gsd-media-keys' bindings and the screen reader key's GNOME 51 default.
const MEDIA_KEYS_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const SCREEN_READER_KEY: &str = "screenreader";
const SCREEN_READER_DEFAULT: &str = "<Alt><Super>s";
const KEYBOARD_SCHEMA: &str = "org.gnome.desktop.a11y.keyboard";
const WM_SCHEMA: &str = "org.gnome.desktop.wm.preferences";
const TEXT_SCALING_FACTOR: &str = "text-scaling-factor";
const SCREEN_READER: &str = "screen-reader-enabled";
/// accessibility.js `DPI_FACTOR_LARGE`.
pub const DPI_FACTOR_LARGE: f64 = 1.25;
/// loginDialog.js `N_A11Y_MENU_COLUMNS`.
const COLUMNS: i32 = 2;
/// GTK's DPI unit (`gtk-xft-dpi` is 1024 × dots per inch) at 96 dpi.
const XFT_DPI_96: f64 = 96.0 * 1024.0;

/// One toggle: its title (gnome-shell's msgid), icon, schema and key.
pub struct Toggle {
    pub title: &'static str,
    pub icon: &'static str,
    pub schema: &'static str,
    pub key: &'static str,
}

/// `A11yMenuButton`'s items, in its order.
pub const TOGGLES: [Toggle; 10] = [
    Toggle {
        title: "High Contrast",
        icon: "accessibility-high-contrast-symbolic",
        schema: A11Y_INTERFACE_SCHEMA,
        key: "high-contrast",
    },
    Toggle {
        title: "Zoom",
        icon: "accessibility-zoom-symbolic",
        schema: APPLICATIONS_SCHEMA,
        key: "screen-magnifier-enabled",
    },
    Toggle {
        title: "Large Text",
        icon: "accessibility-large-text-symbolic",
        schema: INTERFACE_SCHEMA,
        key: TEXT_SCALING_FACTOR,
    },
    Toggle {
        title: "Screen Reader",
        icon: "accessibility-screen-reader-symbolic",
        schema: APPLICATIONS_SCHEMA,
        key: SCREEN_READER,
    },
    Toggle {
        title: "Screen Keyboard",
        icon: "input-keyboard-symbolic",
        schema: APPLICATIONS_SCHEMA,
        key: "screen-keyboard-enabled",
    },
    Toggle {
        title: "Visual Alerts",
        icon: "accessibility-visual-alerts-symbolic",
        schema: WM_SCHEMA,
        key: "visual-bell",
    },
    Toggle {
        title: "Sticky Keys",
        icon: "accessibility-sticky-keys-symbolic",
        schema: KEYBOARD_SCHEMA,
        key: "stickykeys-enable",
    },
    Toggle {
        title: "Slow Keys",
        icon: "accessibility-slow-keys-symbolic",
        schema: KEYBOARD_SCHEMA,
        key: "slowkeys-enable",
    },
    Toggle {
        title: "Bounce Keys",
        icon: "accessibility-bounce-keys-symbolic",
        schema: KEYBOARD_SCHEMA,
        key: "bouncekeys-enable",
    },
    Toggle {
        title: "Mouse Keys",
        icon: "accessibility-mouse-keys-symbolic",
        schema: KEYBOARD_SCHEMA,
        key: "mousekeys-enable",
    },
];

fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

/// `schema`'s settings when it has `key`.
fn settings_with(schema: &str, key: &str) -> Option<gio::Settings> {
    settings(schema).filter(|s| has_key(s, key))
}

/// The Accessibility button and its menu (the login dialog's).
pub fn menu_button() -> gtk::MenuButton {
    let (button, _) = menu("org.gnome.Settings-accessibility-symbolic");
    button.add_css_class("login-dialog-button");
    button.add_css_class("a11y-button");
    trace_hover(&button);
    button
}

/// Trace what GTK sees of a hover over `button`, so that a tooltip that
/// never maps (#3083) shows where it was lost.
fn trace_hover(button: &gtk::MenuButton) {
    let motion = gtk::EventControllerMotion::new();
    motion.connect_enter(|c, _, _| {
        crate::trace(&hover_line("enter", c.current_event_state()));
    });
    motion.connect_motion(|c, _, _| {
        crate::trace(&hover_line("motion", c.current_event_state()));
    });
    motion.connect_leave(|c| crate::trace(&hover_line("leave", c.current_event_state())));
    button.add_controller(motion);
    // GTK asks on motion and again when its hover delay ends. `false`
    // leaves the answer to the tooltip text.
    button.connect_query_tooltip(|_, _, _, _, _| {
        crate::trace("greeter a11y tooltip query");
        false
    });
}

/// One hover event and the pointer buttons GTK holds to be down.
fn hover_line(event: &str, state: gtk::gdk::ModifierType) -> String {
    use gtk::gdk::ModifierType;
    let held: Vec<&str> = [
        (ModifierType::BUTTON1_MASK, "1"),
        (ModifierType::BUTTON2_MASK, "2"),
        (ModifierType::BUTTON3_MASK, "3"),
        (ModifierType::BUTTON4_MASK, "4"),
        (ModifierType::BUTTON5_MASK, "5"),
    ]
    .into_iter()
    .filter_map(|(mask, name)| state.contains(mask).then_some(name))
    .collect();
    let held = if held.is_empty() {
        "none".to_string()
    } else {
        held.join(",")
    };
    format!("greeter a11y hover {event} held={held}")
}

/// The panel's accessibility indicator (`ATIndicator`) over the same
/// menu, in GNOME Initial Setup's session.
pub fn panel_button() -> gtk::MenuButton {
    let (button, toggles) = menu("accessibility-menu-symbolic");
    button.add_css_class("panel-button");
    let always = settings_with(A11Y_SCHEMA, ALWAYS_SHOW);
    let sync = {
        let weak = button.downgrade();
        let always = always.clone();
        let toggles: Vec<_> = toggles.iter().map(|t| t.downgrade()).collect();
        move || {
            let Some(button) = weak.upgrade() else {
                return;
            };
            let states: Vec<bool> = toggles
                .iter()
                .filter_map(|t| t.upgrade())
                .map(|t| t.is_active())
                .collect();
            let show = always.as_ref().is_some_and(|s| s.boolean(ALWAYS_SHOW));
            button.set_visible(indicator_visible(show, &states));
        }
    };
    let sync = Rc::new(sync);
    for toggle in &toggles {
        let sync = sync.clone();
        toggle.connect_active_notify(move |_| sync());
    }
    if let Some(always) = always {
        let sync = sync.clone();
        always.connect_changed(Some(ALWAYS_SHOW), move |_, _| sync());
        keep(always);
    }
    sync();
    button
}

/// `ATIndicator._syncMenuVisibility`: shown when always shown, or while
/// any of its items is on.
pub fn indicator_visible(always_show: bool, states: &[bool]) -> bool {
    always_show || states.iter().any(|on| *on)
}

/// A button with the toggles' menu, and the toggles.
fn menu(icon: &str) -> (gtk::MenuButton, Vec<gtk::ToggleButton>) {
    let grid = gtk::Grid::new();
    grid.add_css_class("quick-settings-grid");
    grid.set_row_spacing(12);
    grid.set_column_spacing(12);
    grid.set_column_homogeneous(true);
    let mut toggles = Vec::new();
    for (index, toggle) in TOGGLES.iter().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        let button = toggle_button(toggle);
        grid.attach(&button, index % COLUMNS, index / COLUMNS, 1, 1);
        toggles.push(button);
    }
    let popover = tuna_osk::boxpointer::new_popover();
    popover.add_css_class("quick-settings");
    popover.set_child(Some(&grid));
    let button = gtk::MenuButton::new();
    button.set_icon_name(icon);
    let name = tr("Accessibility");
    button.set_tooltip_text(Some(&name));
    button.update_property(&[gtk::accessible::Property::Label(&name)]);
    button.set_popover(Some(&popover));
    (button, toggles)
}

/// One `QuickToggle`: icon and title, bound to its key.
fn toggle_button(toggle: &Toggle) -> gtk::ToggleButton {
    let title = tr(toggle.title);
    let icon = gtk::Image::from_icon_name(toggle.icon);
    let label = gtk::Label::new(Some(&title));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.append(&icon);
    content.append(&label);
    let button = gtk::ToggleButton::new();
    button.add_css_class("quick-toggle");
    button.set_child(Some(&content));
    button.update_property(&[gtk::accessible::Property::Label(&title)]);
    let Some(settings) = settings_with(toggle.schema, toggle.key) else {
        button.set_sensitive(false);
        return button;
    };
    if toggle.key == TEXT_SCALING_FACTOR {
        // LargeTextToggle: on above 1.0; on sets DPI_FACTOR_LARGE, off
        // resets the key.
        button.set_active(settings.double(TEXT_SCALING_FACTOR) > 1.0);
        button.set_sensitive(settings.is_writable(TEXT_SCALING_FACTOR));
        let target = settings.clone();
        button.connect_toggled(move |button| {
            let large = target.double(TEXT_SCALING_FACTOR) > 1.0;
            if button.is_active() == large {
                return;
            }
            if button.is_active() {
                let _ = target.set_double(TEXT_SCALING_FACTOR, DPI_FACTOR_LARGE);
            } else {
                target.reset(TEXT_SCALING_FACTOR);
            }
        });
        let weak = button.downgrade();
        settings.connect_changed(Some(TEXT_SCALING_FACTOR), move |s, key| {
            if let Some(button) = weak.upgrade() {
                button.set_active(s.double(key) > 1.0);
            }
        });
        // `target`, held by the button's handler, keeps the settings (and
        // this handler) alive with the button.
    } else {
        settings.bind(toggle.key, &button, "active").build();
    }
    button
}

/// The on-screen keyboard `screen-keyboard-enabled` switches.
#[derive(Clone)]
pub enum ScreenKeyboard {
    /// The login screen's: it edits only the prompt.
    Prompt(Rc<PromptKeyboard>),
    /// GNOME Initial Setup's session's: it types into gnome-initial-setup
    /// through the compositor, as the shell's keyboard does.
    Session(Rc<SessionKeyboard>),
}

impl ScreenKeyboard {
    /// keyboard.js `_syncEnabled` from `screen-keyboard-enabled`.
    pub fn set_enabled(&self, on: bool) {
        match self {
            Self::Prompt(keyboard) => keyboard.set_enabled(on),
            Self::Session(keyboard) => keyboard.set_setting(on),
        }
    }
}

/// Follow the keys GNOME's login screen follows in-process: now, and on
/// every change, for the life of the greeter. `keyboard` is the screen's
/// on-screen keyboard.
pub fn follow(window: &gtk::Window, control: &Rc<Control>, keyboard: &ScreenKeyboard) {
    if let Some(apps) = settings(APPLICATIONS_SCHEMA) {
        let reader = |apps: &gio::Settings, control: &Control| {
            if has_key(apps, SCREEN_READER) {
                screen_reader(apps.boolean(SCREEN_READER), control);
            }
        };
        let osk = |apps: &gio::Settings, keyboard: &ScreenKeyboard| {
            if has_key(apps, "screen-keyboard-enabled") {
                let on = apps.boolean("screen-keyboard-enabled");
                crate::trace(&format!("greeter a11y screen-keyboard={on}"));
                keyboard.set_enabled(on);
            }
        };
        reader(&apps, control);
        osk(&apps, keyboard);
        let control = control.clone();
        let keyboard = keyboard.clone();
        apps.connect_changed(None, move |apps, key| match key {
            // GLib's keyfile backend emits `changed` before it writes the
            // file (gkeyfilesettingsbackend.c `write`). Starting Orca from
            // inside the emission let it load the keyfile without the new
            // value, then rewrite it while migrating its own settings,
            // switching the screen reader straight back off. On idle the
            // write has landed; dconf is unaffected either way.
            SCREEN_READER => {
                let apps = apps.clone();
                let control = control.clone();
                glib::idle_add_local_once(move || reader(&apps, &control));
            }
            "screen-keyboard-enabled" => osk(apps, &keyboard),
            _ => {}
        });
        keep(apps);
    }
    if let Some(interface) = settings_with(INTERFACE_SCHEMA, TEXT_SCALING_FACTOR) {
        let apply = |interface: &gio::Settings| {
            let factor = interface.double(TEXT_SCALING_FACTOR);
            let dpi = xft_dpi(factor);
            crate::trace(&format!(
                "greeter a11y text-scaling-factor={factor} dpi={dpi}"
            ));
            if let Some(gtk_settings) = gtk::Settings::default() {
                gtk_settings.set_gtk_xft_dpi(dpi);
            }
        };
        apply(&interface);
        interface.connect_changed(Some(TEXT_SCALING_FACTOR), move |s, _| apply(s));
        keep(interface);
    }
    if let Some(a11y) = settings_with(A11Y_INTERFACE_SCHEMA, "high-contrast") {
        let apply = |a11y: &gio::Settings, window: &gtk::Window| {
            let on = a11y.boolean("high-contrast");
            crate::trace(&format!("greeter a11y high-contrast={on}"));
            crate::set_class(window, "high-contrast", on);
        };
        apply(&a11y, window);
        let weak = window.downgrade();
        a11y.connect_changed(Some("high-contrast"), move |s, _| {
            if let Some(window) = weak.upgrade() {
                apply(s, &window);
            }
        });
        keep(a11y);
    }
    follow_motion();
    tuna_magnifier::gsettings::start_sync("tuna-greeter");
}

/// The menus' BoxPointer motion follows GNOME's animation settings, as the
/// shell's does: off with `enable-animations`, the fade alone under
/// `reduced-motion`.
fn follow_motion() {
    use tuna_osk::boxpointer;
    boxpointer::set_trace(|line| crate::trace(&format!("greeter menu {line}")));
    let interface = settings(INTERFACE_SCHEMA);
    let a11y = settings(A11Y_INTERFACE_SCHEMA);
    let apply = {
        let (interface, a11y) = (interface.clone(), a11y.clone());
        move || {
            let policy =
                tuna_shell_control::gsettings::motion_policy(interface.as_ref(), a11y.as_ref());
            crate::trace(&format!("greeter a11y motion={}", policy.level.as_str()));
            boxpointer::set_motion(policy);
            // GTK's own transitions follow only the settings, not a
            // compositor that inhibits animations.
            let inhibit = tuna_shell_control::motion::INHIBIT_ANIMATIONS_ENV;
            if std::env::var(inhibit).is_ok_and(|value| value == "1") {
                if let Some(gtk_settings) = gtk::Settings::default() {
                    gtk_settings.set_gtk_enable_animations(false);
                }
            }
        }
    };
    apply();
    for (settings, key) in [(interface, "enable-animations"), (a11y, "reduced-motion")] {
        if let Some(settings) = settings {
            let apply = apply.clone();
            settings.connect_changed(Some(key), move |_, _| apply());
            keep(settings);
        }
    }
}

/// The screen reader key's accelerators: gsd-media-keys' `screenreader`
/// when the schema is installed, else GNOME 51's default.
fn screen_reader_accelerators() -> Vec<String> {
    match settings_with(MEDIA_KEYS_SCHEMA, SCREEN_READER_KEY) {
        Some(keys) => keys
            .strv(SCREEN_READER_KEY)
            .iter()
            .map(|s| s.to_string())
            .collect(),
        None => vec![SCREEN_READER_DEFAULT.to_owned()],
    }
}

/// One GTK accelerator string (`<Alt><Super>s`) as a keysym and the
/// wire's modifier bits; `None` for one GTK would not parse. Parsed here
/// because `gtk_accelerator_parse` needs GTK initialised.
pub fn parse_accelerator(accel: &str) -> Option<(u32, u32)> {
    use gtk4::glib::translate::IntoGlib;
    use tuna_shell_control as wire;
    let mut rest = accel.trim();
    let mut mods = 0;
    while let Some(tail) = rest.strip_prefix('<') {
        let (name, after) = tail.split_once('>')?;
        mods |= match name.to_ascii_lowercase().as_str() {
            "shift" => wire::MOD_SHIFT,
            "control" | "ctrl" | "ctl" | "primary" => wire::MOD_CTRL,
            "alt" | "mod1" => wire::MOD_ALT,
            "super" => wire::MOD_LOGO,
            _ => return None,
        };
        rest = after;
    }
    let key = gtk::gdk::Key::from_name(rest)?;
    Some((key.to_lower().into_glib(), mods))
}

/// The compositor's grabs for `accelerators`, all reporting `action`, in
/// every action mode (`SHELL_ACTION_MODE_ALL`, gsd-media-keys
/// `shortcuts-list.h`). Accelerators that do not parse are left out.
pub fn grabs(accelerators: &[String], action: u32) -> Vec<tuna_shell_control::AcceleratorGrab> {
    use tuna_shell_control as wire;
    accelerators
        .iter()
        .filter_map(|accel| parse_accelerator(accel))
        .map(|(keysym, mods)| wire::AcceleratorGrab {
            accelerator: wire::Accelerator {
                action,
                keysym,
                mods,
                modes: wire::MODE_NORMAL
                    | wire::MODE_OVERVIEW
                    | wire::MODE_LOCK_SCREEN
                    | wire::MODE_UNLOCK_SCREEN
                    | wire::MODE_POPUP,
            },
            flags: wire::GRAB_IGNORE_AUTOREPEAT,
        })
        .collect()
}

/// The screen reader grab's action id.
const SCREEN_READER_ACTION: u32 = 1;

/// Super+Alt+S: gsd-media-keys' `screenreader` binding flips
/// `screen-reader-enabled` (`do_toggle_accessibility_key`, gsd 51.0), and
/// [`follow`] starts or stops the compositor's Orca from the key. GNOME
/// grabs it in every session mode; the login session's gsd-media-keys
/// cannot here, as nothing owns `org.gnome.Shell` to grab it.
pub fn screen_reader_key(control: &Rc<Control>) {
    let Some(apps) = settings_with(APPLICATIONS_SCHEMA, SCREEN_READER) else {
        return;
    };
    control.set_accelerator_grabs(grabs(&screen_reader_accelerators(), SCREEN_READER_ACTION));
    control.connect_accelerator(move |action| {
        if action == SCREEN_READER_ACTION {
            let on = !apps.boolean(SCREEN_READER);
            crate::trace(&format!("greeter a11y screen-reader-key={on}"));
            if let Err(error) = apps.set_boolean(SCREEN_READER, on) {
                eprintln!("tuna-greeter: screen reader key: {error}");
            }
        }
    });
}

/// `screen-reader-enabled` changed: the compositor's trusted Orca runs
/// for the login screen while it is on (GNOME's login screen starts Orca
/// from the same key).
fn screen_reader(on: bool, control: &Control) {
    crate::trace(&format!("greeter a11y screen-reader={on}"));
    control.set_screen_reader(on);
}

/// GTK's `gtk-xft-dpi` for a text scaling factor (Mutter scales the
/// login screen's fonts from 96 dpi by the same factor).
pub fn xft_dpi(factor: f64) -> i32 {
    let factor = if factor.is_finite() && factor > 0.0 {
        factor
    } else {
        1.0
    };
    // At most a few × 98304: far inside i32.
    (XFT_DPI_96 * factor).round() as i32
}

/// Keep `settings` and its change handlers for the process: the login
/// screen has one window for its whole life (as the shell keeps its
/// input settings).
fn keep(settings: gio::Settings) {
    std::mem::forget(settings);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::{CommandKind, Message};

    #[test]
    fn the_hover_trace_names_the_held_pointer_buttons() {
        use gtk::gdk::ModifierType;
        assert_eq!(
            hover_line("enter", ModifierType::SHIFT_MASK),
            "greeter a11y hover enter held=none"
        );
        // GTK shows no tooltip for motion with a button down.
        assert_eq!(
            hover_line(
                "motion",
                ModifierType::BUTTON1_MASK | ModifierType::BUTTON3_MASK
            ),
            "greeter a11y hover motion held=1,3"
        );
    }

    #[test]
    fn the_menu_has_gnomes_toggles_in_gnomes_order() {
        let titles: Vec<&str> = TOGGLES.iter().map(|t| t.title).collect();
        assert_eq!(
            titles,
            [
                "High Contrast",
                "Zoom",
                "Large Text",
                "Screen Reader",
                "Screen Keyboard",
                "Visual Alerts",
                "Sticky Keys",
                "Slow Keys",
                "Bounce Keys",
                "Mouse Keys",
            ]
        );
    }

    #[test]
    fn the_indicator_shows_when_always_shown_or_while_a_toggle_is_on() {
        let off = [false; 10];
        assert!(!indicator_visible(false, &off));
        assert!(indicator_visible(true, &off));
        let mut one = off;
        one[3] = true;
        assert!(indicator_visible(false, &one));
    }

    #[test]
    fn the_screen_reader_key_grabs_super_alt_s_in_every_mode() {
        use tuna_shell_control as wire;
        let grabs = grabs(
            &[
                SCREEN_READER_DEFAULT.to_owned(),
                "<Ctrl><Shift>F12".to_owned(),
                "not an accelerator".to_owned(),
            ],
            7,
        );
        assert_eq!(grabs.len(), 2, "{grabs:?}");
        assert_eq!(parse_accelerator("<Super><Hyper>s"), None);
        assert_eq!(parse_accelerator("<Alt>"), None);
        assert_eq!(
            parse_accelerator("<Primary><Mod1>S"),
            Some((0x73, wire::MOD_CTRL | wire::MOD_ALT))
        );
        let every = wire::MODE_NORMAL
            | wire::MODE_OVERVIEW
            | wire::MODE_LOCK_SCREEN
            | wire::MODE_UNLOCK_SCREEN
            | wire::MODE_POPUP;
        assert_eq!(
            grabs[0].accelerator,
            wire::Accelerator {
                action: 7,
                keysym: 0x73,
                mods: wire::MOD_ALT | wire::MOD_LOGO,
                modes: every,
            }
        );
        assert_eq!(grabs[0].flags, wire::GRAB_IGNORE_AUTOREPEAT);
        assert_eq!(grabs[1].accelerator.keysym, 0xffc9, "F12");
        assert_eq!(grabs[1].accelerator.mods, wire::MOD_CTRL | wire::MOD_SHIFT);
    }

    /// The only greeter test that starts GTK or writes the environment.
    #[test]
    fn the_login_screen_turns_gtk_transitions_off_only_while_inhibited() {
        if gtk::init().is_err() {
            assert!(
                std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none(),
                "TUNA_REQUIRE_DISPLAY is set and GTK did not start"
            );
            return;
        }
        let gtk_settings = gtk::Settings::default().unwrap();
        let inhibit = tuna_shell_control::motion::INHIBIT_ANIMATIONS_ENV;
        for (value, animates) in [(None, true), (Some("0"), true), (Some("1"), false)] {
            match value {
                Some(value) => std::env::set_var(inhibit, value),
                None => std::env::remove_var(inhibit),
            }
            gtk_settings.set_gtk_enable_animations(true);
            follow_motion();
            assert_eq!(
                gtk_settings.is_gtk_enable_animations(),
                animates,
                "{value:?}"
            );
        }
        std::env::remove_var(inhibit);
    }

    #[test]
    fn large_text_scales_the_font_dpi_from_96() {
        assert_eq!(xft_dpi(1.0), 98_304);
        assert_eq!(xft_dpi(DPI_FACTOR_LARGE), 122_880);
        assert_eq!(xft_dpi(f64::NAN), 98_304);
        assert_eq!(xft_dpi(0.0), 98_304);
    }

    #[test]
    fn the_screen_reader_toggle_starts_and_stops_the_compositors_orca() {
        let toggle = TOGGLES.iter().find(|t| t.title == "Screen Reader").unwrap();
        assert_eq!(
            (toggle.schema, toggle.key),
            (APPLICATIONS_SCHEMA, SCREEN_READER)
        );
        let (control, mut compositor) = crate::control::testing::pair();
        assert!(matches!(
            crate::control::testing::read_message(&mut compositor),
            Message::Hello { .. }
        ));
        for (id, on) in [(1, true), (2, false)] {
            screen_reader(on, &control);
            assert_eq!(
                crate::control::testing::read_message(&mut compositor),
                Message::Command {
                    id,
                    kind: CommandKind::SetScreenReader { enabled: on },
                }
            );
        }
    }
}
