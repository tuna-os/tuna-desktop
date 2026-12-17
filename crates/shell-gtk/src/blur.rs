//! Tuna's opt-in shell blur, after the Blur my Shell extension
//! (github.com/aunetx/blur-my-shell): the top bar, the overview's dash and
//! the quick settings menu turn translucent over a CSS `backdrop-filter`,
//! which GTK 4.24 sends as the surface's ext-background-effect-v1 blur
//! region (`gdk_wayland_surface_update_content`, gsk/gskblurutils.c); the
//! compositor blurs behind it as Mutter 51 does (background_blur.rs).
//!
//! Off by default (`org.tuna.shell.blur enabled`): GNOME Shell 51 blurs
//! nothing but the lock screen, so the default stays its opaque shell and
//! no surface asks for a blur region. Every key applies live. As in Blur
//! my Shell, each part has its own key; the bar is not blurred in the
//! overview, where GNOME draws it see-through (`unblur-in-overview`,
//! components/panel/panel_style.js), and turns opaque again while a
//! window reaches it (`override-background-dynamically`,
//! components/panel/window_proximity.js; the compositor reports it as
//! `WindowNearPanel`). High contrast turns the blur off, and so does a
//! GTK too old to send regions or a compositor that does not offer blur:
//! the parts then keep GNOME's opaque colours rather than going
//! translucent with nothing blurred behind them.
//!
//! The translucent colours keep the bar's white text at WCAG AA (4.5:1)
//! over the worst backdrop, a white wallpaper (blurring and Mutter's 1.25
//! saturation leave white white), on every button highlight; the dash's
//! running dots keep 3:1 ([`tests`]).

use crate::gtk;
use gtk::prelude::*;
use std::cell::{Cell, OnceCell};
use std::rc::{Rc, Weak};

/// Tuna's shell blur settings.
pub const SCHEMA: &str = "org.tuna.shell.blur";
/// Blur my Shell's UUID: enabled in GNOME Shell's extension list (as the
/// Extensions app leaves it), it turns the blur on like `enabled`.
pub const EXTENSION_UUID: &str = "blur-my-shell@aunetx";
/// GNOME Shell's extension list.
const SHELL_SCHEMA: &str = "org.gnome.shell";
/// Blur my Shell's `applications` component, at the extension's dconf
/// path: which windows the compositor blurs behind as a whole.
pub const APPS_SCHEMA: &str = "org.tuna.shell.blur-my-shell.applications";

/// Blur my Shell's root keys (`sigma`, `brightness`), at the extension's
/// dconf path.
pub const STYLE_SCHEMA: &str = "org.tuna.shell.blur-my-shell";

/// `sigma` (logical pixels) and `brightness` (thousandths) as
/// `SetBlurStyle` carries them; a missing schema or key is Mutter's look
/// (sigma 12, the radius 24 it blurs with, brightness 1).
pub fn blur_style(style: Option<&gio::Settings>) -> (u32, u32) {
    let defaults = (12, 1000);
    let Some(style) = style else {
        return defaults;
    };
    let Some(schema) = style.settings_schema() else {
        return defaults;
    };
    let sigma = if schema.has_key("sigma") {
        style.int("sigma").clamp(0, 100) as u32
    } else {
        defaults.0
    };
    let brightness = if schema.has_key("brightness") {
        let b = style.double("brightness");
        if b.is_finite() {
            (b.clamp(0.0, 2.0) * 1000.0).round() as u32
        } else {
            defaults.1
        }
    } else {
        defaults.1
    };
    (sigma, brightness)
}

/// Which windows to blur behind as a whole: the shell's half of
/// `SetBlurWindows`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowBlur {
    pub apps: Vec<String>,
    pub all: bool,
    pub except: Vec<String>,
}

/// The windows `apps` (the [`APPS_SCHEMA`] keys) asks to blur while the
/// shell blur is on (`on`): `whitelist`, or every window with
/// `enable-all`, never one in `blacklist`; nothing with `blur` off. A
/// missing schema blurs nothing.
pub fn window_blur(apps: Option<&gio::Settings>, on: bool) -> WindowBlur {
    let Some(apps) = apps.filter(|_| on) else {
        return WindowBlur::default();
    };
    let Some(schema) = apps.settings_schema() else {
        return WindowBlur::default();
    };
    let flag = |name: &str| schema.has_key(name) && apps.boolean(name);
    let list = |name: &str| -> Vec<String> {
        if schema.has_key(name) {
            apps.strv(name)
                .iter()
                .map(|s| s.to_string())
                .take(tuna_shell_control::MAX_BLUR_APPS)
                .collect()
        } else {
            Vec::new()
        }
    };
    if !flag("blur") {
        return WindowBlur::default();
    }
    WindowBlur {
        apps: list("whitelist"),
        all: flag("enable-all"),
        except: list("blacklist"),
    }
}
/// GNOME's high contrast key lives here.
const A11Y_SCHEMA: &str = "org.gnome.desktop.a11y.interface";
/// The class a blurred part carries.
pub const BLURRED: &str = "tuna-blur";
/// The `backdrop-filter` radius GTK is asked for. GTK sends a box as a
/// blur region only from 20 px (`BACKGROUND_BLUR_THRESHOLD`,
/// gsk/gskblurutils.c); the compositor blurs with Mutter's own radius.
const RADIUS_PX: u32 = 24;

/// An sRGB colour, 0-255 channels, with its alpha.
#[derive(Clone, Copy, Debug)]
struct Tint {
    rgb: [u8; 3],
    alpha: f64,
}

impl Tint {
    fn css(self) -> String {
        let [r, g, b] = self.rgb;
        format!("rgba({r}, {g}, {b}, {})", self.alpha)
    }
}

/// The bar's colour over the blur: GNOME's black (#panel), at 72%.
const PANEL_TINT: Tint = Tint {
    rgb: [0, 0, 0],
    alpha: 0.72,
};
/// The bar buttons' white highlights over the blur: hover or keyboard
/// focus, open, open and hovered. GNOME's 17%, 28% and 32% over its black
/// bar would leave white text under 4.5:1 over a bright backdrop.
const PANEL_HIGHLIGHTS: [f64; 3] = [0.12, 0.18, 0.22];
/// The dash's #38383b (#dash .dash-background) at 60%.
const DASH_TINT: Tint = Tint {
    rgb: [0x38, 0x38, 0x3b],
    alpha: 0.6,
};
/// Quick settings' #36363a at 80%, and its 60%-brightness #202023 under an
/// open toggle menu (quickSettings.js `_setDimmed`).
const QUICK_SETTINGS_TINT: Tint = Tint {
    rgb: [0x36, 0x36, 0x3a],
    alpha: 0.8,
};
const QUICK_SETTINGS_DIMMED_TINT: Tint = Tint {
    rgb: [0x20, 0x20, 0x23],
    alpha: 0.8,
};

/// The rules for blurred parts, keyed on [`BLURRED`]. Loaded only once a
/// part is blurred: a GTK without `backdrop-filter` would warn about it.
/// The bar's child is a GtkCenterBox, whose CSS node is `box`
/// (gtkcenterbox.c).
fn css() -> String {
    let blur = format!("backdrop-filter: blur({RADIUS_PX}px);");
    let [hover, open, open_hover] = PANEL_HIGHLIGHTS;
    let bar = "window.tuna-panel.tuna-blur";
    format!(
        "{bar} {{ background-color: transparent; }}
window.tuna-panel > box {{
  transition: background-color 250ms cubic-bezier(0.25, 0.46, 0.45, 0.94);
}}
{bar} > box {{ background-color: {panel}; {blur} }}
{bar} button.panel-button:hover,
{bar} menubutton.panel-button > button:hover,
{bar} button.panel-button:focus:focus-visible:not(:checked):not(.checked):not(:active),
{bar} menubutton.panel-button > button:focus:focus-visible:not(:checked):not(:active) {{
  background-color: alpha(#ffffff, {hover});
}}
{bar} button.panel-button:active,
{bar} button.panel-button:checked,
{bar} button.panel-button.checked,
{bar} menubutton.panel-button > button:active,
{bar} menubutton.panel-button > button:checked {{
  background-color: alpha(#ffffff, {open});
}}
{bar} button.panel-button:checked:hover,
{bar} menubutton.panel-button > button:checked:hover {{
  background-color: alpha(#ffffff, {open_hover});
}}
.overview-dash.tuna-blur {{ background-color: {dash}; {blur} }}
popover.tuna-qs.tuna-blur > contents {{ background-color: {qs}; {blur} }}
popover.tuna-qs.tuna-blur.qs-dimmed > contents {{ background-color: {qs_dimmed}; }}
",
        panel = PANEL_TINT.css(),
        dash = DASH_TINT.css(),
        qs = QUICK_SETTINGS_TINT.css(),
        qs_dimmed = QUICK_SETTINGS_DIMMED_TINT.css(),
    )
}

/// The [`SCHEMA`] keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub enabled: bool,
    pub panel: bool,
    pub panel_opaque_near_windows: bool,
    pub dash: bool,
    pub quick_settings: bool,
}

impl Default for Prefs {
    /// The schema's defaults: off, every part on once enabled.
    fn default() -> Self {
        Self {
            enabled: false,
            panel: true,
            panel_opaque_near_windows: true,
            dash: true,
            quick_settings: true,
        }
    }
}

impl Prefs {
    /// The keys in `settings`; a missing schema or key reads as its
    /// default, so the shell stays GNOME's without the schema.
    pub fn read(settings: Option<&gio::Settings>) -> Self {
        let defaults = Self::default();
        let Some(settings) = settings else {
            return defaults;
        };
        let schema = settings.settings_schema();
        let key = |name: &str, default: bool| {
            if schema.as_ref().is_some_and(|s| s.has_key(name)) {
                settings.boolean(name)
            } else {
                default
            }
        };
        Self {
            enabled: key("enabled", defaults.enabled),
            panel: key("panel", defaults.panel),
            panel_opaque_near_windows: key(
                "panel-opaque-near-windows",
                defaults.panel_opaque_near_windows,
            ),
            dash: key("dash", defaults.dash),
            quick_settings: key("quick-settings", defaults.quick_settings),
        }
    }
}

/// What, besides the keys, decides the blur.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Conditions {
    /// GTK sends `backdrop-filter` boxes and the compositor offers blur.
    pub supported: bool,
    /// GNOME's high contrast is on.
    pub high_contrast: bool,
    /// The overview is open.
    pub overview: bool,
    /// A window reaches the bar (`WindowNearPanel`).
    pub window_near_panel: bool,
}

/// Which parts are blurred.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Blurred {
    pub panel: bool,
    pub dash: bool,
    pub quick_settings: bool,
}

/// The parts `prefs` blurs under `now`.
pub fn blurred(prefs: Prefs, now: Conditions) -> Blurred {
    let on = prefs.enabled && now.supported && !now.high_contrast;
    Blurred {
        panel: on
            && prefs.panel
            && !now.overview
            && !(prefs.panel_opaque_near_windows && now.window_near_panel),
        dash: on && prefs.dash,
        quick_settings: on && prefs.quick_settings,
    }
}

/// Whether this GTK sends `backdrop-filter` boxes as blur regions: 4.24
/// does (GTK !10145); Ubuntu 24.04's 4.14 has neither the property nor
/// the protocol.
fn gtk_sends_blur_regions() -> bool {
    gtk::check_version(4, 24, 0).is_none()
}

/// Whether the compositor offers ext-background-effect-v1 with the blur
/// capability, asked once on a connection of its own (GDK binds the
/// global but keeps its capabilities to itself).
fn compositor_offers_blur() -> bool {
    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::wl_registry::WlRegistry;
    use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
    use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1::{
        Capability, Event, ExtBackgroundEffectManagerV1,
    };

    #[derive(Default)]
    struct Probe {
        blur: bool,
    }
    impl Dispatch<WlRegistry, GlobalListContents> for Probe {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: <WlRegistry as wayland_client::Proxy>::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    impl Dispatch<ExtBackgroundEffectManagerV1, ()> for Probe {
        fn event(
            probe: &mut Self,
            _: &ExtBackgroundEffectManagerV1,
            event: Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let Event::Capabilities {
                flags: WEnum::Value(flags),
            } = event
            {
                probe.blur = flags.contains(Capability::Blur);
            }
        }
    }

    let Ok(connection) = Connection::connect_to_env() else {
        return false;
    };
    let Ok((globals, mut queue)) = registry_queue_init::<Probe>(&connection) else {
        return false;
    };
    let Ok(manager) =
        globals.bind::<ExtBackgroundEffectManagerV1, _, _>(&queue.handle(), 1..=1, ())
    else {
        return false;
    };
    let mut probe = Probe::default();
    let answered = queue.roundtrip(&mut probe).is_ok();
    manager.destroy();
    answered && probe.blur
}

/// The shell's blurred parts, kept to the settings, the overview and the
/// compositor's window proximity.
pub struct ShellBlur {
    panel: gtk::Widget,
    dash: gtk::Widget,
    quick_settings: gtk::Widget,
    settings: Option<gio::Settings>,
    a11y: Option<gio::Settings>,
    shell: Option<gio::Settings>,
    apps: Option<gio::Settings>,
    style_settings: Option<gio::Settings>,
    /// The windows blurred behind now ([`window_blur`]).
    windows: std::cell::RefCell<WindowBlur>,
    now: Cell<Conditions>,
    shown: Cell<Blurred>,
    /// Whether GTK and the compositor blur, once known. The compositor
    /// offers blur only after its first frame passes renderer admission
    /// (`admit_background_blur`), which a shell starting with blur already
    /// on can beat: a "no" from it is asked again a few times.
    supported: Cell<Option<bool>>,
    /// Compositor probes so far that answered no.
    probes: Cell<u32>,
    me: OnceCell<Weak<Self>>,
    /// The [`css`] rules, once a part was blurred.
    style: OnceCell<gtk::CssProvider>,
}

impl ShellBlur {
    /// Follow the settings for the bar `panel` (the window holding the
    /// bar's center box), the dash's background box `dash` and the quick
    /// settings popover.
    pub fn new(
        panel: &impl IsA<gtk::Widget>,
        dash: &impl IsA<gtk::Widget>,
        quick_settings: &impl IsA<gtk::Widget>,
    ) -> Rc<Self> {
        let blur = Rc::new(Self {
            panel: panel.clone().upcast(),
            dash: dash.clone().upcast(),
            quick_settings: quick_settings.clone().upcast(),
            settings: crate::settings(SCHEMA),
            a11y: crate::settings(A11Y_SCHEMA),
            shell: crate::settings(SHELL_SCHEMA),
            apps: crate::settings(APPS_SCHEMA),
            style_settings: crate::settings(STYLE_SCHEMA),
            windows: Default::default(),
            now: Cell::default(),
            shown: Cell::default(),
            supported: Cell::new(None),
            probes: Cell::new(0),
            me: OnceCell::new(),
            style: OnceCell::new(),
        });
        let weak: Weak<Self> = Rc::downgrade(&blur);
        let _ = blur.me.set(weak.clone());
        if let Some(settings) = &blur.settings {
            let weak = weak.clone();
            settings.connect_changed(None, move |_, _| {
                if let Some(blur) = weak.upgrade() {
                    blur.apply();
                }
            });
        }
        if let Some(style) = &blur.style_settings {
            let weak = weak.clone();
            style.connect_changed(None, move |_, _| {
                if let Some(blur) = weak.upgrade() {
                    blur.apply();
                }
            });
        }
        if let Some(apps) = &blur.apps {
            let weak = weak.clone();
            apps.connect_changed(None, move |_, _| {
                if let Some(blur) = weak.upgrade() {
                    blur.apply();
                }
            });
        }
        if let Some(shell) = &blur.shell {
            for key in [
                "enabled-extensions",
                "disabled-extensions",
                "disable-user-extensions",
            ] {
                let weak = weak.clone();
                shell.connect_changed(Some(key), move |_, _| {
                    if let Some(blur) = weak.upgrade() {
                        blur.apply();
                    }
                });
            }
        }
        if let Some(a11y) = &blur.a11y {
            a11y.connect_changed(Some("high-contrast"), move |_, _| {
                if let Some(blur) = weak.upgrade() {
                    blur.apply();
                }
            });
        }
        blur.apply();
        blur
    }

    /// Blur my Shell's sigma and brightness now, for `SetBlurStyle`.
    pub fn blur_style(&self) -> (u32, u32) {
        blur_style(self.style_settings.as_ref())
    }

    /// The windows blurred behind as a whole now.
    pub fn window_blur(&self) -> WindowBlur {
        self.windows.borrow().clone()
    }

    /// Whether GTK sends blur regions and the compositor blurs: GTK's
    /// answer is final; the compositor's "no" is asked again after 1, 2,
    /// 4, 8 and 16 s, so blur that is on from the session's start comes on
    /// once the compositor admits it.
    fn supported(&self) -> bool {
        if let Some(known) = self.supported.get() {
            return known;
        }
        let gtk = gtk_sends_blur_regions();
        let compositor = gtk && compositor_offers_blur();
        if gtk && compositor {
            self.supported.set(Some(true));
            return true;
        }
        let probes = self.probes.get() + 1;
        self.probes.set(probes);
        if !gtk || probes > 5 {
            eprintln!(
                "tuna-shell-gtk: shell blur unavailable (GTK sends blur regions: {gtk}, compositor offers blur: {compositor}); the shell stays opaque"
            );
            self.supported.set(Some(false));
            return false;
        }
        let weak = self.me.get().cloned();
        gtk::glib::timeout_add_local_once(
            std::time::Duration::from_secs(1 << (probes - 1)),
            move || {
                if let Some(blur) = weak.and_then(|weak| weak.upgrade()) {
                    blur.apply();
                }
            },
        );
        false
    }

    /// The overview opened or closed.
    pub fn set_overview(&self, open: bool) {
        self.update(|now| now.overview = open);
    }

    /// The compositor's `WindowNearPanel`.
    pub fn set_window_near_panel(&self, near: bool) {
        self.update(|now| now.window_near_panel = near);
    }

    fn update(&self, change: impl FnOnce(&mut Conditions)) {
        let mut now = self.now.get();
        change(&mut now);
        if now != self.now.get() {
            self.now.set(now);
            self.apply();
        }
    }

    fn apply(&self) {
        let mut prefs = Prefs::read(self.settings.as_ref());
        prefs.enabled |=
            crate::dock::shell_extension_enabled(self.shell.as_ref(), &[EXTENSION_UUID]);
        let mut now = self.now.get();
        now.high_contrast = self.a11y.as_ref().is_some_and(|a11y| {
            a11y.settings_schema()
                .is_some_and(|s| s.has_key("high-contrast"))
                && a11y.boolean("high-contrast")
        });
        // Windows are blurred by the compositor alone: no GTK support
        // needed, but high contrast keeps them unblurred too.
        let windows = window_blur(self.apps.as_ref(), prefs.enabled && !now.high_contrast);
        if *self.windows.borrow() != windows {
            eprintln!(
                "tuna-shell-gtk: blur behind windows: {:?} all {} except {:?}",
                windows.apps, windows.all, windows.except
            );
            *self.windows.borrow_mut() = windows;
        }
        // Nothing is asked of GTK or the compositor while blur is off.
        now.supported = prefs.enabled && self.supported();
        let blurred = blurred(prefs, now);
        if blurred == self.shown.replace(blurred) {
            return;
        }
        if blurred != Blurred::default() {
            self.style.get_or_init(|| {
                let provider = gtk::CssProvider::new();
                provider.load_from_string(&css());
                if let Some(display) = gtk::gdk::Display::default() {
                    gtk::style_context_add_provider_for_display(
                        &display,
                        &provider,
                        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
                    );
                }
                provider
            });
        }
        for (widget, on) in [
            (&self.panel, blurred.panel),
            (&self.dash, blurred.dash),
            (&self.quick_settings, blurred.quick_settings),
        ] {
            if on {
                widget.add_css_class(BLURRED);
            } else {
                widget.remove_css_class(BLURRED);
            }
        }
        eprintln!(
            "tuna-shell-gtk: shell blur: panel {} dash {} quick settings {}",
            blurred.panel, blurred.dash, blurred.quick_settings
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::{dispatch_until, SettingsFixture};

    const ON: Prefs = Prefs {
        enabled: true,
        panel: true,
        panel_opaque_near_windows: true,
        dash: true,
        quick_settings: true,
    };
    const SUPPORTED: Conditions = Conditions {
        supported: true,
        high_contrast: false,
        overview: false,
        window_near_panel: false,
    };
    const ALL: Blurred = Blurred {
        panel: true,
        dash: true,
        quick_settings: true,
    };

    #[test]
    fn the_default_blurs_nothing_like_gnome_51() {
        assert!(!Prefs::default().enabled);
        assert_eq!(blurred(Prefs::default(), SUPPORTED), Blurred::default());
        assert_eq!(Prefs::read(None), Prefs::default());
    }

    #[test]
    fn enabled_blurs_each_part_its_key_names() {
        assert_eq!(blurred(ON, SUPPORTED), ALL);
        let only_dash = Prefs {
            panel: false,
            quick_settings: false,
            ..ON
        };
        assert_eq!(
            blurred(only_dash, SUPPORTED),
            Blurred {
                dash: true,
                ..Blurred::default()
            }
        );
    }

    #[test]
    fn high_contrast_or_no_support_keeps_the_shell_opaque() {
        let high_contrast = Conditions {
            high_contrast: true,
            ..SUPPORTED
        };
        assert_eq!(blurred(ON, high_contrast), Blurred::default());
        assert_eq!(blurred(ON, Conditions::default()), Blurred::default());
    }

    #[test]
    fn a_window_near_the_bar_or_the_overview_makes_the_bar_opaque() {
        let near = Conditions {
            window_near_panel: true,
            ..SUPPORTED
        };
        assert_eq!(
            blurred(ON, near),
            Blurred {
                panel: false,
                ..ALL
            }
        );
        // Without the proximity key the bar stays blurred next to windows.
        let always = Prefs {
            panel_opaque_near_windows: false,
            ..ON
        };
        assert_eq!(blurred(always, near), ALL);
        // The overview draws the bar see-through, never blurred.
        let overview = Conditions {
            overview: true,
            ..SUPPORTED
        };
        assert_eq!(
            blurred(always, overview),
            Blurred {
                panel: false,
                ..ALL
            }
        );
    }

    #[test]
    fn the_installed_schema_blurs_blueshell_and_ghostty_once_blur_is_on() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let apps = fixture.settings(APPS_SCHEMA);
        assert_eq!(
            apps.path().unwrap().as_str(),
            "/org/gnome/shell/extensions/blur-my-shell/applications/"
        );
        // Off with the shell blur, GNOME 51's default.
        assert_eq!(window_blur(Some(&apps), false), WindowBlur::default());
        assert_eq!(window_blur(None, true), WindowBlur::default());
        assert_eq!(
            window_blur(Some(&apps), true),
            WindowBlur {
                apps: vec![
                    "org.tunaos.blueshell".into(),
                    "com.mitchellh.ghostty".into()
                ],
                all: false,
                except: vec!["Plank".into(), "Conky".into()],
            }
        );
        apps.set_boolean("enable-all", true).unwrap();
        assert!(window_blur(Some(&apps), true).all);
        apps.set_boolean("blur", false).unwrap();
        assert_eq!(window_blur(Some(&apps), true), WindowBlur::default());
        // Blur my Shell's own types, so its values read the same here.
        let schema = apps.settings_schema().unwrap();
        for (name, ty) in [
            ("blur", "b"),
            ("enable-all", "b"),
            ("whitelist", "as"),
            ("blacklist", "as"),
        ] {
            assert_eq!(schema.key(name).value_type().as_str(), ty, "{name}");
        }
    }

    #[test]
    fn sigma_and_brightness_default_to_mutters_look_and_are_bounded() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let style = fixture.settings(STYLE_SCHEMA);
        assert_eq!(
            style.path().unwrap().as_str(),
            "/org/gnome/shell/extensions/blur-my-shell/"
        );
        assert_eq!(blur_style(Some(&style)), (12, 1000));
        assert_eq!(blur_style(None), (12, 1000));
        style.set_int("sigma", 30).unwrap();
        style.set_double("brightness", 0.6).unwrap();
        assert_eq!(blur_style(Some(&style)), (30, 600));
        // The schema allows sigma up to 200; the radius stops at 200.
        style.set_int("sigma", 150).unwrap();
        style.set_double("brightness", 1.0).unwrap();
        assert_eq!(blur_style(Some(&style)), (100, 1000));
        // Out of the schema's range is refused, as Blur my Shell's are.
        assert!(style.set_double("brightness", 9.0).is_err());
        let schema = style.settings_schema().unwrap();
        assert_eq!(schema.key("sigma").value_type().as_str(), "i");
        assert_eq!(schema.key("brightness").value_type().as_str(), "d");
    }

    #[test]
    fn enabling_blur_my_shell_in_gnome_shell_counts() {
        let fixture = SettingsFixture::new(
            r#"<schemalist>
  <schema id="org.gnome.shell" path="/org/gnome/shell/">
    <key name="enabled-extensions" type="as"><default>[]</default></key>
    <key name="disabled-extensions" type="as"><default>[]</default></key>
    <key name="disable-user-extensions" type="b"><default>false</default></key>
  </schema>
</schemalist>"#,
        );
        let shell = fixture.settings("org.gnome.shell");
        let on = |shell: &gio::Settings| {
            crate::dock::shell_extension_enabled(Some(shell), &[EXTENSION_UUID])
        };
        assert!(!on(&shell));
        shell
            .set_strv("enabled-extensions", [EXTENSION_UUID])
            .unwrap();
        assert!(on(&shell));
        shell.set_boolean("disable-user-extensions", true).unwrap();
        assert!(!on(&shell));
    }

    #[test]
    fn the_installed_schema_reads_live_with_the_defaults() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let settings = fixture.settings(SCHEMA);
        assert_eq!(Prefs::read(Some(&settings)), Prefs::default());
        let changed = Rc::new(Cell::new(false));
        let seen = changed.clone();
        settings.connect_changed(None, move |_, _| seen.set(true));
        settings.set_boolean("enabled", true).unwrap();
        settings.set_boolean("quick-settings", false).unwrap();
        dispatch_until(&glib::MainContext::default(), || changed.get());
        assert_eq!(
            Prefs::read(Some(&settings)),
            Prefs {
                enabled: true,
                quick_settings: false,
                ..Prefs::default()
            }
        );
    }

    /// The rules ask GTK for a region-sized blur on exactly the classes
    /// [`ShellBlur`] sets.
    #[test]
    fn the_rules_send_regions_for_the_blurred_classes() {
        const { assert!(RADIUS_PX >= 20) };
        let css = css();
        assert_eq!(css.matches("backdrop-filter: blur(24px);").count(), 3);
        for selector in [
            "window.tuna-panel.tuna-blur > box {",
            ".overview-dash.tuna-blur {",
            "popover.tuna-qs.tuna-blur > contents {",
        ] {
            assert!(css.contains(selector), "{selector}");
        }
        assert!(css.contains("background-color: rgba(0, 0, 0, 0.72);"));
    }

    /// The declarations of `selector`'s rule in the shell stylesheet.
    fn style_rule(selector: &str) -> &'static str {
        let css = include_str!("style.css");
        let start = css
            .find(&format!("\n{selector} {{"))
            .unwrap_or_else(|| panic!("no rule {selector}"));
        let body = &css[start..];
        let open = body.find('{').expect("rule opens") + 1;
        let close = body.find('}').expect("rule closes");
        &body[open..close]
    }

    /// The dash's icons draw nothing over the dash's own background
    /// unless highlighted, and highlight with white overlays: an opaque
    /// icon fill showed as a highlighted square behind every icon once
    /// the dash went translucent under the blur (#1874).
    #[test]
    fn dash_icons_draw_no_fill_over_the_translucent_dash() {
        let rest = style_rule(".overview-dash .dash-tile .overview-icon");
        assert!(
            rest.contains("background-color: transparent;"),
            "dash icon fill: {rest}"
        );
        for selector in [
            ".overview-dash .dash-tile:hover .overview-icon",
            ".overview-dash .dash-tile:checked .overview-icon",
            ".overview-dash .dash-tile.menu-open .overview-icon",
        ] {
            let rule = style_rule(selector);
            assert!(
                rule.contains("background-color: rgba(255, 255, 255, 0."),
                "{selector} is not a white overlay: {rule}"
            );
        }
    }

    fn linear(channel: f64) -> f64 {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    }

    /// WCAG relative luminance of an sRGB colour (0-1 channels).
    fn luminance(rgb: [f64; 3]) -> f64 {
        0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
    }

    fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// `rgb` at `alpha` over `under`, blended in sRGB as GTK and the
    /// compositor blend 8-bit surfaces.
    fn over(rgb: [f64; 3], alpha: f64, under: [f64; 3]) -> [f64; 3] {
        [0, 1, 2].map(|i| rgb[i] * alpha + under[i] * (1.0 - alpha))
    }

    fn tinted(tint: Tint, under: [f64; 3]) -> [f64; 3] {
        over(tint.rgb.map(|c| f64::from(c) / 255.0), tint.alpha, under)
    }

    /// The worst backdrop for white text: a white wallpaper, which the
    /// blur and Mutter's saturation leave white.
    const WHITE: [f64; 3] = [1.0; 3];

    #[test]
    fn white_text_keeps_wcag_aa_over_a_white_backdrop() {
        let bar = tinted(PANEL_TINT, WHITE);
        assert!(contrast(WHITE, bar) >= 4.5, "{}", contrast(WHITE, bar));
        for highlight in PANEL_HIGHLIGHTS {
            let button = over(WHITE, highlight, bar);
            let ratio = contrast(WHITE, button);
            assert!(ratio >= 4.5, "highlight {highlight}: {ratio}");
        }
        for tint in [QUICK_SETTINGS_TINT, QUICK_SETTINGS_DIMMED_TINT] {
            let ratio = contrast(WHITE, tinted(tint, WHITE));
            assert!(ratio >= 4.5, "{tint:?}: {ratio}");
        }
        // The dash holds icons, no text: its running dots (#fafafb) keep
        // WCAG's 3:1 for graphics.
        let dot = [0xfa, 0xfa, 0xfb].map(|c: u8| f64::from(c) / 255.0);
        let ratio = contrast(dot, tinted(DASH_TINT, WHITE));
        assert!(ratio >= 3.0, "dash dot: {ratio}");
    }
}
