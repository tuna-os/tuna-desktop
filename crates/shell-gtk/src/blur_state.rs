//! What Tuna's shell blur does without a toolkit (blur.rs): its settings
//! and Blur my Shell's, which parts are blurred now, the colours that keep
//! text readable over the blur, and what the compositor is told. The shell
//! draws the parts ([`ShellBlur::new`]).

use gio::prelude::*;
use std::cell::{Cell, OnceCell};
use std::rc::{Rc, Weak};

use tuna_shell_control::features::lock_effects::LockEffects;

use crate::{NAME, TOOLKIT};

/// Tuna's shell blur settings.
pub const SCHEMA: &str = "org.tuna.shell.blur";

/// Blur my Shell's UUID: enabled in GNOME Shell's extension list (as the
/// Extensions app leaves it), it turns the blur on like `enabled`.
pub const EXTENSION_UUID: &str = "blur-my-shell@aunetx";

/// GNOME Shell's extension list.
pub const SHELL_SCHEMA: &str = "org.gnome.shell";

/// Blur my Shell's `applications` component, at the extension's dconf
/// path: which windows the compositor blurs behind as a whole.
pub const APPS_SCHEMA: &str = "org.tuna.shell.blur-my-shell.applications";

/// Blur my Shell's root keys (`sigma`, `brightness`, `power-saver`), at the
/// extension's dconf path.
pub const STYLE_SCHEMA: &str = "org.tuna.shell.blur-my-shell";

/// Blur my Shell's parts, at their dconf paths: their `blur` switches and
/// pipelines (blur_my_shell.rs).
pub const PANEL_SCHEMA: &str = "org.tuna.shell.blur-my-shell.panel";

pub const DASH_SCHEMA: &str = "org.tuna.shell.blur-my-shell.dash-to-dock";

pub const POPUP_SCHEMA: &str = "org.tuna.shell.blur-my-shell.popup";

pub const APPFOLDER_SCHEMA: &str = "org.tuna.shell.blur-my-shell.appfolder";

pub const OVERVIEW_SCHEMA: &str = "org.tuna.shell.blur-my-shell.overview";

pub const LOCKSCREEN_SCHEMA: &str = "org.tuna.shell.blur-my-shell.lockscreen";

/// Which parts are clear glass while blurred: no tint, and always the live
/// scene. Only Runa follows the keys ([`ShellBlur::transparent`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transparent {
    pub panel: bool,
    /// The dock and the overview's dash, which are one part.
    pub dock: bool,
}

/// GNOME's `color-scheme`: Blur my Shell's light or dark pipelines.
pub const INTERFACE_SCHEMA: &str = "org.gnome.desktop.interface";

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
pub const A11Y_SCHEMA: &str = "org.gnome.desktop.a11y.interface";

/// An sRGB colour, 0-255 channels, with its alpha.
#[derive(Clone, Copy, Debug)]
pub struct Tint {
    pub rgb: [u8; 3],
    pub alpha: f64,
}

impl Tint {
    pub fn css(self) -> String {
        let [r, g, b] = self.rgb;
        format!("rgba({r}, {g}, {b}, {})", self.alpha)
    }

    /// The alpha that keeps, over the worst backdrop at `brightness`
    /// (white times it), every channel at most `limit` (sRGB, 0-1).
    pub fn alpha_within(self, brightness: f64, limit: [f64; 3]) -> f64 {
        (0..3)
            .map(|i| {
                let tint = f64::from(self.rgb[i]) / 255.0;
                if brightness <= limit[i] || brightness <= tint {
                    0.0
                } else {
                    (brightness - limit[i]) / (brightness - tint)
                }
            })
            .fold(0.0, f64::max)
            .clamp(0.0, 1.0)
    }

    /// This tint over a backdrop Blur my Shell's `brightness` dims: the
    /// alpha that keeps the worst case (a white wallpaper, times
    /// `brightness`) exactly as dark as this tint leaves white, so every
    /// contrast the [`tests`] hold at brightness 1 holds at any.
    pub fn over_brightness(self, brightness: f64) -> Tint {
        let limit = self
            .rgb
            .map(|c| f64::from(c) / 255.0 * self.alpha + (1.0 - self.alpha));
        Tint {
            alpha: round3(self.alpha_within(brightness, limit)),
            ..self
        }
    }
}

/// `v` up to the next thousandth (never under it, so the contrast holds),
/// ignoring float noise below that.
pub fn round3(v: f64) -> f64 {
    ((v * 1000.0 - 1e-6).ceil() / 1000.0).max(0.0)
}

/// sRGB channel (0-1) of the grey whose WCAG luminance is `luminance`.
pub fn grey_of_luminance(luminance: f64) -> f64 {
    let luminance = luminance.clamp(0.0, 1.0);
    if luminance <= 0.0031308 {
        luminance * 12.92
    } else {
        1.055 * luminance.powf(1.0 / 2.4) - 0.055
    }
}

/// The dash's running dots (#fafafb).
pub const DOT: [u8; 3] = [0xfa, 0xfa, 0xfb];

/// The dash's tint under Blur my Shell's transparent dock style
/// (`style-dash-to-dock` 0): only what keeps the running dots at WCAG's
/// 3:1 over the worst backdrop at `brightness`, often nothing.
pub fn transparent_dash(brightness: f64) -> Tint {
    let dot = DOT.map(|c| f64::from(c) / 255.0);
    let linear = |c: f64| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let dot_luminance = 0.2126 * linear(dot[0]) + 0.7152 * linear(dot[1]) + 0.0722 * linear(dot[2]);
    // Contrast (L1 + 0.05) / (L2 + 0.05) >= 3, with a little margin.
    let limit = grey_of_luminance((dot_luminance + 0.05) / 3.0 - 0.05) - 0.01;
    Tint {
        alpha: round3(DASH_TINT.alpha_within(brightness, [limit; 3])),
        ..DASH_TINT
    }
}

/// The bar's colour over the blur: GNOME's black (#panel), at 72%.
pub const PANEL_TINT: Tint = Tint {
    rgb: [0, 0, 0],
    alpha: 0.72,
};

/// The bar buttons' white highlights over the blur: hover or keyboard
/// focus, open, open and hovered. GNOME's 17%, 28% and 32% over its black
/// bar would leave white text under 4.5:1 over a bright backdrop.
pub const PANEL_HIGHLIGHTS: [f64; 3] = [0.12, 0.18, 0.22];

/// The dash's #38383b (#dash .dash-background) at 60%.
pub const DASH_TINT: Tint = Tint {
    rgb: [0x38, 0x38, 0x3b],
    alpha: 0.6,
};

/// Quick settings' #36363a at 80%, and its 60%-brightness #202023 under an
/// open toggle menu (quickSettings.js `_setDimmed`).
pub const QUICK_SETTINGS_TINT: Tint = Tint {
    rgb: [0x36, 0x36, 0x3a],
    alpha: 0.8,
};

pub const QUICK_SETTINGS_DIMMED_TINT: Tint = Tint {
    rgb: [0x20, 0x20, 0x23],
    alpha: 0.8,
};

/// Menus and the date menu (.popup-menu-content's #36363a), and the
/// shell's dialogs (.modal-dialog's), at 80%.
pub const MENU_TINT: Tint = Tint {
    rgb: [0x36, 0x36, 0x3a],
    alpha: 0.8,
};

/// Notification banners' #54545a (.message), at 85%: a lighter card
/// needs more of itself to keep white text at 4.5:1.
pub const BANNER_TINT: Tint = Tint {
    rgb: [0x54, 0x54, 0x5a],
    alpha: 0.85,
};

/// OSDs', the resize popup's and the Alt+Tab switcher's #2e2e33
/// (%osd_panel), at 80%.
pub const OSD_TINT: Tint = Tint {
    rgb: [0x2e, 0x2e, 0x33],
    alpha: 0.8,
};

/// IBus candidates' #36363a.
pub const CANDIDATE_TINT: Tint = Tint {
    rgb: [0x36, 0x36, 0x3a],
    alpha: 0.8,
};

/// The on-screen keyboard's #2e2e33.
pub const KEYBOARD_TINT: Tint = Tint {
    rgb: [0x2e, 0x2e, 0x33],
    alpha: 0.8,
};

/// The screenshot UI panel's #2e2e33 (.screenshot-ui-panel), at 80%. Never
/// thinned by [`Tint::over_brightness`]: outside screencast mode the panel
/// sits over the frozen screen its own window paints, so GTK blurs that
/// picture itself and the compositor's pipeline does not darken it. A
/// thinner tint would take white text under 4.5:1.
pub const SCREENSHOT_TINT: Tint = Tint {
    rgb: [0x2e, 0x2e, 0x33],
    alpha: 0.8,
};

/// The screenshot panel's largest corner radius: half its 168px height
/// (screenshot_ui.rs).
pub const SCREENSHOT_RADIUS_MAX: i32 = 84;

/// The app folder dialog's #38383b, at 80%.
pub const FOLDER_TINT: Tint = Tint {
    rgb: [0x38, 0x38, 0x3b],
    alpha: 0.8,
};

/// How the blurred parts look besides what is blurred: the brightness the
/// compositor multiplies each part's backdrop by (its own pipeline's, as
/// `SetBlurPartStyle` carries it), Blur my Shell's transparent dock style
/// and its screenshot panel's corners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub panel: f64,
    /// The overview's dash and the dock.
    pub dash: f64,
    /// Every pop-up, quick settings among them.
    pub popup: f64,
    pub app_folder: f64,
    pub dash_transparent: bool,
    /// The parts with no tint at all.
    pub clear: Transparent,
    /// `screenshot-corner-radius`, logical pixels.
    pub screenshot_radius: i32,
}

impl Default for Look {
    /// Mutter's blur, GNOME's colours.
    fn default() -> Self {
        Self {
            panel: 1.0,
            dash: 1.0,
            popup: 1.0,
            app_folder: 1.0,
            dash_transparent: false,
            clear: Transparent::default(),
            screenshot_radius: 32,
        }
    }
}

/// The shell's pop-ups, each as Blur my Shell's popup component names
/// it (`blur-menus`, `blur-calendar`, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Popups {
    pub menus: bool,
    pub calendar: bool,
    pub notifications: bool,
    pub osds: bool,
    pub switchers: bool,
    pub dialogs: bool,
    /// The dimmed screen behind the dialogs (`blur-behind-dialogs`).
    pub dialog_backdrops: bool,
    pub candidates: bool,
    pub keyboard: bool,
    /// The screenshot UI's panel (`blur-screenshot`).
    pub screenshot: bool,
    /// The size over a window being resized (`blur-resize-popups`).
    pub resize: bool,
}

impl Popups {
    pub const ALL: Self = Self {
        menus: true,
        calendar: true,
        notifications: true,
        osds: true,
        switchers: true,
        dialogs: true,
        dialog_backdrops: true,
        candidates: true,
        keyboard: true,
        screenshot: true,
        resize: true,
    };
    pub const NONE: Self = Self {
        menus: false,
        calendar: false,
        notifications: false,
        osds: false,
        switchers: false,
        dialogs: false,
        dialog_backdrops: false,
        candidates: false,
        keyboard: false,
        screenshot: false,
        resize: false,
    };

    fn and(self, on: bool) -> Self {
        Self {
            menus: on && self.menus,
            calendar: on && self.calendar,
            notifications: on && self.notifications,
            osds: on && self.osds,
            switchers: on && self.switchers,
            dialogs: on && self.dialogs,
            dialog_backdrops: on && self.dialog_backdrops,
            candidates: on && self.candidates,
            keyboard: on && self.keyboard,
            screenshot: on && self.screenshot,
            resize: on && self.resize,
        }
    }
}

impl Default for Popups {
    fn default() -> Self {
        Self::NONE
    }
}

/// The [`SCHEMA`] keys, with Blur my Shell's switches folded in
/// ([`Prefs::with_blur_my_shell`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub enabled: bool,
    pub panel: bool,
    pub panel_opaque_near_windows: bool,
    pub dash: bool,
    pub quick_settings: bool,
    /// `popups`, and which of them Blur my Shell's switches leave on.
    pub popups: Popups,
    pub app_folder: bool,
    pub overview: bool,
    /// Blur my Shell's `lockscreen blur`; Tuna has no key of its own.
    pub lockscreen: bool,
    /// Tuna's `transparent` keys, from schemas of their own.
    pub transparent: Transparent,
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
            popups: Popups::ALL,
            app_folder: true,
            overview: true,
            lockscreen: true,
            transparent: Transparent::default(),
        }
    }
}

/// Blur my Shell's settings for each part, where the extension keeps
/// them (blur_my_shell.rs).
#[derive(Clone, Default)]
pub struct BlurMyShell {
    pub panel: Option<gio::Settings>,
    pub dash: Option<gio::Settings>,
    pub popup: Option<gio::Settings>,
    pub appfolder: Option<gio::Settings>,
    pub overview: Option<gio::Settings>,
    pub lockscreen: Option<gio::Settings>,
}

impl BlurMyShell {
    fn open() -> Self {
        Self {
            panel: crate::settings(PANEL_SCHEMA),
            dash: crate::settings(DASH_SCHEMA),
            popup: crate::settings(POPUP_SCHEMA),
            appfolder: crate::settings(APPFOLDER_SCHEMA),
            overview: crate::settings(OVERVIEW_SCHEMA),
            lockscreen: crate::settings(LOCKSCREEN_SCHEMA),
        }
    }

    fn all(&self) -> impl Iterator<Item = &gio::Settings> {
        [
            &self.panel,
            &self.dash,
            &self.popup,
            &self.appfolder,
            &self.overview,
            &self.lockscreen,
        ]
        .into_iter()
        .flatten()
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
            popups: Popups::ALL.and(key("popups", true)),
            app_folder: key("app-folder", defaults.app_folder),
            overview: key("overview", defaults.overview),
            lockscreen: defaults.lockscreen,
            transparent: defaults.transparent,
        }
    }

    /// These keys with Blur my Shell's switches for the same parts: a
    /// part stays blurred only if the extension's `blur` (and for a
    /// pop-up its `blur-*`) is on too, as it would be in GNOME.
    pub fn with_blur_my_shell(self, bms: &BlurMyShell) -> Self {
        use crate::blur_my_shell::switch;
        let popup = bms.popup.as_ref();
        let popups = switch(popup, "blur");
        Self {
            panel: self.panel && switch(bms.panel.as_ref(), "blur"),
            dash: self.dash && switch(bms.dash.as_ref(), "blur"),
            quick_settings: self.quick_settings && popups && switch(popup, "blur-quick-settings"),
            popups: Popups {
                menus: self.popups.menus && switch(popup, "blur-menus"),
                calendar: self.popups.calendar && switch(popup, "blur-calendar"),
                notifications: self.popups.notifications && switch(popup, "blur-notifications"),
                osds: self.popups.osds && switch(popup, "blur-osds"),
                switchers: self.popups.switchers && switch(popup, "blur-switchers"),
                dialogs: self.popups.dialogs && switch(popup, "blur-dialogs"),
                dialog_backdrops: self.popups.dialog_backdrops
                    && switch(popup, "blur-behind-dialogs"),
                candidates: self.popups.candidates && switch(popup, "blur-candidates"),
                keyboard: self.popups.keyboard && switch(popup, "blur-keyboard"),
                screenshot: self.popups.screenshot && switch(popup, "blur-screenshot"),
                resize: self.popups.resize && switch(popup, "blur-resize-popups"),
            }
            .and(popups),
            app_folder: self.app_folder && switch(bms.appfolder.as_ref(), "blur"),
            overview: self.overview && switch(bms.overview.as_ref(), "blur"),
            lockscreen: self.lockscreen && switch(bms.lockscreen.as_ref(), "blur"),
            ..self
        }
    }
}

/// Whether the Power Saver profile (`power_saver`: it is active) turns
/// every blur off: Blur my Shell's root `power-saver` key, on by default.
pub fn power_saver_stops_blur(style: Option<&gio::Settings>, power_saver: bool) -> bool {
    power_saver && crate::blur_my_shell::switch(style, "power-saver")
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
    /// The power profile is power-saver. It counts through
    /// [`Prefs::enabled`] ([`ShellBlur::prefs`]), as it stops every blur.
    pub power_saver: bool,
}

/// Which parts are blurred.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Blurred {
    pub panel: bool,
    pub dash: bool,
    pub quick_settings: bool,
    pub popups: Popups,
    pub app_folder: bool,
}

/// The parts `prefs` blurs under `now`.
pub fn blurred(prefs: Prefs, now: Conditions) -> Blurred {
    let on = prefs.enabled && now.supported && !now.high_contrast;
    Blurred {
        panel: on
            && prefs.panel
            && !now.overview
            && !(prefs.panel_opaque_near_windows
                && !prefs.transparent.panel
                && now.window_near_panel),
        dash: on && prefs.dash,
        quick_settings: on && prefs.quick_settings,
        popups: prefs.popups.and(on),
        app_folder: on && prefs.app_folder,
    }
}

/// Whether the compositor draws the overview's backdrop blurred: the
/// compositor blurs the wallpaper itself, so GTK's support is not
/// needed, but high contrast keeps GNOME's flat backdrop.
pub fn overview_blurred(prefs: Prefs, high_contrast: bool) -> bool {
    prefs.enabled && prefs.overview && !high_contrast
}

/// The lock background's blur for `SetLockBlur` (sigma, brightness in
/// thousandths): the pipeline of Blur my Shell's `lockscreen` part, in the
/// `dark` or light style. `None` keeps GNOME 51's own look: with the blur
/// or the part's switch off, under high contrast, or without pipelines.
/// Never the root `sigma` and `brightness`, whose defaults in Tuna would
/// brighten the lock screen. The compositor blurs the wallpaper itself, so
/// GTK's support is not needed.
pub fn lock_blur(
    prefs: Prefs,
    high_contrast: bool,
    root: Option<&gio::Settings>,
    lockscreen: Option<&gio::Settings>,
    dark: bool,
) -> Option<(u32, u32)> {
    if !prefs.enabled || !prefs.lockscreen || high_contrast {
        return None;
    }
    crate::blur_my_shell::part_blur(root, lockscreen, dark).map(|pipeline| pipeline.wire())
}

/// The lock background's colour, noise and luminosity (the `lock_effects`
/// feature): the same pipeline's as [`lock_blur`], and neutral whenever that
/// is `None`.
pub fn lock_effects(
    prefs: Prefs,
    high_contrast: bool,
    root: Option<&gio::Settings>,
    lockscreen: Option<&gio::Settings>,
    dark: bool,
) -> LockEffects {
    if lock_blur(prefs, high_contrast, root, lockscreen, dark).is_none() {
        return LockEffects::NEUTRAL;
    }
    crate::blur_my_shell::part_blur(root, lockscreen, dark).map_or(LockEffects::NEUTRAL, |p| {
        LockEffects {
            color_rgba_milli: p.effects.color_rgba_milli,
            blend_mode: p.effects.blend_mode,
            noise_milli: p.effects.noise_milli,
            saturation_milli: p.effects.saturation_milli,
        }
    })
}

/// Whether the compositor offers ext-background-effect-v1 with the blur
/// capability, asked once on a connection of its own (GDK binds the
/// global but keeps its capabilities to itself).
pub fn compositor_offers_blur() -> bool {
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

/// Blur my Shell's overview component styles (`style-components`): the
/// search entry, the dash and the app grid's folders over the overview's
/// blurred backdrop. The looks are Tuna's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverviewStyle {
    Light,
    Dark,
    Transparent,
}

/// The colours of one [`OverviewStyle`].
#[derive(Clone, Copy, Debug)]
pub struct OverviewPalette {
    /// Text and icons.
    pub text: [u8; 3],
    /// The search entry, the dash and folders at rest.
    pub fill: Tint,
    /// The search entry and folders under the pointer.
    pub hover: Tint,
    /// The search entry while typing.
    pub typing: Tint,
    /// The dash's hover and checked overlays: colour and alphas.
    pub highlight: ([u8; 3], [f64; 2]),
    /// The focus and urgent launcher rings, where style.css's would not
    /// show.
    pub rings: Option<([u8; 3], [u8; 3])>,
}

/// White, the text of the dark overview styles.
const LIGHT_TEXT: [u8; 3] = [0xff; 3];
/// The text of the light overview style.
const DARK_TEXT: [u8; 3] = [0x22, 0x22, 0x26];

impl OverviewStyle {
    /// The colours over a backdrop at the overview's `brightness`. The dark
    /// styles thin with it ([`Tint::over_brightness`]); the light style's
    /// worst backdrop is black, which no brightness changes.
    pub fn palette(self, brightness: f64) -> OverviewPalette {
        let tint = |rgb, alpha| Tint { rgb, alpha };
        match self {
            Self::Light => OverviewPalette {
                text: DARK_TEXT,
                fill: tint([0xfa, 0xfa, 0xfb], 0.75),
                hover: tint([0xe6, 0xe6, 0xea], 0.8),
                typing: tint([0xff, 0xff, 0xff], 0.85),
                highlight: (DARK_TEXT, [0.08, 0.14]),
                rings: Some(([0x1a, 0x5f, 0xb4], [0xa0, 0x40, 0x00])),
            },
            Self::Dark | Self::Transparent => {
                let [fill, hover, typing] = if self == Self::Dark {
                    [
                        tint([0x1e, 0x1e, 0x22], 0.75),
                        tint([0x36, 0x36, 0x3c], 0.8),
                        tint([0x2a, 0x2c, 0x34], 0.82),
                    ]
                } else {
                    // 0.54 black is the least that keeps white text at
                    // 4.5:1 over white; a clear fill would not.
                    [
                        tint([0, 0, 0], 0.54),
                        tint([0, 0, 0], 0.62),
                        tint([0, 0, 0], 0.66),
                    ]
                }
                .map(|t| t.over_brightness(brightness));
                OverviewPalette {
                    text: LIGHT_TEXT,
                    fill,
                    hover,
                    typing,
                    highlight: (LIGHT_TEXT, [0.06, 0.1]),
                    rings: None,
                }
            }
        }
    }
}

/// The component style to draw now: only in the open overview, while its
/// backdrop is blurred ([`overview_blurred`]) and Blur my Shell's
/// `override-overview-component-style` is on. Automatic, and any value out
/// of range, follows the style: `dark`, or light.
pub fn overview_style(
    prefs: Prefs,
    now: Conditions,
    overview: Option<&gio::Settings>,
    dark: bool,
) -> Option<OverviewStyle> {
    use crate::blur_my_shell::{style_components, switch};
    if !now.overview
        || !overview_blurred(prefs, now.high_contrast)
        || !switch(overview, "override-overview-component-style")
    {
        return None;
    }
    Some(match style_components(overview) {
        0 => OverviewStyle::Light,
        1 => OverviewStyle::Dark,
        2 => OverviewStyle::Transparent,
        _ if dark => OverviewStyle::Dark,
        _ => OverviewStyle::Light,
    })
}

/// Whether the component styles reach the dash: not one Tuna's `dash` key
/// or Blur my Shell's `dash-to-dock blur` leaves unblurred, nor one made
/// transparent (`style-dash-to-dock` 0), whose tint the parts' rules draw
/// for its white dots.
pub fn styles_dash(prefs: Prefs, transparent: bool) -> bool {
    prefs.dash && !transparent && !prefs.transparent.dock
}

/// The overview's components as they are drawn now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverviewComponents {
    pub style: OverviewStyle,
    /// The brightness of the backdrop behind them (1 is unchanged).
    pub brightness: f64,
    /// The style reaches the dash too ([`styles_dash`]).
    pub dash: bool,
}

/// Draws the parts.
pub type Paint = Box<dyn Fn(&Blurred, Look, Option<OverviewComponents>)>;

/// The shell's blurred parts, kept to the settings, the overview and the
/// compositor's window proximity.
pub struct ShellBlur {
    /// Whether the toolkit sends blur regions.
    pub toolkit: fn() -> bool,
    /// Draws the parts, told of every change ([`Self::apply`]).
    pub paint: Paint,
    pub settings: Option<gio::Settings>,
    pub a11y: Option<gio::Settings>,
    pub shell: Option<gio::Settings>,
    pub apps: Option<gio::Settings>,
    pub style_settings: Option<gio::Settings>,
    /// Blur my Shell's parts: their switches and pipelines.
    pub bms: BlurMyShell,
    /// GNOME's `color-scheme`, for Blur my Shell's light or dark pipeline.
    pub interface: Option<gio::Settings>,
    /// The overview's blurred backdrop now, as `SetOverviewBlur` carries
    /// it (sigma, brightness in thousandths), or `None`.
    pub overview: Cell<Option<(u32, u32)>>,
    /// The lock background's blur now ([`lock_blur`]).
    pub lock: Cell<Option<(u32, u32)>>,
    pub lock_effects: Cell<LockEffects>,
    /// The windows blurred behind now ([`window_blur`]).
    pub windows: std::cell::RefCell<WindowBlur>,
    pub now: Cell<Conditions>,
    /// The parts to draw clear, as the shell's keys say; follow a change
    /// with [`Self::apply`].
    pub transparent: Cell<Transparent>,
    pub shown: Cell<Blurred>,
    /// Whether the toolkit and the compositor blur, once known. The compositor
    /// offers blur only after its first frame passes renderer admission
    /// (`admit_background_blur`), which a shell starting with blur already
    /// on can beat: a "no" from it is asked again a few times.
    pub supported: Cell<Option<bool>>,
    /// Compositor probes so far that answered no.
    pub probes: Cell<u32>,
    pub me: OnceCell<Weak<Self>>,
    /// The overview components' style now ([`overview_style`]).
    pub components: Cell<Option<OverviewStyle>>,
    /// What follows a settings change ([`ShellBlur::watch`]).
    pub on_settings: std::cell::RefCell<Option<Rc<dyn Fn()>>>,
}

impl ShellBlur {
    /// Follow the settings, for a shell whose toolkit sends blur regions
    /// (`toolkit`, asked once blur is on) and which draws the parts with
    /// `paint`, called at once and after every change.
    pub fn new(toolkit: fn() -> bool, paint: Paint) -> Rc<Self> {
        let blur = Rc::new(Self {
            toolkit,
            paint,
            settings: crate::settings(SCHEMA),
            a11y: crate::settings(A11Y_SCHEMA),
            shell: crate::settings(SHELL_SCHEMA),
            apps: crate::settings(APPS_SCHEMA),
            style_settings: crate::settings(STYLE_SCHEMA),
            bms: BlurMyShell::open(),
            interface: crate::settings(INTERFACE_SCHEMA),
            overview: Cell::new(None),
            lock: Cell::new(None),
            lock_effects: Cell::default(),
            windows: Default::default(),
            now: Cell::default(),
            transparent: Cell::default(),
            shown: Cell::default(),
            supported: Cell::new(None),
            probes: Cell::new(0),
            me: OnceCell::new(),
            components: Cell::new(None),
            on_settings: Default::default(),
        });
        blur.follow();
        blur.apply();
        blur
    }

    /// Apply every change to the settings the blur reads.
    pub fn follow(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let _ = self.me.set(weak.clone());
        let watch = |settings: &gio::Settings, key: Option<&str>| {
            let weak = weak.clone();
            settings.connect_changed(key, move |_, _| {
                if let Some(blur) = weak.upgrade() {
                    blur.settings_changed();
                }
            });
        };
        for settings in [&self.settings, &self.style_settings, &self.apps]
            .into_iter()
            .flatten()
        {
            watch(settings, None);
        }
        for part in self.bms.all() {
            watch(part, None);
        }
        if let Some(interface) = &self.interface {
            watch(interface, Some("color-scheme"));
        }
        if let Some(shell) = &self.shell {
            for key in [
                "enabled-extensions",
                "disabled-extensions",
                "disable-user-extensions",
            ] {
                watch(shell, Some(key));
            }
        }
        if let Some(a11y) = &self.a11y {
            watch(a11y, Some("high-contrast"));
        }
    }

    /// Call `f` after each settings change: what the compositor draws
    /// with (styles, pipelines, blurred windows) reaches it from the
    /// shell's sync, and a settings change brings no compositor frame.
    pub fn watch(&self, f: Rc<dyn Fn()>) {
        *self.on_settings.borrow_mut() = Some(f);
    }

    fn settings_changed(&self) {
        self.apply();
        let after = self.on_settings.borrow().clone();
        if let Some(after) = after {
            after();
        }
    }

    /// Blur my Shell's sigma and brightness now, for `SetBlurStyle` (the
    /// look of a part never sent with `SetBlurPartStyle`): the top bar's
    /// pipeline's blur when the extension has pipelines, else the root
    /// `sigma` and `brightness`.
    pub fn blur_style(&self) -> (u32, u32) {
        self.part_style(self.bms.panel.as_ref())
    }

    /// The top bar's pipeline's colour, noise and luminosity, for
    /// `SetBlurEffects`, the same fallback; neutral without pipelines.
    pub fn blur_effects(&self) -> tuna_shell_control::BlurEffects {
        let dark = crate::blur_my_shell::dark_style(self.interface.as_ref());
        crate::blur_my_shell::part_blur(self.style_settings.as_ref(), self.bms.panel.as_ref(), dark)
            .map_or(tuna_shell_control::BlurEffects::NEUTRAL, |p| p.effects)
    }

    /// Every part's own style now, for `SetBlurPartStyle`: its pipeline's
    /// blur, colour, noise and luminosity, or the root keys' look without
    /// pipelines (then nothing differs between parts).
    pub fn part_styles(&self) -> Vec<tuna_shell_control::BlurPartStyle> {
        use tuna_shell_control::{BlurEffects, BlurPart, BlurPartStyle};
        let dark = crate::blur_my_shell::dark_style(self.interface.as_ref());
        [
            (BlurPart::Panel, self.bms.panel.as_ref()),
            (BlurPart::DashToDock, self.bms.dash.as_ref()),
            (BlurPart::Popup, self.bms.popup.as_ref()),
            (BlurPart::AppFolder, self.bms.appfolder.as_ref()),
            (BlurPart::Applications, self.apps.as_ref()),
        ]
        .into_iter()
        .map(|(part, settings)| {
            let pipeline =
                crate::blur_my_shell::part_blur(self.style_settings.as_ref(), settings, dark);
            let ((sigma, brightness_milli), effects) = match pipeline {
                Some(pipeline) => (pipeline.wire(), pipeline.effects),
                None => (
                    blur_style(self.style_settings.as_ref()),
                    BlurEffects::NEUTRAL,
                ),
            };
            BlurPartStyle {
                part,
                sigma,
                brightness_milli,
                effects,
            }
        })
        .collect()
    }

    /// Where each part's refraction looks up the backdrop, for the
    /// `refraction_sampling` feature.
    pub fn refraction_sampling(
        &self,
    ) -> tuna_shell_control::features::refraction_sampling::RefractionSampling {
        let dark = crate::blur_my_shell::dark_style(self.interface.as_ref());
        let of = |part: Option<&gio::Settings>| {
            crate::blur_my_shell::part_blur(self.style_settings.as_ref(), part, dark)
                .map_or_else(Default::default, |pipeline| pipeline.sampling)
        };
        tuna_shell_control::features::refraction_sampling::RefractionSampling {
            panel: of(self.bms.panel.as_ref()),
            dash_to_dock: of(self.bms.dash.as_ref()),
            popup: of(self.bms.popup.as_ref()),
            appfolder: of(self.bms.appfolder.as_ref()),
            applications: of(self.apps.as_ref()),
        }
    }

    /// How each part's refraction glass is shaped, for the
    /// `refraction_shape` feature.
    pub fn refraction_shape(
        &self,
    ) -> tuna_shell_control::features::refraction_shape::RefractionShape {
        let dark = crate::blur_my_shell::dark_style(self.interface.as_ref());
        let of = |part: Option<&gio::Settings>| {
            crate::blur_my_shell::part_blur(self.style_settings.as_ref(), part, dark)
                .map_or_else(Default::default, |pipeline| pipeline.shape)
        };
        tuna_shell_control::features::refraction_shape::RefractionShape {
            panel: of(self.bms.panel.as_ref()),
            dash_to_dock: of(self.bms.dash.as_ref()),
            popup: of(self.bms.popup.as_ref()),
            appfolder: of(self.bms.appfolder.as_ref()),
            applications: of(self.apps.as_ref()),
        }
    }

    /// How each part's refraction lights its glass, for the
    /// `refraction_lighting` feature.
    pub fn refraction_lighting(
        &self,
    ) -> tuna_shell_control::features::refraction_lighting::RefractionLighting {
        let dark = crate::blur_my_shell::dark_style(self.interface.as_ref());
        let of = |part: Option<&gio::Settings>| {
            crate::blur_my_shell::part_blur(self.style_settings.as_ref(), part, dark)
                .map_or_else(Default::default, |pipeline| pipeline.lighting)
        };
        tuna_shell_control::features::refraction_lighting::RefractionLighting {
            panel: of(self.bms.panel.as_ref()),
            dash_to_dock: of(self.bms.dash.as_ref()),
            popup: of(self.bms.popup.as_ref()),
            appfolder: of(self.bms.appfolder.as_ref()),
            applications: of(self.apps.as_ref()),
        }
    }

    /// Which parts show the wallpaper blurred once instead of the live
    /// scene: Blur my Shell's `static-blur` of the bar and of the dash and
    /// dock, never for a transparent one. None while the blur is off, so
    /// that the compositor keeps no copy of the wallpaper then.
    pub fn static_blur(&self) -> tuna_shell_control::features::static_blur::StaticBlur {
        let prefs = self.prefs();
        let is_static = |part, clear: bool| {
            prefs.enabled && !clear && crate::blur_my_shell::switch(part, "static-blur")
        };
        tuna_shell_control::features::static_blur::StaticBlur {
            panel: is_static(self.bms.panel.as_ref(), prefs.transparent.panel),
            dash_to_dock: is_static(self.bms.dash.as_ref(), prefs.transparent.dock),
        }
    }

    /// `part`'s pipeline's blur, or the root keys without pipelines.
    fn part_style(&self, part: Option<&gio::Settings>) -> (u32, u32) {
        let dark = crate::blur_my_shell::dark_style(self.interface.as_ref());
        match crate::blur_my_shell::part_blur(self.style_settings.as_ref(), part, dark) {
            Some(pipeline) => pipeline.wire(),
            None => blur_style(self.style_settings.as_ref()),
        }
    }

    /// How the blurred parts look now, at the brightness the compositor
    /// draws each with ([`Self::part_styles`]).
    pub fn look(&self) -> Look {
        let brightness = |part| f64::from(self.part_style(part).1) / 1000.0;
        Look {
            panel: brightness(self.bms.panel.as_ref()),
            dash: brightness(self.bms.dash.as_ref()),
            popup: brightness(self.bms.popup.as_ref()),
            app_folder: brightness(self.bms.appfolder.as_ref()),
            dash_transparent: crate::blur_my_shell::dash_transparent(self.bms.dash.as_ref()),
            clear: self.transparent.get(),
            screenshot_radius: crate::blur_my_shell::screenshot_radius(self.bms.popup.as_ref()),
        }
    }

    /// The overview's blurred backdrop now, for `SetOverviewBlur`:
    /// sigma and brightness (thousandths), or `None` for GNOME's flat one.
    pub fn overview_blur(&self) -> Option<(u32, u32)> {
        self.overview.get()
    }

    /// The lock background's blur now, for `SetLockBlur`: sigma and
    /// brightness (thousandths), or `None` for GNOME's own look.
    pub fn lock_blur(&self) -> Option<(u32, u32)> {
        self.lock.get()
    }

    /// The lock background's colour, noise and luminosity now, for the
    /// `lock_effects` feature.
    pub fn lock_effects(&self) -> LockEffects {
        self.lock_effects.get()
    }

    /// The windows blurred behind as a whole now.
    pub fn window_blur(&self) -> WindowBlur {
        self.windows.borrow().clone()
    }

    /// Blur my Shell's `applications` `blur-on-overview`: whether the
    /// windows blurred behind stay so in the overview. Off while none is.
    pub fn overview_window_blur(
        &self,
    ) -> tuna_shell_control::features::overview_window_blur::OverviewWindowBlur {
        let key = "blur-on-overview";
        let on = self.window_blur() != WindowBlur::default()
            && self.apps.as_ref().is_some_and(|apps| {
                apps.settings_schema()
                    .is_some_and(|schema| schema.has_key(key))
                    && apps.boolean(key)
            });
        tuna_shell_control::features::overview_window_blur::OverviewWindowBlur { on }
    }

    /// Whether GTK sends blur regions and the compositor blurs: GTK's
    /// answer is final; the compositor's "no" is asked again after 1, 2,
    /// 4, 8 and 16 s, so blur that is on from the session's start comes on
    /// once the compositor admits it.
    fn supported(&self) -> bool {
        if let Some(known) = self.supported.get() {
            return known;
        }
        let toolkit = (self.toolkit)();
        let compositor = toolkit && compositor_offers_blur();
        if toolkit && compositor {
            self.supported.set(Some(true));
            return true;
        }
        let probes = self.probes.get() + 1;
        self.probes.set(probes);
        if !toolkit || probes > 5 {
            eprintln!(
                "{NAME}: shell blur unavailable ({TOOLKIT} sends blur regions: {toolkit}, compositor offers blur: {compositor}); the shell stays opaque"
            );
            self.supported.set(Some(false));
            return false;
        }
        let weak = self.me.get().cloned();
        glib::timeout_add_local_once(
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

    /// The power profile became power-saver, or stopped being it. Windows,
    /// the overview and the lock screen hear of it from a sync, as of a
    /// settings change.
    pub fn set_power_saver(&self, on: bool) {
        let mut now = self.now.get();
        if now.power_saver != on {
            now.power_saver = on;
            self.now.set(now);
            self.settings_changed();
        }
    }

    fn update(&self, change: impl FnOnce(&mut Conditions)) {
        let mut now = self.now.get();
        change(&mut now);
        if now != self.now.get() {
            self.now.set(now);
            self.apply();
        }
    }

    /// The keys now, not `enabled` while the Power Saver profile stops
    /// the blur, or in a hardware session that renders in software
    /// (`INHIBIT_BLUR_ENV`): every blur, the compositor's too, needs
    /// `enabled`.
    pub fn prefs(&self) -> Prefs {
        let mut prefs = Prefs::read(self.settings.as_ref()).with_blur_my_shell(&self.bms);
        prefs.enabled |=
            crate::dock::shell_extension_enabled(self.shell.as_ref(), &[EXTENSION_UUID]);
        prefs.enabled &=
            !power_saver_stops_blur(self.style_settings.as_ref(), self.now.get().power_saver);
        prefs.enabled &=
            std::env::var_os(tuna_shell_control::motion::INHIBIT_BLUR_ENV).is_none_or(|v| v != "1");
        prefs.transparent = self.transparent.get();
        prefs
    }

    pub fn apply(&self) {
        let prefs = self.prefs();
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
                "{NAME}: blur behind windows: {:?} all {} except {:?}",
                windows.apps, windows.all, windows.except
            );
            *self.windows.borrow_mut() = windows;
        }
        let overview = overview_blurred(prefs, now.high_contrast)
            .then(|| self.part_style(self.bms.overview.as_ref()));
        if self.overview.replace(overview) != overview {
            eprintln!("{NAME}: overview blur: {overview:?}");
        }
        let lock = lock_blur(
            prefs,
            now.high_contrast,
            self.style_settings.as_ref(),
            self.bms.lockscreen.as_ref(),
            crate::blur_my_shell::dark_style(self.interface.as_ref()),
        );
        if self.lock.replace(lock) != lock {
            eprintln!("{NAME}: lock blur: {lock:?}");
        }
        let effects = lock_effects(
            prefs,
            now.high_contrast,
            self.style_settings.as_ref(),
            self.bms.lockscreen.as_ref(),
            crate::blur_my_shell::dark_style(self.interface.as_ref()),
        );
        if self.lock_effects.replace(effects) != effects {
            eprintln!("{NAME}: lock effects: {effects:?}");
        }
        // Nothing is asked of GTK or the compositor while blur is off.
        now.supported = prefs.enabled && self.supported();
        let blurred = blurred(prefs, now);
        let style = overview_style(
            prefs,
            now,
            self.bms.overview.as_ref(),
            crate::blur_my_shell::dark_style(self.interface.as_ref()),
        );
        if self.components.replace(style) != style {
            eprintln!("{NAME}: overview component style: {style:?}");
        }
        let components = style.map(|style| OverviewComponents {
            style,
            brightness: overview.map_or(1.0, |(_, milli)| f64::from(milli.min(1000)) / 1000.0),
            dash: styles_dash(
                prefs,
                crate::blur_my_shell::dash_transparent(self.bms.dash.as_ref()),
            ),
        });
        (self.paint)(&blurred, self.look(), components);
        if blurred == self.shown.replace(blurred) {
            return;
        }
        eprintln!(
            "{NAME}: shell blur: panel {} dash {} quick settings {} popups {:?} app folder {}",
            blurred.panel, blurred.dash, blurred.quick_settings, blurred.popups, blurred.app_folder
        );
    }
}

/// The blur over Blur my Shell's settings alone, with no display.
#[cfg(test)]
pub fn shell_blur(root: &gio::Settings, bms: BlurMyShell) -> ShellBlur {
    ShellBlur {
        toolkit: || false,
        paint: Box::new(|_, _, _| {}),
        settings: None,
        a11y: None,
        shell: None,
        apps: None,
        style_settings: Some(root.clone()),
        bms,
        interface: None,
        overview: Cell::default(),
        lock: Cell::default(),
        lock_effects: Cell::default(),
        windows: Default::default(),
        now: Cell::default(),
        transparent: Cell::default(),
        shown: Cell::default(),
        supported: Cell::default(),
        probes: Cell::default(),
        me: OnceCell::new(),
        components: Cell::default(),
        on_settings: Default::default(),
    }
}
