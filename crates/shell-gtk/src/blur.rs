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
//! `WindowNearPanel`). The Power Saver profile turns every blur off, the
//! compositor's too, unless Blur my Shell's `power-saver` key is false
//! (extension.js). High contrast turns the blur off, and so does a
//! GTK too old to send regions or a compositor that does not offer blur:
//! the parts then keep GNOME's opaque colours rather than going
//! translucent with nothing blurred behind them.
//!
//! Blur my Shell's popup, appfolder and overview components are built in
//! too: the shell's menus, date menu, notification banners, OSDs, Alt+Tab
//! switcher, dialogs and the dimmed screen behind them, IBus candidates,
//! on-screen keyboard, the screenshot UI's panel and the size shown over a
//! window being resized (`popups`), the app folder dialog (`app-folder`)
//! and the overview's backdrop, the wallpaper blurred (`overview`, drawn
//! by the compositor from `SetOverviewBlur`). Blur my Shell's own
//! switches and pipelines apply as well (blur_my_shell.rs). Its lockscreen
//! component restyles the lock background GNOME already blurs, only with
//! pipelines set ([`lock_blur`], `SetLockBlur`). With `static-blur`, the
//! default, the bar and the dock show the wallpaper blurred once instead of
//! the live scene ([`ShellBlur::static_blur`]).
//!
//! The translucent colours keep the bar's white text at WCAG AA (4.5:1)
//! over the worst backdrop, a white wallpaper (blurring and Mutter's 1.25
//! saturation leave white white), on every button highlight; the dash's
//! running dots keep 3:1 ([`tests`]). A `brightness` under 1 darkens that
//! worst backdrop, so the colours thin out to the alpha that keeps the
//! same contrast ([`Tint::over_brightness`]), each part's at its own
//! pipeline's brightness ([`Look`]): Blur my Shell's 0.6 shows much more
//! of the blur, as it does in GNOME.

use crate::gtk;
use gtk::prelude::*;
use std::cell::{Cell, OnceCell};
use std::rc::{Rc, Weak};
use tuna_shell_control::features::lock_effects::LockEffects;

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
/// OSDs', the resize popup's and the Alt+Tab switcher's #2e2e33
/// (%osd_panel), at 80%.
const OSD_TINT: Tint = Tint {
    rgb: [0x2e, 0x2e, 0x33],
    alpha: 0.8,
};
/// IBus candidates' #36363a.
const CANDIDATE_TINT: Tint = Tint {
    rgb: [0x36, 0x36, 0x3a],
    alpha: 0.8,
};
/// The on-screen keyboard's #2e2e33.
const KEYBOARD_TINT: Tint = Tint {
    rgb: [0x2e, 0x2e, 0x33],
    alpha: 0.8,
};
/// The screenshot UI panel's #2e2e33 (.screenshot-ui-panel), at 80%. Never
/// thinned by [`Tint::over_brightness`]: outside screencast mode the panel
/// sits over the frozen screen its own window paints, so GTK blurs that
/// picture itself and the compositor's pipeline does not darken it. A
/// thinner tint would take white text under 4.5:1.
const SCREENSHOT_TINT: Tint = Tint {
    rgb: [0x2e, 0x2e, 0x33],
    alpha: 0.8,
};
/// The screenshot panel's largest corner radius: half its 168px height
/// (screenshot_ui.rs).
const SCREENSHOT_RADIUS_MAX: i32 = 84;
/// The app folder dialog's #38383b, at 80%.
const FOLDER_TINT: Tint = Tint {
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
            screenshot_radius: 32,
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
        qs = QUICK_SETTINGS_TINT.over_brightness(look.popup).css(),
        qs_dimmed = QUICK_SETTINGS_DIMMED_TINT.over_brightness(look.popup).css(),
    );
    let popups = blurred.popups;
    let mut rule = |on: bool, selector: &str, tint: Tint| {
        if on {
            css.push_str(&format!(
                "{selector} {{ background-color: {}; {blur} }}\n",
                tint.css()
            ));
        }
    };
    rule(
        popups.menus,
        "popover.tuna-shell-popover:not(.tuna-qs):not(.tuna-cal) > contents",
        MENU_TINT.over_brightness(look.popup),
    );
    rule(
        popups.calendar,
        "popover.tuna-cal > contents",
        MENU_TINT.over_brightness(look.popup),
    );
    rule(
        popups.notifications,
        "window.tuna-banners .message.banner",
        BANNER_TINT.over_brightness(look.popup),
    );
    rule(
        popups.osds,
        "window.tuna-osd .osd-window",
        OSD_TINT.over_brightness(look.popup),
    );
    rule(
        popups.switchers,
        // Every list, the window switcher's too; not its icons' twin,
        // which lies over the window images and stays unpainted.
        ".tuna-switcher .switcher-list:not(.switcher-icons)",
        OSD_TINT.over_brightness(look.popup),
    );
    rule(
        popups.dialogs,
        ".tuna-end-session .modal-dialog, .tuna-audio-device-selection .modal-dialog, .tuna-close-dialog .modal-dialog",
        MENU_TINT.over_brightness(look.popup),
    );
    rule(
        popups.candidates,
        "window.tuna-ibus-candidates .candidate-popup-content",
        CANDIDATE_TINT.over_brightness(look.popup),
    );
    rule(
        popups.keyboard,
        "window.tuna-osk #keyboard",
        KEYBOARD_TINT.over_brightness(look.popup),
    );
    rule(
        popups.resize,
        "window.tuna-resize-popup .resize-popup",
        OSD_TINT.over_brightness(look.popup),
    );
    rule(
        blurred.app_folder,
        "window.tuna-folder-dialog .app-folder-dialog",
        FOLDER_TINT.over_brightness(look.app_folder),
    );
    if popups.dialog_backdrops {
        // The full-screen windows of the shell's modal dialogs. No colour:
        // their vignette (style.css) dims the blurred screen as it did the
        // sharp one. The close dialog only shades its own window.
        css.push_str(&format!(
            "window.tuna-end-session, window.tuna-audio-device-selection {{ {blur} }}\n"
        ));
    }
    if popups.screenshot {
        css.push_str(&format!(
            "window.tuna-screenshot-ui .screenshot-ui-panel {{ background-color: {}; {blur} border-radius: {}px; }}\n",
            SCREENSHOT_TINT.css(),
            look.screenshot_radius.clamp(0, SCREENSHOT_RADIUS_MAX),
        ));
    }
    css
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
struct OverviewPalette {
    /// Text and icons.
    text: [u8; 3],
    /// The search entry, the dash and folders at rest.
    fill: Tint,
    /// The search entry and folders under the pointer.
    hover: Tint,
    /// The search entry while typing.
    typing: Tint,
    /// The dash's hover and checked overlays: colour and alphas.
    highlight: ([u8; 3], [f64; 2]),
    /// The focus and urgent launcher rings, where style.css's would not
    /// show.
    rings: Option<([u8; 3], [u8; 3])>,
}

/// White, the text of the dark overview styles.
const LIGHT_TEXT: [u8; 3] = [0xff; 3];
/// The text of the light overview style.
const DARK_TEXT: [u8; 3] = [0x22, 0x22, 0x26];

impl OverviewStyle {
    /// The colours over a backdrop at the overview's `brightness`. The dark
    /// styles thin with it ([`Tint::over_brightness`]); the light style's
    /// worst backdrop is black, which no brightness changes.
    fn palette(self, brightness: f64) -> OverviewPalette {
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
fn styles_dash(prefs: Prefs, transparent: bool) -> bool {
    prefs.dash && !transparent
}

/// The rules of a component `style`, over the overview's backdrop at
/// `brightness`. They need no `backdrop-filter`: the compositor has
/// blurred what is behind.
fn overview_css(style: OverviewStyle, brightness: f64, dash: bool) -> String {
    let palette = style.palette(brightness);
    let solid = |rgb| Tint { rgb, alpha: 1.0 }.css();
    let (highlight, [hover, checked]) = palette.highlight;
    let lit = |alpha| {
        Tint {
            rgb: highlight,
            alpha,
        }
        .css()
    };
    let search = ".tuna-overview-search entry.search";
    let folder = ".tuna-overview-grid .grid-tile.app-folder";
    let fill = palette.fill.css();
    let over = palette.hover.css();
    let text = solid(palette.text);
    let mut css = format!(
        "{search} {{ background-color: {fill}; color: {text}; }}
{search}:hover {{ background-color: {over}; color: {text}; }}
{search}:not(.idle) {{ background-color: {typing}; color: {text}; }}
{search} image,
{search}:not(.idle) image,
{search} text > placeholder {{ color: {text}; opacity: 1; }}
{folder} {{ background-color: {fill}; color: {text}; }}
{folder}:hover,
{folder}:focus-visible,
{folder}.menu-open {{ background-color: {over}; }}
",
        typing = palette.typing.css(),
    );
    let tile = ".overview-dash .dash-tile";
    if dash {
        let part = |alpha| {
            Tint {
                rgb: palette.text,
                alpha,
            }
            .css()
        };
        css.push_str(&format!(
            ".overview-dash,
.overview-dash.tuna-blur {{ background-color: {fill}; }}
{tile} .overview-icon {{ background-color: transparent; color: {text}; }}
{tile}:hover .overview-icon,
{tile}.menu-open .overview-icon {{ background-color: {lit_hover}; }}
{tile}:checked .overview-icon {{ background-color: {lit_checked}; }}
.overview-dash .app-grid-running-dot,
.overview-dash .dock-indicator > box {{ background-color: {text}; }}
.overview-dash .dash-separator {{ background-color: {separator}; }}
.overview-dash .dash-placeholder {{ background-color: {placeholder}; }}
",
            lit_hover = lit(hover),
            lit_checked = lit(checked),
            separator = part(0.2),
            placeholder = part(0.2),
        ));
    }
    if let Some((focus, urgent)) = palette.rings {
        let (focus, urgent) = (solid(focus), solid(urgent));
        css.push_str(&format!(
            "{search}:not(.idle) {{ box-shadow: inset 0 0 0 2px {focus}; }}
{folder}:focus-visible {{ box-shadow: inset 0 0 0 2px {focus}; }}
"
        ));
        if dash {
            css.push_str(&format!(
                "{tile} .launcher-entry.launcher-urgent {{ box-shadow: 0 0 0 2px {urgent}; }}\n"
            ));
        }
    }
    css
}

/// The parts' rules, then the overview components', which win over them.
/// A sheet already `loaded` is emptied rather than left as it was.
fn sheet(parts: Option<String>, overview: Option<String>, loaded: bool) -> Option<String> {
    (loaded || parts.is_some() || overview.is_some())
        .then(|| parts.unwrap_or_default() + &overview.unwrap_or_default())
}

/// The stylesheet to load now, or `None` before any part was blurred.
/// Once one is `loaded` it is replaced even when nothing is blurred any
/// more: the pop-ups' rules have no [`BLURRED`] class to lose, so they
/// would stay translucent. What is left then only applies to
/// [`BLURRED`] parts, and lets the bar fade to opaque.
fn stylesheet(blurred: &Blurred, look: Look, loaded: bool) -> Option<String> {
    (loaded || *blurred != Blurred::default()).then(|| css_for(blurred, look))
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
fn power_saver_stops_blur(style: Option<&gio::Settings>, power_saver: bool) -> bool {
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
    /// The parts that carry [`BLURRED`]: bar, dash, quick settings
    /// (`None` in tests, which have no display).
    widgets: Option<[gtk::Widget; 3]>,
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
    /// The lock background's blur now ([`lock_blur`]).
    lock: Cell<Option<(u32, u32)>>,
    lock_effects: Cell<LockEffects>,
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
    /// The [`css`] rules, once a part was blurred, and the overview's
    /// component rules.
    style: OnceCell<gtk::CssProvider>,
    /// A part was blurred once, so the parts' rules stay loaded.
    parts_ruled: Cell<bool>,
    /// The overview components' style now ([`overview_style`]).
    components: Cell<Option<OverviewStyle>>,
    /// What follows a settings change ([`ShellBlur::watch`]).
    on_settings: std::cell::RefCell<Option<Rc<dyn Fn()>>>,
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
            widgets: Some([
                panel.clone().upcast(),
                dash.clone().upcast(),
                quick_settings.clone().upcast(),
            ]),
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
            css: Default::default(),
            windows: Default::default(),
            now: Cell::default(),
            shown: Cell::default(),
            supported: Cell::new(None),
            probes: Cell::new(0),
            me: OnceCell::new(),
            style: OnceCell::new(),
            parts_ruled: Cell::new(false),
            components: Cell::new(None),
            on_settings: Default::default(),
        });
        blur.follow();
        blur.apply();
        blur
    }

    /// Apply every change to the settings the blur reads.
    fn follow(self: &Rc<Self>) {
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
    /// dock. None while the blur is off, so that the compositor keeps no
    /// copy of the wallpaper then.
    pub fn static_blur(&self) -> tuna_shell_control::features::static_blur::StaticBlur {
        let on = self.prefs().enabled;
        let is_static = |part| on && crate::blur_my_shell::switch(part, "static-blur");
        tuna_shell_control::features::static_blur::StaticBlur {
            panel: is_static(self.bms.panel.as_ref()),
            dash_to_dock: is_static(self.bms.dash.as_ref()),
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
    fn look(&self) -> Look {
        let brightness = |part| f64::from(self.part_style(part).1) / 1000.0;
        Look {
            panel: brightness(self.bms.panel.as_ref()),
            dash: brightness(self.bms.dash.as_ref()),
            popup: brightness(self.bms.popup.as_ref()),
            app_folder: brightness(self.bms.appfolder.as_ref()),
            dash_transparent: crate::blur_my_shell::dash_transparent(self.bms.dash.as_ref()),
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
    /// the blur: every blur, the compositor's too, needs `enabled`.
    fn prefs(&self) -> Prefs {
        let mut prefs = Prefs::read(self.settings.as_ref()).with_blur_my_shell(&self.bms);
        prefs.enabled |=
            crate::dock::shell_extension_enabled(self.shell.as_ref(), &[EXTENSION_UUID]);
        prefs.enabled &=
            !power_saver_stops_blur(self.style_settings.as_ref(), self.now.get().power_saver);
        prefs
    }

    fn apply(&self) {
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
        let lock = lock_blur(
            prefs,
            now.high_contrast,
            self.style_settings.as_ref(),
            self.bms.lockscreen.as_ref(),
            crate::blur_my_shell::dark_style(self.interface.as_ref()),
        );
        if self.lock.replace(lock) != lock {
            eprintln!("tuna-shell-gtk: lock blur: {lock:?}");
        }
        let effects = lock_effects(
            prefs,
            now.high_contrast,
            self.style_settings.as_ref(),
            self.bms.lockscreen.as_ref(),
            crate::blur_my_shell::dark_style(self.interface.as_ref()),
        );
        if self.lock_effects.replace(effects) != effects {
            eprintln!("tuna-shell-gtk: lock effects: {effects:?}");
        }
        // Nothing is asked of GTK or the compositor while blur is off.
        now.supported = prefs.enabled && self.supported();
        let blurred = blurred(prefs, now);
        let parts = stylesheet(&blurred, self.look(), self.parts_ruled.get());
        self.parts_ruled.set(parts.is_some());
        let components = overview_style(
            prefs,
            now,
            self.bms.overview.as_ref(),
            crate::blur_my_shell::dark_style(self.interface.as_ref()),
        );
        if self.components.replace(components) != components {
            eprintln!("tuna-shell-gtk: overview component style: {components:?}");
        }
        let brightness = overview.map_or(1.0, |(_, milli)| f64::from(milli.min(1000)) / 1000.0);
        let dash = styles_dash(
            prefs,
            crate::blur_my_shell::dash_transparent(self.bms.dash.as_ref()),
        );
        let components = components.map(|style| overview_css(style, brightness, dash));
        if let Some(rules) = sheet(parts, components, self.style.get().is_some()) {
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
        let on = [blurred.panel, blurred.dash, blurred.quick_settings];
        for (widget, on) in self.widgets.iter().flatten().zip(on) {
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
        lockscreen: true,
    };
    const SUPPORTED: Conditions = Conditions {
        supported: true,
        high_contrast: false,
        overview: false,
        window_near_panel: false,
        power_saver: false,
    };
    const ALL: Blurred = Blurred {
        panel: true,
        dash: true,
        quick_settings: true,
        popups: Popups::ALL,
        app_folder: true,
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

    /// `blur-on-overview` is off by default, follows the key live, and is
    /// off while no window is blurred.
    #[test]
    fn blur_on_overview_is_opt_in_live_and_needs_application_blur() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let apps = fixture.settings(APPS_SCHEMA);
        let key = apps.settings_schema().unwrap().key("blur-on-overview");
        assert_eq!(key.value_type().as_str(), "b");
        assert_eq!(key.default_value().get::<bool>(), Some(false));
        let blur = Rc::new(ShellBlur {
            apps: Some(apps.clone()),
            ..shell_blur(&fixture.settings(STYLE_SCHEMA), BlurMyShell::default())
        });
        blur.follow();
        let asked = Rc::new(Cell::new(0));
        let seen = asked.clone();
        blur.watch(Rc::new(move || seen.set(seen.get() + 1)));
        *blur.windows.borrow_mut() = WindowBlur {
            all: true,
            ..WindowBlur::default()
        };
        assert!(!blur.overview_window_blur().on);
        let context = glib::MainContext::default();
        apps.set_boolean("blur-on-overview", true).unwrap();
        dispatch_until(&context, || asked.get() >= 1);
        // `apply` reads the windows anew: here the shell blur is off.
        assert!(!blur.overview_window_blur().on);
        *blur.windows.borrow_mut() = WindowBlur {
            all: true,
            ..WindowBlur::default()
        };
        assert!(blur.overview_window_blur().on);
        apps.set_boolean("blur-on-overview", false).unwrap();
        assert!(!blur.overview_window_blur().on);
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
            CANDIDATE_TINT,
            KEYBOARD_TINT,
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
    fn candidate_and_keyboard_rules_follow_switches_and_keep_wcag_contrast() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let popup = fixture.settings(POPUP_SCHEMA);
        let bms = BlurMyShell {
            popup: Some(popup.clone()),
            ..BlurMyShell::default()
        };
        let css = |bms: &BlurMyShell| {
            css_for(
                &blurred(ON.with_blur_my_shell(bms), SUPPORTED),
                Look::default(),
            )
        };
        let candidate_rule = "window.tuna-ibus-candidates .candidate-popup-content {";
        let keyboard_rule = "window.tuna-osk #keyboard {";
        assert!(css(&bms).contains(candidate_rule));
        assert!(css(&bms).contains(keyboard_rule));
        popup.set_boolean("blur-candidates", false).unwrap();
        assert!(!css(&bms).contains(candidate_rule));
        assert!(css(&bms).contains(keyboard_rule));
        popup.set_boolean("blur-candidates", true).unwrap();
        popup.set_boolean("blur-keyboard", false).unwrap();
        assert!(css(&bms).contains(candidate_rule));
        assert!(!css(&bms).contains(keyboard_rule));
        popup.set_boolean("blur", false).unwrap();
        assert!(!css(&bms).contains(candidate_rule));
        assert!(!css(&bms).contains(keyboard_rule));

        for tint in [CANDIDATE_TINT, KEYBOARD_TINT] {
            for step in 0..=20 {
                let brightness = f64::from(step) / 20.0;
                let ratio = contrast(
                    WHITE,
                    tinted(tint.over_brightness(brightness), [brightness; 3]),
                );
                assert!(ratio >= 4.5, "{tint:?} at brightness {brightness}: {ratio}");
            }
        }
    }

    /// `blur-behind-dialogs` blurs the screen behind a modal dialog,
    /// `blur-dialogs` its card: each works with the other off.
    #[test]
    fn the_dialog_backdrop_follows_its_own_switch_and_adds_no_colour() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let popup = fixture.settings(POPUP_SCHEMA);
        let bms = BlurMyShell {
            popup: Some(popup.clone()),
            ..BlurMyShell::default()
        };
        let css = |prefs: Prefs, now: Conditions| {
            css_for(
                &blurred(prefs.with_blur_my_shell(&bms), now),
                Look::default(),
            )
        };
        // No colour: style.css's vignette alone dims the blurred screen.
        let backdrop = "window.tuna-end-session, window.tuna-audio-device-selection { backdrop-filter: blur(24px); }\n";
        let card = ".tuna-close-dialog .modal-dialog {";
        let on = css(ON, SUPPORTED);
        assert!(on.contains(backdrop) && on.contains(card), "{on}");
        popup.set_boolean("blur-behind-dialogs", false).unwrap();
        assert_eq!(
            css(ON, SUPPORTED),
            on.replace(backdrop, ""),
            "the switch removes the backdrop's rule alone"
        );
        popup.set_boolean("blur-behind-dialogs", true).unwrap();
        assert_eq!(css(ON, SUPPORTED), on);
        popup.set_boolean("blur-dialogs", false).unwrap();
        let no_card = css(ON, SUPPORTED);
        assert!(no_card.contains(backdrop) && !no_card.contains(card));
        popup.set_boolean("blur-dialogs", true).unwrap();
        let disabled = Prefs {
            enabled: false,
            ..ON
        };
        let high_contrast = Conditions {
            high_contrast: true,
            ..SUPPORTED
        };
        assert!(!css(disabled, SUPPORTED).contains(backdrop));
        assert!(!css(ON, high_contrast).contains(backdrop));
        popup.set_boolean("blur", false).unwrap();
        assert!(!css(ON, SUPPORTED).contains(backdrop));

        // The card's tint keeps white text readable even undimmed.
        for step in 0..=20 {
            let brightness = f64::from(step) / 20.0;
            let ratio = contrast(
                WHITE,
                tinted(MENU_TINT.over_brightness(brightness), [brightness; 3]),
            );
            assert!(ratio >= 4.5, "brightness {brightness}: {ratio}");
        }
    }

    /// `blur-resize-popups` turns the resize popup's rule alone off.
    #[test]
    fn the_resize_popup_follows_its_switch_and_keeps_wcag_contrast() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let popup = fixture.settings(POPUP_SCHEMA);
        let bms = BlurMyShell {
            popup: Some(popup.clone()),
            ..BlurMyShell::default()
        };
        let css = |prefs: Prefs, now: Conditions| {
            css_for(
                &blurred(prefs.with_blur_my_shell(&bms), now),
                Look::default(),
            )
        };
        let selector = "window.tuna-resize-popup .resize-popup {";
        let rule = format!(
            "{selector} background-color: rgba(46, 46, 51, 0.8); backdrop-filter: blur(24px); }}\n"
        );
        let on = css(ON, SUPPORTED);
        assert!(on.contains(&rule), "{on}");
        popup.set_boolean("blur-resize-popups", false).unwrap();
        assert_eq!(css(ON, SUPPORTED), on.replace(&rule, ""));
        popup.set_boolean("blur-resize-popups", true).unwrap();
        assert_eq!(css(ON, SUPPORTED), on);
        let disabled = Prefs {
            enabled: false,
            ..ON
        };
        let high_contrast = Conditions {
            high_contrast: true,
            ..SUPPORTED
        };
        assert!(!css(disabled, SUPPORTED).contains(selector));
        assert!(!css(ON, high_contrast).contains(selector));
        popup.set_boolean("blur", false).unwrap();
        assert!(!css(ON, SUPPORTED).contains(selector));

        for step in 0..=20 {
            let brightness = f64::from(step) / 20.0;
            let ratio = contrast(
                WHITE,
                tinted(OSD_TINT.over_brightness(brightness), [brightness; 3]),
            );
            assert!(ratio >= 4.5, "brightness {brightness}: {ratio}");
        }
    }

    /// The screenshot UI's panel follows `blur-screenshot` and keeps one
    /// tint whatever the popup pipeline's brightness: it blurs its own
    /// window's frozen picture, which no pipeline darkens.
    #[test]
    fn the_screenshot_panel_follows_its_switch_and_corner_radius() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let root = fixture.settings(STYLE_SCHEMA);
        let popup = fixture.settings(POPUP_SCHEMA);
        let bms = BlurMyShell {
            popup: Some(popup.clone()),
            ..BlurMyShell::default()
        };
        let blur = shell_blur(&root, bms.clone());
        let css = |prefs: Prefs, now: Conditions| {
            css_for(&blurred(prefs.with_blur_my_shell(&bms), now), blur.look())
        };
        let selector = "window.tuna-screenshot-ui .screenshot-ui-panel {";
        let rule = |radius: i32| {
            format!(
                "{selector} background-color: rgba(46, 46, 51, 0.8); backdrop-filter: blur(24px); border-radius: {radius}px; }}\n"
            )
        };
        let on = css(ON, SUPPORTED);
        assert!(on.contains(&rule(32)), "{on}");
        // Half the panel's height at most, never negative.
        for (radius, drawn) in [(0, 0), (10, 10), (84, 84), (85, 84), (500, 84), (-5, 0)] {
            popup.set_int("screenshot-corner-radius", radius).unwrap();
            let css = css(ON, SUPPORTED);
            assert!(css.contains(&rule(drawn)), "{radius}: {css}");
        }
        popup.reset("screenshot-corner-radius");
        root.set_double("brightness", 0.3).unwrap();
        let dim = css(ON, SUPPORTED);
        assert!(dim.contains(&rule(32)), "{dim}");
        root.reset("brightness");

        popup.set_boolean("blur-screenshot", false).unwrap();
        assert_eq!(
            css(ON, SUPPORTED),
            on.replace(&rule(32), ""),
            "the switch removes the panel's rule alone"
        );
        popup.set_boolean("blur-screenshot", true).unwrap();
        assert_eq!(css(ON, SUPPORTED), on);
        let disabled = Prefs {
            enabled: false,
            ..ON
        };
        let high_contrast = Conditions {
            high_contrast: true,
            ..SUPPORTED
        };
        assert!(!css(disabled, SUPPORTED).contains(selector));
        assert!(!css(ON, high_contrast).contains(selector));
        popup.set_boolean("blur", false).unwrap();
        assert!(!css(ON, SUPPORTED).contains(selector));

        // The frozen picture may be anything from white to black.
        for step in 0..=20 {
            let backdrop = [f64::from(step) / 20.0; 3];
            let ratio = contrast(WHITE, tinted(SCREENSHOT_TINT, backdrop));
            assert!(ratio >= 4.5, "backdrop {backdrop:?}: {ratio}");
        }
    }

    #[test]
    fn the_switcher_rule_blurs_the_window_list_but_not_its_icons() {
        let all = css_for(&ALL, Look::default());
        let rules: Vec<&str> = all
            .lines()
            .filter(|line| line.starts_with(".tuna-switcher "))
            .collect();
        assert_eq!(rules.len(), 1, "{rules:?}");
        let selector = rules[0].split(" {").next().unwrap();
        // The icons' twin lies over the window images: it stays unpainted.
        assert_eq!(
            selector,
            ".tuna-switcher .switcher-list:not(.switcher-icons)"
        );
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
            ".tuna-switcher .switcher-list:not(.switcher-icons) {",
            ".tuna-close-dialog .modal-dialog {",
            "window.tuna-folder-dialog .app-folder-dialog {",
            "window.tuna-ibus-candidates .candidate-popup-content {",
            "window.tuna-osk #keyboard {",
            "window.tuna-screenshot-ui .screenshot-ui-panel {",
            "window.tuna-resize-popup .resize-popup {",
        ] {
            assert!(all.contains(selector), "{selector}");
        }
        assert_eq!(all.matches("backdrop-filter: blur(24px);").count(), 15);
        let no_candidates = css_for(
            &Blurred {
                popups: Popups {
                    candidates: false,
                    ..Popups::ALL
                },
                ..ALL
            },
            Look::default(),
        );
        assert!(!no_candidates.contains("window.tuna-ibus-candidates .candidate-popup-content {"));
        assert!(no_candidates.contains("window.tuna-osk #keyboard {"));
        let no_keyboard = css_for(
            &Blurred {
                popups: Popups {
                    keyboard: false,
                    ..Popups::ALL
                },
                ..ALL
            },
            Look::default(),
        );
        assert!(no_keyboard.contains("window.tuna-ibus-candidates .candidate-popup-content {"));
        assert!(!no_keyboard.contains("window.tuna-osk #keyboard {"));
        // Brightness 0.6 thins the bar's black.
        let dim = css_for(
            &ALL,
            Look {
                panel: 0.6,
                dash_transparent: true,
                ..Look::default()
            },
        );
        assert!(!dim.contains("rgba(0, 0, 0, 0.72)"));
        assert!(dim.contains("rgba(0, 0, 0, 0.534)"), "{dim}");
    }

    #[test]
    fn turning_blur_off_live_replaces_the_popups_rules() {
        let high_contrast = Conditions {
            high_contrast: true,
            ..SUPPORTED
        };
        let disabled = Prefs {
            enabled: false,
            ..ON
        };
        for off in [blurred(ON, high_contrast), blurred(disabled, SUPPORTED)] {
            assert_eq!(
                stylesheet(&off, Look::default(), false),
                None,
                "nothing is loaded before a part is blurred"
            );
            let css = stylesheet(&off, Look::default(), true)
                .expect("the stylesheet of the blurred shell is replaced");
            // Every rule left that blurs or tints needs the class the
            // bar, the dash and quick settings lose.
            for rule in css.split_inclusive('}') {
                assert!(
                    rule.contains(".tuna-blur") || !rule.contains("background-color:"),
                    "{rule}"
                );
                assert!(
                    rule.contains(".tuna-blur") || !rule.contains("backdrop-filter:"),
                    "{rule}"
                );
            }
            // The bar still fades to opaque.
            assert!(css.contains("window.tuna-panel > box {\n  transition:"));
        }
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
        popup.set_boolean("blur-candidates", false).unwrap();
        let prefs = ON.with_blur_my_shell(&bms);
        assert!(!prefs.popups.candidates && prefs.popups.keyboard);
        let css = css_for(&blurred(prefs, SUPPORTED), Look::default());
        assert!(!css.contains("window.tuna-ibus-candidates .candidate-popup-content {"));
        assert!(css.contains("window.tuna-osk #keyboard {"));
        popup.set_boolean("blur-keyboard", false).unwrap();
        let prefs = ON.with_blur_my_shell(&bms);
        assert!(!prefs.popups.candidates && !prefs.popups.keyboard);
        let css = css_for(&blurred(prefs, SUPPORTED), Look::default());
        assert!(!css.contains("window.tuna-ibus-candidates .candidate-popup-content {"));
        assert!(!css.contains("window.tuna-osk #keyboard {"));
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
        bms.lockscreen
            .as_ref()
            .unwrap()
            .set_boolean("blur", false)
            .unwrap();
        let prefs = ON.with_blur_my_shell(&bms);
        assert!(!prefs.panel && !prefs.overview && !prefs.app_folder && prefs.dash);
        assert!(!prefs.lockscreen);
        // Tuna's own popups key turns them all off.
        let settings = fixture.settings(SCHEMA);
        settings.set_boolean("popups", false).unwrap();
        assert_eq!(Prefs::read(Some(&settings)).popups, Popups::NONE);
    }

    /// The blur over Blur my Shell's settings alone, with no display.
    fn shell_blur(root: &gio::Settings, bms: BlurMyShell) -> ShellBlur {
        ShellBlur {
            widgets: None,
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
            css: Default::default(),
            windows: Default::default(),
            now: Cell::default(),
            shown: Cell::default(),
            supported: Cell::default(),
            probes: Cell::default(),
            me: OnceCell::new(),
            style: OnceCell::new(),
            parts_ruled: Cell::new(false),
            components: Cell::new(None),
            on_settings: Default::default(),
        }
    }

    /// The compositor draws each part at its own pipeline's brightness
    /// (`SetBlurPartStyle`), so each rule's tint thins by that one: by
    /// another part's, text over a brighter backdrop would lose its
    /// contrast.
    #[test]
    fn each_parts_tint_thins_by_its_own_pipelines_brightness() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let root = fixture.settings(STYLE_SCHEMA);
        let bms = BlurMyShell {
            panel: Some(fixture.settings(PANEL_SCHEMA)),
            dash: Some(fixture.settings(DASH_SCHEMA)),
            popup: Some(fixture.settings(POPUP_SCHEMA)),
            appfolder: Some(fixture.settings(APPFOLDER_SCHEMA)),
            overview: None,
            lockscreen: None,
        };
        // [panel, dash, popup, app folder]: a dim bar with bright pop-ups,
        // the reverse, and all four apart.
        for [panel, dash, popup, folder] in [
            [0.6, 1.0, 1.0, 1.0],
            [1.0, 0.6, 0.6, 0.6],
            [0.5, 0.7, 0.8, 0.9],
        ] {
            let pipelines = [
                ("panel", panel),
                ("dash", dash),
                ("popup", popup),
                ("folder", folder),
            ]
            .map(|(id, b)| {
                format!(
                    "'{id}': {{'effects': <[<{{'type': <'dual_kawase_blur'>, 'params': <{{'brightness': <{b:?}>}}>}}>]>}}"
                )
            })
            .join(", ");
            let pipelines = glib::Variant::parse(
                Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
                &format!("{{{pipelines}}}"),
            )
            .unwrap();
            root.set_value("pipelines", &pipelines).unwrap();
            for (part, id) in [
                (&bms.panel, "panel"),
                (&bms.dash, "dash"),
                (&bms.popup, "popup"),
                (&bms.appfolder, "folder"),
            ] {
                let part = part.as_ref().unwrap();
                part.set_boolean("pipeline-auto-mode", false).unwrap();
                part.set_string("pipeline", id).unwrap();
            }
            let blur = shell_blur(&root, bms.clone());
            let dash_settings = bms.dash.as_ref().unwrap();
            for transparent in [false, true] {
                dash_settings
                    .set_int("style-dash-to-dock", i32::from(!transparent))
                    .unwrap();
                let css = css_for(&ALL, blur.look());
                let dash_tint = if transparent {
                    transparent_dash(dash)
                } else {
                    DASH_TINT.over_brightness(dash)
                };
                for (selector, tint) in [
                    (
                        "window.tuna-panel.tuna-blur > box",
                        PANEL_TINT.over_brightness(panel),
                    ),
                    (".overview-dash.tuna-blur", dash_tint),
                    (
                        "popover.tuna-qs.tuna-blur > contents",
                        QUICK_SETTINGS_TINT.over_brightness(popup),
                    ),
                    (
                        "popover.tuna-qs.tuna-blur.qs-dimmed > contents",
                        QUICK_SETTINGS_DIMMED_TINT.over_brightness(popup),
                    ),
                    (
                        "popover.tuna-shell-popover:not(.tuna-qs):not(.tuna-cal) > contents",
                        MENU_TINT.over_brightness(popup),
                    ),
                    (
                        "popover.tuna-cal > contents",
                        MENU_TINT.over_brightness(popup),
                    ),
                    (
                        "window.tuna-banners .message.banner",
                        BANNER_TINT.over_brightness(popup),
                    ),
                    (
                        "window.tuna-osd .osd-window",
                        OSD_TINT.over_brightness(popup),
                    ),
                    (
                        ".tuna-switcher .switcher-list:not(.switcher-icons)",
                        OSD_TINT.over_brightness(popup),
                    ),
                    (
                        ".tuna-close-dialog .modal-dialog",
                        MENU_TINT.over_brightness(popup),
                    ),
                    (
                        "window.tuna-ibus-candidates .candidate-popup-content",
                        CANDIDATE_TINT.over_brightness(popup),
                    ),
                    (
                        "window.tuna-osk #keyboard",
                        KEYBOARD_TINT.over_brightness(popup),
                    ),
                    (
                        "window.tuna-resize-popup .resize-popup",
                        OSD_TINT.over_brightness(popup),
                    ),
                    (
                        "window.tuna-folder-dialog .app-folder-dialog",
                        FOLDER_TINT.over_brightness(folder),
                    ),
                ] {
                    let rule = format!("{selector} {{ background-color: {};", tint.css());
                    assert!(
                        css.contains(&rule),
                        "panel {panel} dash {dash} popup {popup} folder {folder}: no {rule}\n{css}"
                    );
                }
            }
        }
    }

    /// A part's pipeline changes no region (at most a tint), so nothing
    /// but this asks the shell to send `SetBlurPartStyle`.
    #[test]
    fn a_pipeline_change_asks_for_a_sync_with_the_new_part_styles() {
        use tuna_shell_control::BlurPart;
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let root = fixture.settings(STYLE_SCHEMA);
        let panel = fixture.settings(PANEL_SCHEMA);
        let blur = Rc::new(shell_blur(
            &root,
            BlurMyShell {
                panel: Some(panel.clone()),
                ..BlurMyShell::default()
            },
        ));
        blur.follow();
        let asked = Rc::new(Cell::new(0));
        let seen = asked.clone();
        blur.watch(Rc::new(move || seen.set(seen.get() + 1)));
        let color = |blur: &ShellBlur, part| {
            let styles = blur.part_styles();
            let style = styles.iter().find(|s| s.part == part).unwrap();
            style.effects.color_rgba_milli
        };
        let pipelines = glib::Variant::parse(
            Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
            "{'red': {'effects': <[<{'type': <'color'>, 'params': <{'color': <(1.0, 0.0, 0.0, 1.0)>, 'blend_mode': <0>}>}>]>}}",
        )
        .unwrap();
        let context = glib::MainContext::default();
        root.set_value("pipelines", &pipelines).unwrap();
        dispatch_until(&context, || asked.get() == 1);
        panel.set_boolean("pipeline-auto-mode", false).unwrap();
        dispatch_until(&context, || asked.get() == 2);
        assert_eq!(color(&blur, BlurPart::Panel), [0; 4]);
        panel.set_string("pipeline", "red").unwrap();
        dispatch_until(&context, || asked.get() == 3);
        assert_eq!(color(&blur, BlurPart::Panel), [1000, 0, 0, 1000]);
        assert_eq!(color(&blur, BlurPart::Popup), [0; 4]);
    }

    /// The applications part's own keys, changed live, ask for a sync
    /// whose `SetBlurPartStyle` for application windows is a new one.
    #[test]
    fn an_applications_pipeline_change_asks_for_a_sync_with_its_new_style() {
        use tuna_shell_control::BlurPart;
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let root = fixture.settings(STYLE_SCHEMA);
        let apps = fixture.settings(APPS_SCHEMA);
        let pipelines = glib::Variant::parse(
            Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
            "{'red': {'effects': <[<{'type': <'color'>, 'params': <{'color': <(1.0, 0.0, 0.0, 1.0)>, 'blend_mode': <0>}>}>]>}}",
        )
        .unwrap();
        root.set_value("pipelines", &pipelines).unwrap();
        let blur = Rc::new(ShellBlur {
            apps: Some(apps.clone()),
            ..shell_blur(&root, BlurMyShell::default())
        });
        blur.follow();
        let asked = Rc::new(Cell::new(0));
        let seen = asked.clone();
        blur.watch(Rc::new(move || seen.set(seen.get() + 1)));
        let context = glib::MainContext::default();
        apps.set_boolean("pipeline-auto-mode", false).unwrap();
        dispatch_until(&context, || asked.get() == 1);
        let before = blur.part_styles();
        apps.set_string("pipeline", "red").unwrap();
        dispatch_until(&context, || asked.get() == 2);
        let after = blur.part_styles();
        // The applications' style, and no other part's, is new.
        let changed: Vec<_> = after.iter().filter(|s| !before.contains(s)).collect();
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert_eq!(changed[0].part, BlurPart::Applications);
        assert_eq!(changed[0].effects.color_rgba_milli, [1000, 0, 0, 1000]);
        // `backdrop_zoom` changes no part style, but is asked for too, in
        // the applications' sampling alone.
        let zoomed = glib::Variant::parse(
            Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
            "{'red': {'effects': <[<{'type': <'color'>, 'params': <{'color': <(1.0, 0.0, 0.0, 1.0)>, 'blend_mode': <0>}>}>, <{'type': <'refraction'>, 'params': <{'backdrop_zoom': <2.0>, 'blur_radius': <0>, 'tint': <0>}>}>]>}}",
        )
        .unwrap();
        let asked_before = asked.get();
        root.set_value("pipelines", &zoomed).unwrap();
        dispatch_until(&context, || asked.get() > asked_before);
        let sampling = blur.refraction_sampling();
        assert_eq!(sampling.applications.backdrop_zoom_milli, 2000);
        assert_eq!(sampling.panel.backdrop_zoom_milli, 1000);
        // So is a `reach`, in the shape.
        let reaching = glib::Variant::parse(
            Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
            "{'red': {'effects': <[<{'type': <'refraction'>, 'params': <{'reach': <50>}>}>]>}}",
        )
        .unwrap();
        let asked_before = asked.get();
        root.set_value("pipelines", &reaching).unwrap();
        dispatch_until(&context, || asked.get() > asked_before);
        let shape = blur.refraction_shape();
        assert_eq!(shape.applications.reach_milli, 50_000);
        assert_eq!(shape.panel.reach_milli, 0);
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

    /// The overview's component styles apply only in the open overview,
    /// over its blurred backdrop, with Blur my Shell's override on.
    #[test]
    fn the_overview_component_style_follows_blur_my_shells_keys() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let overview = fixture.settings(OVERVIEW_SCHEMA);
        let schema = overview.settings_schema().unwrap();
        for (name, ty) in [
            ("override-overview-component-style", "b"),
            ("style-components", "i"),
        ] {
            assert_eq!(schema.key(name).value_type().as_str(), ty, "{name}");
        }
        assert!(overview.boolean("override-overview-component-style"));
        assert_eq!(overview.int("style-components"), 3);
        let open = Conditions {
            overview: true,
            ..SUPPORTED
        };
        let style = |prefs: Prefs, now, dark| overview_style(prefs, now, Some(&overview), dark);
        assert_eq!(style(ON, open, true), Some(OverviewStyle::Dark));
        assert_eq!(style(ON, open, false), Some(OverviewStyle::Light));
        // The compositor blurs the backdrop, so GTK's support is not needed.
        let unsupported = Conditions {
            supported: false,
            ..open
        };
        assert_eq!(style(ON, unsupported, true), Some(OverviewStyle::Dark));
        for (value, dark, expected) in [
            (0, true, OverviewStyle::Light),
            (1, false, OverviewStyle::Dark),
            (2, false, OverviewStyle::Transparent),
            (3, false, OverviewStyle::Light),
            (4, true, OverviewStyle::Dark),
            (-1, false, OverviewStyle::Light),
        ] {
            overview.set_int("style-components", value).unwrap();
            assert_eq!(style(ON, open, dark), Some(expected), "{value} {dark}");
        }
        assert_eq!(style(ON, SUPPORTED, true), None, "overview closed");
        let high_contrast = Conditions {
            high_contrast: true,
            ..open
        };
        assert_eq!(style(ON, high_contrast, true), None);
        for prefs in [
            Prefs {
                enabled: false,
                ..ON
            },
            Prefs {
                overview: false,
                ..ON
            },
        ] {
            assert_eq!(style(prefs, open, true), None);
        }
        overview
            .set_boolean("override-overview-component-style", false)
            .unwrap();
        assert_eq!(style(ON, open, true), None);
    }

    /// Every component style keeps its text at 4.5:1, in every state,
    /// over the worst backdrop: white behind white text at any overview
    /// brightness, black behind dark text.
    #[test]
    fn every_overview_component_style_keeps_wcag_aa() {
        for style in [
            OverviewStyle::Light,
            OverviewStyle::Dark,
            OverviewStyle::Transparent,
        ] {
            for step in 0..=20 {
                let brightness = f64::from(step) / 20.0;
                let palette = style.palette(brightness);
                let text = palette.text.map(|c| f64::from(c) / 255.0);
                let backdrop = match style {
                    OverviewStyle::Light => [0.0; 3],
                    _ => [brightness; 3],
                };
                for fill in [palette.fill, palette.hover, palette.typing] {
                    let under = tinted(fill, backdrop);
                    let ratio = contrast(text, under);
                    assert!(ratio >= 4.5, "{style:?} {fill:?} at {brightness}: {ratio}");
                    // The dash's highlights are overlays in the text's
                    // direction or against it: its dots keep 3:1.
                    let (rgb, alphas) = palette.highlight;
                    for alpha in alphas {
                        let lit = over(rgb.map(|c| f64::from(c) / 255.0), alpha, under);
                        let ratio = contrast(text, lit);
                        assert!(ratio >= 3.0, "{style:?} highlight {alpha}: {ratio}");
                    }
                }
            }
        }
        // Transparent is the thinnest dark tint that still passes.
        let thinnest = OverviewStyle::Transparent.palette(1.0).fill;
        assert!(thinnest.alpha < OverviewStyle::Dark.palette(1.0).fill.alpha);
        let thinner = Tint {
            alpha: thinnest.alpha - 0.01,
            ..thinnest
        };
        assert!(contrast(WHITE, tinted(thinner, WHITE)) < 4.5);
    }

    #[test]
    fn the_overview_component_rules_cover_the_search_dash_and_folders() {
        let css = overview_css(OverviewStyle::Light, 1.0, true);
        for selector in [
            ".tuna-overview-search entry.search {",
            ".tuna-overview-search entry.search:hover {",
            ".tuna-overview-search entry.search:not(.idle) {",
            "text > placeholder",
            ".overview-dash.tuna-blur {",
            ".overview-dash .dash-tile:hover .overview-icon",
            ".overview-dash .dash-tile:checked .overview-icon {",
            ".overview-dash .app-grid-running-dot",
            ".overview-dash .dash-separator {",
            ".overview-dash .dash-placeholder {",
            ".tuna-overview-grid .grid-tile.app-folder {",
        ] {
            assert!(css.contains(selector), "{selector}");
        }
        assert!(css.contains("color: rgba(34, 34, 38, 1)"), "{css}");
        assert!(!css.contains("backdrop-filter"), "{css}");
        assert!(
            overview_css(OverviewStyle::Dark, 1.0, true).contains("color: rgba(255, 255, 255, 1)")
        );
    }

    /// A dash the user made transparent (`style-dash-to-dock` 0) or does
    /// not blur keeps its own look: its white dots are kept readable by
    /// the parts' tint, which a component fill would replace.
    #[test]
    fn the_overview_style_leaves_a_transparent_or_unblurred_dash_alone() {
        assert!(styles_dash(ON, false));
        assert!(!styles_dash(ON, true), "transparent dock");
        assert!(!styles_dash(Prefs { dash: false, ..ON }, false), "no blur");
        for style in [
            OverviewStyle::Light,
            OverviewStyle::Dark,
            OverviewStyle::Transparent,
        ] {
            let css = overview_css(style, 1.0, false);
            assert!(!css.contains("overview-dash"), "{style:?}: {css}");
            assert!(!css.contains("dash-tile"), "{style:?}: {css}");
            assert!(css.contains(".tuna-overview-search entry.search {"));
            assert!(css.contains(".tuna-overview-grid .grid-tile.app-folder {"));
        }
    }

    /// style.css's pale focus and urgent rings do not show on the light
    /// fills, so the light style draws its own, at 3:1 over them.
    #[test]
    fn the_light_overview_style_keeps_its_rings_visible() {
        let palette = OverviewStyle::Light.palette(1.0);
        let (focus, urgent) = palette.rings.expect("light rings");
        for ring in [focus, urgent] {
            for fill in [palette.fill, palette.hover, palette.typing] {
                let under = tinted(fill, [0.0; 3]);
                let ratio = contrast(ring.map(|c| f64::from(c) / 255.0), under);
                assert!(ratio >= 3.0, "{ring:?} on {fill:?}: {ratio}");
            }
        }
        let css = overview_css(OverviewStyle::Light, 1.0, true);
        for selector in [
            ".tuna-overview-search entry.search:not(.idle) { box-shadow:",
            ".tuna-overview-grid .grid-tile.app-folder:focus-visible { box-shadow:",
            ".overview-dash .dash-tile .launcher-entry.launcher-urgent { box-shadow:",
        ] {
            assert!(css.contains(selector), "{selector}: {css}");
        }
        let dark = overview_css(OverviewStyle::Dark, 1.0, true);
        assert!(!dark.contains("box-shadow"), "{dark}");
    }

    /// The component rules follow the parts' rules, so that they win over
    /// `.overview-dash.tuna-blur`; without them the sheet is the parts'.
    #[test]
    fn the_overview_rules_come_after_the_parts_rules() {
        let parts = Some("parts\n".to_string());
        let overview = Some("overview\n".to_string());
        assert_eq!(sheet(None, None, false), None);
        assert_eq!(sheet(parts.clone(), None, false), parts);
        assert_eq!(
            sheet(parts, overview.clone(), true),
            Some("parts\noverview\n".to_string())
        );
        assert_eq!(sheet(None, overview.clone(), false), overview);
        // Closing the overview empties a sheet that only held its rules.
        assert_eq!(sheet(None, None, true), Some(String::new()));
    }

    /// GNOME's lock screen stays as it is unless every condition holds:
    /// Tuna's root `sigma` and `brightness` never reach it.
    #[test]
    fn the_lock_blur_needs_pipelines_its_switch_and_no_high_contrast() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let root = fixture.settings(STYLE_SCHEMA);
        let lockscreen = fixture.settings(LOCKSCREEN_SCHEMA);
        let bms = BlurMyShell {
            lockscreen: Some(lockscreen.clone()),
            ..BlurMyShell::default()
        };
        let blur = |prefs: Prefs, high_contrast, dark| {
            lock_blur(
                prefs.with_blur_my_shell(&bms),
                high_contrast,
                Some(&root),
                bms.lockscreen.as_ref(),
                dark,
            )
        };
        assert_eq!(blur(ON, false, true), None, "no pipelines");
        let pipelines = glib::Variant::parse(
            Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
            "{'pipeline_default': {'effects': <[<{'type': <'dual_kawase_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <0.6>}>}>]>}, 'pipeline_default_light': {'effects': <[<{'type': <'dual_kawase_blur'>, 'params': <{'unscaled_radius': <40>, 'brightness': <1.0>}>}>]>}, 'dim': {'effects': <[<{'type': <'dual_kawase_blur'>, 'params': <{'unscaled_radius': <60>, 'brightness': <0.3>}>}>]>}}",
        )
        .unwrap();
        root.set_value("pipelines", &pipelines).unwrap();
        // The dark or light pipeline by the style, or the one named.
        assert_eq!(blur(ON, false, true), Some((15, 600)));
        assert_eq!(blur(ON, false, false), Some((20, 1000)));
        lockscreen.set_boolean("pipeline-auto-mode", false).unwrap();
        lockscreen.set_string("pipeline", "dim").unwrap();
        assert_eq!(blur(ON, false, true), Some((30, 300)));
        assert_eq!(blur(ON, false, false), Some((30, 300)));
        // Off with the whole blur, high contrast or the extension's switch.
        assert_eq!(blur(Prefs::default(), false, true), None);
        assert_eq!(blur(ON, true, true), None);
        lockscreen.set_boolean("blur", false).unwrap();
        assert_eq!(blur(ON, false, true), None);
    }

    /// The lockscreen pipeline's colour, noise and luminosity, light or
    /// dark, only while its blur applies.
    #[test]
    fn the_lock_effects_are_the_lockscreen_pipelines_while_its_blur_applies() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let root = fixture.settings(STYLE_SCHEMA);
        let lockscreen = fixture.settings(LOCKSCREEN_SCHEMA);
        let bms = BlurMyShell {
            lockscreen: Some(lockscreen.clone()),
            ..BlurMyShell::default()
        };
        let effects = |high_contrast, dark| {
            lock_effects(
                ON.with_blur_my_shell(&bms),
                high_contrast,
                Some(&root),
                bms.lockscreen.as_ref(),
                dark,
            )
        };
        assert_eq!(effects(false, true), LockEffects::NEUTRAL, "no pipelines");
        let pipelines = glib::Variant::parse(
            Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
            "{'pipeline_default': {'effects': <[<{'type': <'color'>, 'params': <{'color': <(1.0, 0.0, 0.5, 0.8)>, 'blend_mode': <2>}>}>, <{'type': <'noise'>, 'params': <{'noise': <0.1>}>}>, <{'type': <'luminosity'>, 'params': <{'saturation_multiplicator': <1.1>}>}>]>}, 'pipeline_default_light': {'effects': <[<{'type': <'noise'>, 'params': <{'noise': <0.2>}>}>]>}}",
        )
        .unwrap();
        root.set_value("pipelines", &pipelines).unwrap();
        assert_eq!(
            effects(false, true),
            LockEffects {
                color_rgba_milli: [1000, 0, 500, 800],
                blend_mode: 2,
                noise_milli: 100,
                saturation_milli: 1100,
            }
        );
        assert_eq!(
            effects(false, false),
            LockEffects {
                noise_milli: 200,
                ..LockEffects::NEUTRAL
            }
        );
        assert_eq!(effects(true, true), LockEffects::NEUTRAL);
        lockscreen.set_boolean("blur", false).unwrap();
        assert_eq!(effects(false, true), LockEffects::NEUTRAL);
    }

    /// A lockscreen key asks the shell to send `SetLockBlur`, as nothing
    /// it draws itself changes.
    #[test]
    fn a_lockscreen_change_asks_for_a_sync() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let lockscreen = fixture.settings(LOCKSCREEN_SCHEMA);
        let blur = Rc::new(shell_blur(
            &fixture.settings(STYLE_SCHEMA),
            BlurMyShell {
                lockscreen: Some(lockscreen.clone()),
                ..BlurMyShell::default()
            },
        ));
        blur.follow();
        let asked = Rc::new(Cell::new(0));
        let seen = asked.clone();
        blur.watch(Rc::new(move || seen.set(seen.get() + 1)));
        lockscreen.set_boolean("blur", false).unwrap();
        dispatch_until(&glib::MainContext::default(), || asked.get() == 1);
        assert_eq!(blur.lock_blur(), None);
    }

    /// Blur my Shell's root `power-saver` key, with its type and default.
    #[test]
    fn the_power_saver_switch_matches_the_extension() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let root = fixture.settings(STYLE_SCHEMA);
        let schema = root.settings_schema().unwrap();
        assert!(schema.has_key("power-saver"));
        let key = schema.key("power-saver");
        assert_eq!(key.value_type().as_str(), "b");
        assert_eq!(key.default_value().get::<bool>(), Some(true));
        assert!(power_saver_stops_blur(Some(&root), true));
        assert!(!power_saver_stops_blur(Some(&root), false));
        root.set_boolean("power-saver", false).unwrap();
        assert!(!power_saver_stops_blur(Some(&root), true));
        assert!(!power_saver_stops_blur(Some(&root), false));
        // Without the schema the key is its default, on.
        assert!(power_saver_stops_blur(None, true));
        assert!(!power_saver_stops_blur(None, false));
    }

    /// The Power Saver profile turns off the shell's parts, the windows',
    /// the overview's and the lock screen's blur, all live, unless the key
    /// is off.
    #[test]
    fn power_saver_turns_every_blur_off_and_back_on() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let settings = fixture.settings(SCHEMA);
        settings.set_boolean("enabled", true).unwrap();
        let apps = fixture.settings(APPS_SCHEMA);
        apps.set_boolean("blur", true).unwrap();
        let root = fixture.settings(STYLE_SCHEMA);
        let pipelines = glib::Variant::parse(
            Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
            "{'pipeline_default': {'effects': <[<{'type': <'dual_kawase_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <0.6>}>}>]>}}",
        )
        .unwrap();
        root.set_value("pipelines", &pipelines).unwrap();
        let blur = Rc::new(ShellBlur {
            settings: Some(settings.clone()),
            apps: Some(apps),
            // There is no display to load the rules on.
            supported: Cell::new(Some(false)),
            ..shell_blur(
                &root,
                BlurMyShell {
                    overview: Some(fixture.settings(OVERVIEW_SCHEMA)),
                    lockscreen: Some(fixture.settings(LOCKSCREEN_SCHEMA)),
                    ..BlurMyShell::default()
                },
            )
        });
        blur.follow();
        blur.apply();
        let all_on = |blur: &ShellBlur| {
            blurred(blur.prefs(), SUPPORTED) == ALL
                && !blur.window_blur().apps.is_empty()
                && blur.overview_blur() == Some((15, 600))
                && blur.lock_blur() == Some((15, 600))
        };
        let all_off = |blur: &ShellBlur| {
            blurred(blur.prefs(), SUPPORTED) == Blurred::default()
                && blur.window_blur() == WindowBlur::default()
                && blur.overview_blur().is_none()
                && blur.lock_blur().is_none()
        };
        // Balanced and performance.
        assert!(all_on(&blur));
        blur.set_power_saver(true);
        assert!(all_off(&blur));
        blur.set_power_saver(false);
        assert!(all_on(&blur));
        // The key off keeps the blur in power saver, and applies live.
        blur.set_power_saver(true);
        assert!(all_off(&blur));
        let context = glib::MainContext::default();
        root.set_boolean("power-saver", false).unwrap();
        dispatch_until(&context, || all_on(&blur));
        root.reset("power-saver");
        dispatch_until(&context, || all_off(&blur));
    }

    /// Windows, the overview and the lock screen are blurred by the
    /// compositor, which hears of a new profile only from a sync.
    #[test]
    fn a_power_profile_change_asks_for_a_sync() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let blur = shell_blur(&fixture.settings(STYLE_SCHEMA), BlurMyShell::default());
        let asked = Rc::new(Cell::new(0));
        let seen = asked.clone();
        blur.watch(Rc::new(move || seen.set(seen.get() + 1)));
        blur.set_power_saver(false);
        assert_eq!(asked.get(), 0);
        blur.set_power_saver(true);
        assert_eq!(asked.get(), 1);
        blur.set_power_saver(true);
        assert_eq!(asked.get(), 1);
        blur.set_power_saver(false);
        assert_eq!(asked.get(), 2);
    }

    /// Blur my Shell's `static-blur` keys, with their type and default.
    #[test]
    fn the_static_blur_keys_match_the_extension() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        for schema in [PANEL_SCHEMA, DASH_SCHEMA] {
            let part = fixture.settings(schema);
            let key = part.settings_schema().unwrap().key("static-blur");
            assert_eq!(key.value_type().as_str(), "b", "{schema}");
            assert_eq!(key.default_value().get::<bool>(), Some(true), "{schema}");
        }
    }

    /// Each key reaches its own part, and its change asks for a sync.
    #[test]
    fn a_static_blur_change_asks_for_a_sync() {
        use tuna_shell_control::features::static_blur::StaticBlur;
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let (panel, dash) = (
            fixture.settings(PANEL_SCHEMA),
            fixture.settings(DASH_SCHEMA),
        );
        let settings = fixture.settings(SCHEMA);
        settings.set_boolean("enabled", true).unwrap();
        let blur = Rc::new(ShellBlur {
            settings: Some(settings.clone()),
            supported: Cell::new(Some(false)),
            ..shell_blur(
                &fixture.settings(STYLE_SCHEMA),
                BlurMyShell {
                    panel: Some(panel.clone()),
                    dash: Some(dash.clone()),
                    ..BlurMyShell::default()
                },
            )
        });
        blur.follow();
        let asked = Rc::new(Cell::new(0));
        let seen = asked.clone();
        blur.watch(Rc::new(move || seen.set(seen.get() + 1)));
        let parts = |panel, dash_to_dock| StaticBlur {
            panel,
            dash_to_dock,
        };
        assert_eq!(blur.static_blur(), parts(true, true));
        let context = glib::MainContext::default();
        panel.set_boolean("static-blur", false).unwrap();
        dispatch_until(&context, || asked.get() == 1);
        assert_eq!(blur.static_blur(), parts(false, true));
        dash.set_boolean("static-blur", false).unwrap();
        dispatch_until(&context, || asked.get() == 2);
        assert_eq!(blur.static_blur(), parts(false, false));
        panel.reset("static-blur");
        dispatch_until(&context, || asked.get() == 3);
        assert_eq!(blur.static_blur(), parts(true, false));
        // Off with the whole blur.
        settings.set_boolean("enabled", false).unwrap();
        dispatch_until(&context, || asked.get() == 4);
        assert_eq!(blur.static_blur(), parts(false, false));
    }
}
