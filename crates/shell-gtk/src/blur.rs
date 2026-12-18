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
//! Blur my Shell's popup, appfolder and overview components are built in
//! too: the shell's menus, date menu, notification banners, OSDs, Alt+Tab
//! switcher and dialogs (`popups`), the app folder dialog (`app-folder`)
//! and the overview's backdrop, the wallpaper blurred (`overview`, drawn
//! by the compositor from `SetOverviewBlur`). Blur my Shell's own
//! switches and pipelines apply as well (blur_my_shell.rs).
//!
//! The translucent colours keep the bar's white text at WCAG AA (4.5:1)
//! over the worst backdrop, a white wallpaper (blurring and Mutter's 1.25
//! saturation leave white white), on every button highlight; the dash's
//! running dots keep 3:1 ([`tests`]). A `brightness` under 1 darkens that
//! worst backdrop, so the colours thin out to the alpha that keeps the
//! same contrast ([`Tint::over_brightness`]): Blur my Shell's 0.6 shows
//! much more of the blur, as it does in GNOME.

use crate::blur_my_shell::ComponentStyle;
use crate::gtk;
use gtk::prelude::*;
use std::cell::{Cell, OnceCell};
use std::rc::{Rc, Weak};
use tuna_shell_control::{BlurPart, PartBlurStyle};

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
/// Blur my Shell's parts, at their dconf paths: their `blur` switches and
/// pipelines (blur_my_shell.rs).
pub const PANEL_SCHEMA: &str = "org.tuna.shell.blur-my-shell.panel";
pub const DASH_SCHEMA: &str = "org.tuna.shell.blur-my-shell.dash-to-dock";
pub const POPUP_SCHEMA: &str = "org.tuna.shell.blur-my-shell.popup";
pub const APPFOLDER_SCHEMA: &str = "org.tuna.shell.blur-my-shell.appfolder";
pub const OVERVIEW_SCHEMA: &str = "org.tuna.shell.blur-my-shell.overview";
pub const LOCKSCREEN_SCHEMA: &str = "org.tuna.shell.blur-my-shell.lockscreen";
/// GNOME's `color-scheme`: Blur my Shell's light or dark pipelines.
const INTERFACE_SCHEMA: &str = "org.gnome.desktop.interface";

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
/// Blur my Shell's `static-blur` per part, for `SetStaticBlur`: the
/// compositor draws the wallpaper blurred once behind these instead of
/// blurring the live scene.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticParts {
    pub panel: bool,
    pub dash: bool,
    pub popups: bool,
    pub windows: bool,
}

/// The `static-blur` keys of Blur my Shell's parts (`bms`) and its
/// applications (`apps`), with the extension's defaults: the bar and
/// the dock static, pop-ups and windows live.
pub fn static_parts(bms: &BlurMyShell, apps: Option<&gio::Settings>) -> StaticParts {
    use crate::blur_my_shell::flag;
    StaticParts {
        panel: flag(bms.panel.as_ref(), "static-blur", true),
        dash: flag(bms.dash.as_ref(), "static-blur", true),
        popups: flag(bms.popup.as_ref(), "static-blur", false),
        windows: flag(apps, "static-blur", false),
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

    /// The alpha that keeps, over the worst backdrop at `brightness`
    /// (white times it), every channel at most `limit` (sRGB, 0-1).
    fn alpha_within(self, brightness: f64, limit: [f64; 3]) -> f64 {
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
    fn over_brightness(self, brightness: f64) -> Tint {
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
fn round3(v: f64) -> f64 {
    ((v * 1000.0 - 1e-6).ceil() / 1000.0).max(0.0)
}

/// sRGB channel (0-1) of the grey whose WCAG luminance is `luminance`.
fn grey_of_luminance(luminance: f64) -> f64 {
    let luminance = luminance.clamp(0.0, 1.0);
    if luminance <= 0.0031308 {
        luminance * 12.92
    } else {
        1.055 * luminance.powf(1.0 / 2.4) - 0.055
    }
}

/// The dash's running dots (#fafafb).
const DOT: [u8; 3] = [0xfa, 0xfa, 0xfb];

/// The dash's tint under Blur my Shell's transparent dock style
/// (`style-dash-to-dock` 0): only what keeps the running dots at WCAG's
/// 3:1 over the worst backdrop at `brightness`, often nothing.
fn transparent_dash(brightness: f64) -> Tint {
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
/// Menus and the date menu (.popup-menu-content's #36363a), and the
/// shell's dialogs (.modal-dialog's), at 80%.
const MENU_TINT: Tint = Tint {
    rgb: [0x36, 0x36, 0x3a],
    alpha: 0.8,
};
/// Notification banners' #54545a (.message), at 85%: a lighter card
/// needs more of itself to keep white text at 4.5:1.
const BANNER_TINT: Tint = Tint {
    rgb: [0x54, 0x54, 0x5a],
    alpha: 0.85,
};
/// OSDs' and the Alt+Tab switcher's #2e2e33 (%osd_panel), at 80%.
const OSD_TINT: Tint = Tint {
    rgb: [0x2e, 0x2e, 0x33],
    alpha: 0.8,
};
/// The app folder dialog's #38383b, at 80%.
const FOLDER_TINT: Tint = Tint {
    rgb: [0x38, 0x38, 0x3b],
    alpha: 0.8,
};

/// How the blurred parts look besides what is blurred: for each part the
/// brightest backdrop it can show (white times Blur my Shell's
/// `brightness`, then its pipeline's effects:
/// [`tuna_shell_control::blur_effect::brightest`]), which its tint keeps
/// white text readable over, and the transparent dock style.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub panel: f64,
    pub dash: f64,
    /// Quick settings and the other pop-ups.
    pub popup: f64,
    pub app_folder: f64,
    pub dash_transparent: bool,
    /// The screenshot panel's corners (`screenshot-corner-radius` with
    /// `override-corner-radii`), or `None` for GNOME's 32 px.
    pub screenshot_radius: Option<u32>,
}

impl Default for Look {
    /// Mutter's blur, GNOME's colours.
    fn default() -> Self {
        Self::uniform(1.0)
    }
}

impl Look {
    /// Every part's backdrop at most `brightest`.
    pub fn uniform(brightest: f64) -> Self {
        Self {
            panel: brightest,
            dash: brightest,
            popup: brightest,
            app_folder: brightest,
            dash_transparent: false,
            screenshot_radius: None,
        }
    }

    /// From each part's look as sent to the compositor.
    pub fn of(styles: &[PartBlurStyle], dash_transparent: bool) -> Self {
        let brightest = |part: BlurPart| {
            styles.iter().find(|s| s.part == part).map_or(1.0, |s| {
                f64::from(tuna_shell_control::blur_effect::brightest(
                    s.brightness_milli as f32 / 1000.0,
                    &s.effects,
                ))
            })
        };
        Self {
            panel: brightest(BlurPart::Panel),
            dash: brightest(BlurPart::DashToDock),
            popup: brightest(BlurPart::Popup),
            app_folder: brightest(BlurPart::AppFolder),
            dash_transparent,
            screenshot_radius: None,
        }
    }
}

/// The rules for blurred parts. The bar, the dash and quick settings are
/// keyed on [`BLURRED`], set as they turn blurred; the pop-ups' rules are
/// there only while `blurred` blurs them. Loaded only once a part is
/// blurred: a GTK without `backdrop-filter` would warn about it. The
/// bar's child is a GtkCenterBox, whose CSS node is `box`
/// (gtkcenterbox.c).
fn css_for(blurred: &Blurred, look: Look) -> String {
    let blur = format!("backdrop-filter: blur({RADIUS_PX}px);");
    let [hover, open, open_hover] = PANEL_HIGHLIGHTS;
    let bar = "window.tuna-panel.tuna-blur";
    let dash = if look.dash_transparent {
        transparent_dash(look.dash)
    } else {
        DASH_TINT.over_brightness(look.dash)
    };
    let b = look.popup;
    let mut css = format!(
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
        panel = PANEL_TINT.over_brightness(look.panel).css(),
        dash = dash.css(),
        qs = QUICK_SETTINGS_TINT.over_brightness(b).css(),
        qs_dimmed = QUICK_SETTINGS_DIMMED_TINT.over_brightness(b).css(),
    );
    let popups = blurred.popups;
    let mut rule = |on: bool, selector: &str, tint: Tint, b: f64| {
        if on {
            css.push_str(&format!(
                "{selector} {{ background-color: {}; {blur} }}\n",
                tint.over_brightness(b).css()
            ));
        }
    };
    rule(
        popups.menus,
        "popover.tuna-shell-popover:not(.tuna-qs):not(.tuna-cal) > contents",
        MENU_TINT,
        b,
    );
    rule(popups.calendar, "popover.tuna-cal > contents", MENU_TINT, b);
    rule(
        popups.notifications,
        "window.tuna-banners .message.banner",
        BANNER_TINT,
        b,
    );
    rule(popups.osds, "window.tuna-osd .osd-window", OSD_TINT, b);
    rule(
        popups.switchers,
        ".tuna-switcher .switcher-list:not(.window-switcher)",
        OSD_TINT,
        b,
    );
    rule(
        popups.dialogs,
        ".tuna-end-session .modal-dialog, .tuna-audio-device-selection .modal-dialog, .tuna-close-dialog .modal-dialog",
        MENU_TINT,
        b,
    );
    rule(
        blurred.app_folder,
        "window.tuna-folder-dialog .app-folder-dialog",
        FOLDER_TINT,
        look.app_folder,
    );
    rule(
        popups.candidates,
        "window.tuna-ibus-candidates .candidate-popup-content",
        MENU_TINT,
        look.popup,
    );
    // The session's keyboard; the lock prompt's own stays opaque, as the
    // extension's keyboard surface is the session's.
    rule(
        popups.keyboard,
        "window.tuna-osk #keyboard",
        OSD_TINT,
        look.popup,
    );
    rule(
        popups.screenshot,
        "window.tuna-screenshot-ui .screenshot-ui-panel",
        OSD_TINT,
        look.popup,
    );
    if let (true, Some(radius)) = (popups.screenshot, look.screenshot_radius) {
        css.push_str(&format!(
            "window.tuna-screenshot-ui .screenshot-ui-panel {{ border-radius: {radius}px; }}\n"
        ));
    }
    // GNOME's lightbox stays over the blur: the dialog windows' own
    // background is the vignette, drawn over what they blur.
    if popups.behind_dialogs {
        css.push_str(&format!(
            "window.tuna-end-session, window.tuna-audio-device-selection {{ {blur} }}\n"
        ));
    }
    css
}

/// The colours that keep white text at WCAG AA over the worst backdrop
/// the overview shows, a white wallpaper times the overview's
/// `brightness`: `tint` at the least alpha that does.
fn text_safe(tint: [u8; 3], brightness: f64) -> Tint {
    // White on a grey of luminance 1.05 / 4.5 - 0.05 is exactly 4.5:1.
    let limit = grey_of_luminance(1.05 / 4.5 - 0.05) - 0.005;
    let tint = Tint {
        rgb: tint,
        alpha: 1.0,
    };
    Tint {
        alpha: round3(tint.alpha_within(brightness, [limit; 3])),
        ..tint
    }
}

/// Light components' white (Blur my Shell's 58%) under their dark text.
const LIGHT_COMPONENT: Tint = Tint {
    rgb: [0xff, 0xff, 0xff],
    alpha: 0.58,
};
/// Their text: black at 85%.
const LIGHT_COMPONENT_TEXT: &str = "rgba(0, 0, 0, 0.85)";
/// Dark components keep GNOME's entry grey (#404045) as far as white
/// text needs it; transparent ones only the black it needs.
const DARK_COMPONENT: [u8; 3] = [0x40, 0x40, 0x45];
const TRANSPARENT_COMPONENT: [u8; 3] = [0, 0, 0];

/// Blur my Shell's `style-components` for the overview's search entry,
/// search results and app folders over its blurred backdrop
/// (`styles/overview.css`). Light is the extension's white at 58% with
/// dark text; dark and transparent keep white text, over GNOME's entry
/// grey or plain black at the least alpha that holds 4.5:1 over a white
/// wallpaper at the overview's `brightness`.
fn components_css(style: ComponentStyle, brightness: f64) -> String {
    let entry = ".tuna-overview-search entry.search";
    let results = ".tuna-overview-search .overview-providers";
    let folder = ".tuna-overview-grid .grid-tile.app-folder";
    match style {
        ComponentStyle::Light => {
            let bg = LIGHT_COMPONENT.css();
            let text = LIGHT_COMPONENT_TEXT;
            format!(
                "{entry}, {entry}:hover, {entry}:not(.idle) {{ background-color: {bg}; color: {text}; }}
{entry}:not(.idle) {{ background-color: rgba(255, 255, 255, 0.78); }}
{entry} image, {entry}:not(.idle) image {{ color: rgba(0, 0, 0, 0.65); }}
{results} {{ background-color: {bg}; color: {text}; }}
{results} label {{ color: {text}; }}
{folder} {{ background-color: {bg}; }}
{folder} label {{ color: {text}; }}
"
            )
        }
        ComponentStyle::Dark | ComponentStyle::Transparent => {
            let rgb = if style == ComponentStyle::Dark {
                DARK_COMPONENT
            } else {
                TRANSPARENT_COMPONENT
            };
            let bg = text_safe(rgb, brightness).css();
            format!(
                "{entry}, {entry}:hover, {entry}:not(.idle) {{ background-color: {bg}; color: #ffffff; }}
{results} {{ background-color: {bg}; }}
{folder} {{ background-color: {bg}; }}
"
            )
        }
    }
}

/// The bar's, the dash's and quick settings' rules at Mutter's look.
#[cfg(test)]
fn css() -> String {
    css_for(
        &Blurred {
            panel: true,
            dash: true,
            quick_settings: true,
            ..Blurred::default()
        },
        Look::default(),
    )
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
    /// The IBus candidate popup (`blur-candidates`).
    pub candidates: bool,
    /// The on-screen keyboard (`blur-keyboard`).
    pub keyboard: bool,
    /// The screenshot UI's panel (`blur-screenshot`).
    pub screenshot: bool,
    /// The dimmed screen behind modal dialogs (`blur-behind-dialogs`).
    pub behind_dialogs: bool,
}

impl Popups {
    pub const ALL: Self = Self {
        menus: true,
        calendar: true,
        notifications: true,
        osds: true,
        switchers: true,
        dialogs: true,
        candidates: true,
        keyboard: true,
        screenshot: true,
        behind_dialogs: true,
    };
    pub const NONE: Self = Self {
        menus: false,
        calendar: false,
        notifications: false,
        osds: false,
        switchers: false,
        dialogs: false,
        candidates: false,
        keyboard: false,
        screenshot: false,
        behind_dialogs: false,
    };

    fn and(self, on: bool) -> Self {
        Self {
            menus: on && self.menus,
            calendar: on && self.calendar,
            notifications: on && self.notifications,
            osds: on && self.osds,
            switchers: on && self.switchers,
            dialogs: on && self.dialogs,
            candidates: on && self.candidates,
            keyboard: on && self.keyboard,
            screenshot: on && self.screenshot,
            behind_dialogs: on && self.behind_dialogs,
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
        }
    }
}

/// Blur my Shell's settings for each part, where the extension keeps
/// them (blur_my_shell.rs).
#[derive(Default)]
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
                candidates: self.popups.candidates && switch(popup, "blur-candidates"),
                keyboard: self.popups.keyboard && switch(popup, "blur-keyboard"),
                screenshot: self.popups.screenshot && switch(popup, "blur-screenshot"),
                behind_dialogs: self.popups.behind_dialogs && switch(popup, "blur-behind-dialogs"),
            }
            .and(popups),
            app_folder: self.app_folder && switch(bms.appfolder.as_ref(), "blur"),
            overview: self.overview && switch(bms.overview.as_ref(), "blur"),
            ..self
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
            && !(prefs.panel_opaque_near_windows && now.window_near_panel),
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

/// What the compositor takes from the shell's control commands
/// (`SetBlurWindows`, `SetBlurStyles`, `SetOverviewBlur`, `SetLockBlur`,
/// `SetStaticBlur`), and who to tell when it changes. The shell sends
/// these from its control sync, which a compositor frame runs; a settings
/// change brings none, so it asks for a sync itself.
#[derive(Default)]
struct ControlWire {
    last: std::cell::RefCell<Option<ControlValues>>,
    changed: std::cell::RefCell<Option<Rc<dyn Fn()>>>,
}

type ControlValues = (
    WindowBlur,
    Vec<PartBlurStyle>,
    Option<(u32, u32)>,
    Option<(u32, u32)>,
    StaticParts,
);

impl ControlWire {
    /// Record `now`; when it differs from what was recorded last, call
    /// the watcher. The first values only record: the first sync sends them.
    fn update(&self, now: ControlValues) {
        let previous = self.last.replace(Some(now.clone()));
        if previous.is_some_and(|previous| previous != now) {
            let changed = self.changed.borrow().clone();
            if let Some(changed) = changed {
                changed();
            }
        }
    }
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
    /// Blur my Shell's parts: their switches and pipelines.
    bms: BlurMyShell,
    /// GNOME's `color-scheme`, for Blur my Shell's light or dark pipeline.
    interface: Option<gio::Settings>,
    /// The overview's blurred backdrop now, as `SetOverviewBlur` carries
    /// it (sigma, brightness in thousandths), or `None`.
    overview: Cell<Option<(u32, u32)>>,
    /// The lock screen's blur, as `SetLockBlur` carries it, or `None` for
    /// GNOME 51's.
    lock: Cell<Option<(u32, u32)>>,
    /// Blur my Shell's static-blur parts now, for `SetStaticBlur`.
    statics: Cell<StaticParts>,
    /// GIO's power profile: Power Saver pauses the blur (`power-saver`).
    power: Option<gio::PowerProfileMonitor>,
    /// The [`css_for`] rules loaded now.
    css: std::cell::RefCell<String>,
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
    /// The control commands' values, to ask for a sync when they change.
    wire: ControlWire,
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
            bms: BlurMyShell::open(),
            interface: crate::settings(INTERFACE_SCHEMA),
            overview: Cell::new(None),
            lock: Cell::new(None),
            statics: Cell::default(),
            power: Some(gio::PowerProfileMonitor::get_default()),
            css: Default::default(),
            windows: Default::default(),
            now: Cell::default(),
            shown: Cell::default(),
            supported: Cell::new(None),
            probes: Cell::new(0),
            me: OnceCell::new(),
            style: OnceCell::new(),
            wire: ControlWire::default(),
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
        for part in blur.bms.all() {
            let weak = weak.clone();
            part.connect_changed(None, move |_, _| {
                if let Some(blur) = weak.upgrade() {
                    blur.apply();
                }
            });
        }
        if let Some(interface) = &blur.interface {
            let weak = weak.clone();
            interface.connect_changed(Some("color-scheme"), move |_, _| {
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
        if let Some(power) = &blur.power {
            let weak = weak.clone();
            power.connect_power_saver_enabled_notify(move |_| {
                if let Some(blur) = weak.upgrade() {
                    blur.apply();
                }
            });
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

    /// Each Blur my Shell part's look now, for `SetBlurStyles`: its
    /// pipeline's blur and effects when the extension has pipelines,
    /// else the root `sigma` and `brightness` without effects.
    pub fn blur_styles(&self) -> Vec<PartBlurStyle> {
        BlurPart::ALL
            .into_iter()
            .map(|part| {
                let settings = match part {
                    BlurPart::Panel => self.bms.panel.as_ref(),
                    BlurPart::DashToDock => self.bms.dash.as_ref(),
                    BlurPart::Popup => self.bms.popup.as_ref(),
                    BlurPart::AppFolder => self.bms.appfolder.as_ref(),
                    BlurPart::Applications => self.apps.as_ref(),
                };
                self.part_look(settings, part)
            })
            .collect()
    }

    /// `part`'s pipeline's blur and effects, or the root keys without
    /// pipelines.
    fn part_look(&self, settings: Option<&gio::Settings>, part: BlurPart) -> PartBlurStyle {
        let dark = crate::blur_my_shell::dark_style(self.interface.as_ref());
        match crate::blur_my_shell::part_blur(self.style_settings.as_ref(), settings, dark) {
            Some(pipeline) => pipeline.style(part),
            None => {
                let (sigma, brightness_milli) = blur_style(self.style_settings.as_ref());
                PartBlurStyle {
                    part,
                    sigma,
                    brightness_milli,
                    effects: Vec::new(),
                }
            }
        }
    }

    /// `part`'s pipeline's blur, or the root keys without pipelines.
    fn part_style(&self, part: Option<&gio::Settings>) -> (u32, u32) {
        let look = self.part_look(part, BlurPart::Panel);
        (look.sigma, look.brightness_milli)
    }

    /// The overview's blurred backdrop now, for `SetOverviewBlur`:
    /// sigma and brightness (thousandths), or `None` for GNOME's flat one.
    pub fn overview_blur(&self) -> Option<(u32, u32)> {
        self.overview.get()
    }

    /// The lock screen's blur now, for `SetLockBlur`: Blur my Shell's
    /// lockscreen pipeline (sigma, brightness in thousandths), or `None`
    /// for GNOME 51's.
    pub fn lock_blur(&self) -> Option<(u32, u32)> {
        self.lock.get()
    }

    /// Blur my Shell's static-blur parts now, for `SetStaticBlur`.
    pub fn static_blur(&self) -> StaticParts {
        self.statics.get()
    }

    /// Call `changed` when a value the control commands carry changes
    /// ([`Self::window_blur`], [`Self::blur_styles`], [`Self::overview_blur`],
    /// [`Self::lock_blur`], [`Self::static_blur`]): a settings change brings
    /// no compositor frame to send it from.
    pub fn on_control_change(&self, changed: Rc<dyn Fn()>) {
        *self.wire.changed.borrow_mut() = Some(changed);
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
        let mut prefs = Prefs::read(self.settings.as_ref()).with_blur_my_shell(&self.bms);
        prefs.enabled |=
            crate::dock::shell_extension_enabled(self.shell.as_ref(), &[EXTENSION_UUID]);
        // Blur my Shell's power-saver: Power Saver turns every blur off.
        let saving = self
            .power
            .as_ref()
            .is_some_and(|power| power.is_power_saver_enabled());
        if prefs.enabled && crate::blur_my_shell::paused(self.style_settings.as_ref(), saving) {
            prefs.enabled = false;
        }
        let statics = static_parts(&self.bms, self.apps.as_ref());
        if self.statics.replace(statics) != statics {
            eprintln!("tuna-shell-gtk: static blur: {statics:?}");
        }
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
        let overview = overview_blurred(prefs, now.high_contrast)
            .then(|| self.part_style(self.bms.overview.as_ref()));
        if self.overview.replace(overview) != overview {
            eprintln!("tuna-shell-gtk: overview blur: {overview:?}");
        }
        let dark = crate::blur_my_shell::dark_style(self.interface.as_ref());
        let lock = prefs
            .enabled
            .then(|| {
                crate::blur_my_shell::lock_blur(
                    self.style_settings.as_ref(),
                    self.bms.lockscreen.as_ref(),
                    dark,
                )
            })
            .flatten()
            .map(|blur| blur.wire());
        if self.lock.replace(lock) != lock {
            eprintln!("tuna-shell-gtk: lock blur: {lock:?}");
        }
        // The overview's components, styled while its backdrop is blurred.
        let components = overview.and_then(|_| {
            crate::blur_my_shell::overview_components(self.bms.overview.as_ref(), dark)
        });
        // Nothing is asked of GTK or the compositor while blur is off.
        now.supported = prefs.enabled && self.supported();
        let blurred = blurred(prefs, now);
        let styles = self.blur_styles();
        self.wire.update((
            self.windows.borrow().clone(),
            styles.clone(),
            overview,
            lock,
            statics,
        ));
        let look = Look {
            screenshot_radius: crate::blur_my_shell::corner_radius(
                self.bms.popup.as_ref(),
                "screenshot-corner-radius",
            ),
            ..Look::of(
                &styles,
                crate::blur_my_shell::dash_transparent(self.bms.dash.as_ref()),
            )
        };
        // The pop-ups' rules match without the blurred class, so turning
        // everything off loads no rules at all rather than keeping them.
        let mut rules = if blurred != Blurred::default() {
            css_for(&blurred, look)
        } else {
            String::new()
        };
        if let (Some(style), Some((_, brightness))) = (components, overview) {
            rules.push_str(&components_css(style, f64::from(brightness) / 1000.0));
        }
        if !rules.is_empty() || self.style.get().is_some() {
            let provider = self.style.get_or_init(|| {
                let provider = gtk::CssProvider::new();
                if let Some(display) = gtk::gdk::Display::default() {
                    gtk::style_context_add_provider_for_display(
                        &display,
                        &provider,
                        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
                    );
                }
                provider
            });
            if *self.css.borrow() != rules {
                provider.load_from_string(&rules);
                *self.css.borrow_mut() = rules;
            }
        }
        if blurred == self.shown.replace(blurred) {
            return;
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
            "tuna-shell-gtk: shell blur: panel {} dash {} quick settings {} popups {:?} app folder {}",
            blurred.panel, blurred.dash, blurred.quick_settings, blurred.popups, blurred.app_folder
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
        popups: Popups::ALL,
        app_folder: true,
        overview: true,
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
        popups: Popups::ALL,
        app_folder: true,
    };

    #[test]
    fn a_changed_control_value_asks_for_a_sync_once() {
        let wire = ControlWire::default();
        let calls = Rc::new(Cell::new(0));
        *wire.changed.borrow_mut() = Some({
            let calls = calls.clone();
            Rc::new(move || calls.set(calls.get() + 1))
        });
        let values = |lock| {
            (
                WindowBlur::default(),
                Vec::new(),
                None,
                lock,
                StaticParts::default(),
            )
        };
        // The first values are sent by the first sync anyway.
        wire.update(values(None));
        assert_eq!(calls.get(), 0);
        wire.update(values(None));
        assert_eq!(calls.get(), 0);
        // Blur my Shell's lockscreen pipeline set while the compositor is idle.
        wire.update(values(Some((25, 500))));
        assert_eq!(calls.get(), 1);
        wire.update(values(Some((25, 500))));
        assert_eq!(calls.get(), 1);
        wire.update(values(None));
        assert_eq!(calls.get(), 2);
    }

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
            popups: Popups::NONE,
            app_folder: false,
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
    fn the_installed_schema_blurs_blueshell_and_ghostty_once_apps_blur_is_on() {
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
        // Off with only the shell blur, as Blur my Shell's applications
        // blur is off by default: enable-all alone turns nothing on.
        assert_eq!(window_blur(Some(&apps), true), WindowBlur::default());
        apps.set_boolean("enable-all", true).unwrap();
        assert_eq!(window_blur(Some(&apps), true), WindowBlur::default());
        apps.reset("enable-all");
        apps.set_boolean("blur", true).unwrap();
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

    /// Every pop-up's colour keeps white text at AA over a white
    /// backdrop at Mutter's brightness, and every colour keeps its
    /// contrast at any brightness once [`Tint::over_brightness`] thins it.
    #[test]
    fn tints_keep_their_contrast_at_any_brightness() {
        let text = [
            PANEL_TINT,
            QUICK_SETTINGS_TINT,
            QUICK_SETTINGS_DIMMED_TINT,
            MENU_TINT,
            BANNER_TINT,
            OSD_TINT,
            FOLDER_TINT,
        ];
        for tint in text {
            let ratio = contrast(WHITE, tinted(tint, WHITE));
            assert!(ratio >= 4.5, "{tint:?}: {ratio}");
        }
        let dot = DOT.map(|c: u8| f64::from(c) / 255.0);
        for step in 0..=20 {
            let b = f64::from(step) / 20.0;
            let backdrop = [b; 3];
            for tint in text {
                let thinned = tint.over_brightness(b);
                assert!(thinned.alpha <= tint.alpha + 1e-9, "{tint:?} at {b}");
                let ratio = contrast(WHITE, tinted(thinned, backdrop));
                assert!(ratio >= 4.5, "{tint:?} at brightness {b}: {ratio}");
            }
            for dash in [DASH_TINT.over_brightness(b), transparent_dash(b)] {
                let ratio = contrast(dot, tinted(dash, backdrop));
                assert!(ratio >= 3.0, "dash {dash:?} at brightness {b}: {ratio}");
            }
        }
        // Mutter's brightness keeps GNOME's colours; Blur my Shell's 0.6
        // shows far more of the blur (the bar at about half, the dash at
        // a fifth, a transparent dock at a tenth).
        assert_eq!(PANEL_TINT.over_brightness(1.0).alpha, PANEL_TINT.alpha);
        assert!(PANEL_TINT.over_brightness(0.6).alpha < 0.55);
        assert!(DASH_TINT.over_brightness(0.6).alpha < 0.2);
        assert!(transparent_dash(0.6).alpha < 0.15);
    }

    #[test]
    fn the_rules_blur_the_popups_blur_my_shell_blurs() {
        let none = css_for(
            &Blurred {
                panel: true,
                ..Blurred::default()
            },
            Look::default(),
        );
        assert!(!none.contains("popover.tuna-cal > contents"));
        assert!(!none.contains(".app-folder-dialog"));
        let all = css_for(&ALL, Look::default());
        for selector in [
            "popover.tuna-shell-popover:not(.tuna-qs):not(.tuna-cal) > contents {",
            "popover.tuna-cal > contents {",
            "window.tuna-banners .message.banner {",
            "window.tuna-osd .osd-window {",
            ".tuna-switcher .switcher-list:not(.window-switcher) {",
            ".tuna-close-dialog .modal-dialog {",
            "window.tuna-folder-dialog .app-folder-dialog {",
            "window.tuna-ibus-candidates .candidate-popup-content {",
            "window.tuna-osk #keyboard {",
            "window.tuna-screenshot-ui .screenshot-ui-panel {",
            "window.tuna-end-session, window.tuna-audio-device-selection {",
        ] {
            assert!(all.contains(selector), "{selector}");
        }
        assert_eq!(all.matches("backdrop-filter: blur(24px);").count(), 14);
        // GNOME's corners unless Blur my Shell overrides them.
        assert!(!all.contains("border-radius"));
        // Brightness 0.6 thins the bar's black.
        let dim = css_for(
            &ALL,
            Look {
                dash_transparent: true,
                screenshot_radius: Some(0),
                ..Look::uniform(0.6)
            },
        );
        assert!(
            dim.contains("window.tuna-screenshot-ui .screenshot-ui-panel { border-radius: 0px; }")
        );
        assert!(!dim.contains("rgba(0, 0, 0, 0.72)"));
        assert!(dim.contains("rgba(0, 0, 0, 0.534)"), "{dim}");
        // Each part's own look: only the bar's brightness thins the bar.
        let bar_only = css_for(
            &ALL,
            Look {
                panel: 0.6,
                ..Look::default()
            },
        );
        assert!(bar_only.contains("rgba(0, 0, 0, 0.534)"));
        assert!(bar_only.contains("rgba(54, 54, 58, 0.8)"), "{bar_only}");
    }

    /// Blur my Shell's stock pipelines' effects change the brightest
    /// backdrop each part shows, and its tint keeps white text at 4.5:1
    /// over whatever the effects make of any backdrop.
    #[test]
    fn tints_keep_their_contrast_over_the_pipelines_effects() {
        use tuna_shell_control::blur_effect::apply_all;
        use tuna_shell_control::BlurEffect;
        let pipelines: [(u32, Vec<BlurEffect>); 3] = [
            // Default (Light mode): white overlay at half.
            (
                1000,
                vec![BlurEffect::Color {
                    rgba_milli: [1000, 1000, 1000, 500],
                    blend_mode: 3,
                }],
            ),
            // Classic Dark Background.
            (
                600,
                vec![BlurEffect::Color {
                    rgba_milli: [400, 400, 400, 350],
                    blend_mode: 17,
                }],
            ),
            // Liquid Glass (no blur), and a white Normal colour over a
            // dimmed blur, which brings the worst case back to white.
            (
                1000,
                vec![
                    BlurEffect::Luminosity {
                        brightness_shift_milli: 0,
                        brightness_multiplicator_milli: 1000,
                        contrast_milli: 1000,
                        contrast_center_milli: 500,
                        saturation_multiplicator_milli: 1100,
                    },
                    BlurEffect::Noise {
                        noise_milli: 100,
                        lightness_milli: 400,
                    },
                ],
            ),
        ];
        let mut extra = pipelines.to_vec();
        extra.push((
            300,
            vec![BlurEffect::Color {
                rgba_milli: [1000; 4],
                blend_mode: 0,
            }],
        ));
        for (brightness_milli, effects) in extra {
            let styles: Vec<PartBlurStyle> = BlurPart::ALL
                .into_iter()
                .map(|part| PartBlurStyle {
                    part,
                    sigma: 15,
                    brightness_milli,
                    effects: effects.clone(),
                })
                .collect();
            let look = Look::of(&styles, false);
            let b = f64::from(brightness_milli) / 1000.0;
            for tint in [PANEL_TINT, MENU_TINT, BANNER_TINT, OSD_TINT, FOLDER_TINT] {
                let thinned = tint.over_brightness(look.panel);
                for step in 0..=10 {
                    let grey = (b * f64::from(step) / 10.0) as f32;
                    for random in [0.0, 1.0] {
                        let shown = apply_all(&effects, [grey; 3], random).map(f64::from);
                        let ratio = contrast(WHITE, tinted(thinned, shown));
                        assert!(ratio >= 4.5, "{tint:?} over {effects:?}: {ratio}");
                    }
                }
            }
        }
        // The light overlay keeps white white: GNOME's colours.
        let light = Look::of(
            &[PartBlurStyle {
                part: BlurPart::Panel,
                sigma: 15,
                brightness_milli: 1000,
                effects: pipelines[0].1.clone(),
            }],
            false,
        );
        assert_eq!(light.panel, 1.0);
        // Classic dark darkens the brightest backdrop under 0.6.
        let dark = Look::of(
            &[PartBlurStyle {
                part: BlurPart::Panel,
                sigma: 15,
                brightness_milli: 600,
                effects: pipelines[1].1.clone(),
            }],
            false,
        );
        assert!(dark.panel < 0.6, "{dark:?}");
        assert_eq!(dark.dash, 1.0, "a part not sent keeps Mutter's look");
    }

    #[test]
    fn blur_my_shells_switches_turn_parts_off() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let bms = BlurMyShell {
            panel: Some(fixture.settings(PANEL_SCHEMA)),
            dash: Some(fixture.settings(DASH_SCHEMA)),
            popup: Some(fixture.settings(POPUP_SCHEMA)),
            appfolder: Some(fixture.settings(APPFOLDER_SCHEMA)),
            overview: Some(fixture.settings(OVERVIEW_SCHEMA)),
            lockscreen: Some(fixture.settings(LOCKSCREEN_SCHEMA)),
        };
        // The extension's defaults leave every part on.
        assert_eq!(ON.with_blur_my_shell(&bms), ON);
        assert_eq!(
            ON.with_blur_my_shell(&BlurMyShell::default()),
            ON,
            "no schema: Tuna's keys alone"
        );
        let popup = bms.popup.as_ref().unwrap();
        popup.set_boolean("blur-osds", false).unwrap();
        popup.set_boolean("blur-quick-settings", false).unwrap();
        let prefs = ON.with_blur_my_shell(&bms);
        assert!(!prefs.popups.osds && prefs.popups.menus && !prefs.quick_settings);
        // The pop-ups Blur my Shell 2 added, each by its own switch.
        for key in [
            "blur-candidates",
            "blur-keyboard",
            "blur-screenshot",
            "blur-behind-dialogs",
        ] {
            assert!(popup.boolean(key), "{key} defaults on");
            popup.set_boolean(key, false).unwrap();
        }
        let prefs = ON.with_blur_my_shell(&bms);
        assert!(
            !prefs.popups.candidates
                && !prefs.popups.keyboard
                && !prefs.popups.screenshot
                && !prefs.popups.behind_dialogs
                && prefs.popups.menus
        );
        let only = |popups: Popups| {
            css_for(
                &Blurred {
                    popups,
                    ..Blurred::default()
                },
                Look::default(),
            )
        };
        let none = only(Popups::NONE);
        for (popups, selector) in [
            (
                Popups {
                    candidates: true,
                    ..Popups::NONE
                },
                ".candidate-popup-content {",
            ),
            (
                Popups {
                    keyboard: true,
                    ..Popups::NONE
                },
                "#keyboard {",
            ),
            (
                Popups {
                    screenshot: true,
                    ..Popups::NONE
                },
                ".screenshot-ui-panel {",
            ),
            (
                Popups {
                    behind_dialogs: true,
                    ..Popups::NONE
                },
                "window.tuna-audio-device-selection {",
            ),
        ] {
            assert!(only(popups).contains(selector), "{selector}");
            assert!(!none.contains(selector), "{selector}");
        }
        popup.set_boolean("blur", false).unwrap();
        let prefs = ON.with_blur_my_shell(&bms);
        assert_eq!(prefs.popups, Popups::NONE);
        bms.panel
            .as_ref()
            .unwrap()
            .set_boolean("blur", false)
            .unwrap();
        bms.overview
            .as_ref()
            .unwrap()
            .set_boolean("blur", false)
            .unwrap();
        bms.appfolder
            .as_ref()
            .unwrap()
            .set_boolean("blur", false)
            .unwrap();
        let prefs = ON.with_blur_my_shell(&bms);
        assert!(!prefs.panel && !prefs.overview && !prefs.app_folder && prefs.dash);
        // Tuna's own popups key turns them all off.
        let settings = fixture.settings(SCHEMA);
        settings.set_boolean("popups", false).unwrap();
        assert_eq!(Prefs::read(Some(&settings)).popups, Popups::NONE);
    }

    /// Blur my Shell's light components keep their dark text at AA over
    /// a black backdrop; dark and transparent ones keep white text at AA
    /// over a white wallpaper at any overview brightness.
    #[test]
    fn overview_components_keep_their_text_at_aa() {
        let black = [0.0; 3];
        let light = tinted(LIGHT_COMPONENT, black);
        let text = over([0.0; 3], 0.85, light);
        assert!(contrast(text, light) >= 4.5, "{}", contrast(text, light));
        let text = over([0.0; 3], 0.85, tinted(LIGHT_COMPONENT, WHITE));
        assert!(contrast(text, tinted(LIGHT_COMPONENT, WHITE)) >= 4.5);
        for step in 0..=20 {
            let b = f64::from(step) / 20.0;
            for rgb in [DARK_COMPONENT, TRANSPARENT_COMPONENT] {
                let tint = text_safe(rgb, b);
                let ratio = contrast(WHITE, tinted(tint, [b; 3]));
                assert!(ratio >= 4.5, "{rgb:?} at {b}: {ratio}");
            }
        }
        // Blur my Shell's 0.6 leaves the black at about a quarter.
        assert!(text_safe(TRANSPARENT_COMPONENT, 0.6).alpha < 0.25);
        assert_eq!(text_safe(TRANSPARENT_COMPONENT, 0.4).alpha, 0.0);
        for style in [
            ComponentStyle::Light,
            ComponentStyle::Dark,
            ComponentStyle::Transparent,
        ] {
            let css = components_css(style, 0.6);
            assert!(css.contains(".tuna-overview-search entry.search"));
            assert!(css.contains(".tuna-overview-grid .grid-tile.app-folder {"));
            assert!(!css.contains("backdrop-filter"), "no blur asked of GTK");
        }
        assert!(components_css(ComponentStyle::Light, 0.6).contains("rgba(0, 0, 0, 0.85)"));
    }

    #[test]
    fn the_overview_blur_needs_only_the_keys_and_no_high_contrast() {
        assert!(overview_blurred(ON, false));
        assert!(!overview_blurred(ON, true));
        assert!(!overview_blurred(Prefs::default(), false));
        assert!(!overview_blurred(
            Prefs {
                overview: false,
                ..ON
            },
            false
        ));
        // The popups follow the shell blur like the other parts.
        assert_eq!(blurred(ON, Conditions::default()).popups, Popups::NONE);
        assert_eq!(blurred(ON, SUPPORTED).popups, Popups::ALL);
    }
}
