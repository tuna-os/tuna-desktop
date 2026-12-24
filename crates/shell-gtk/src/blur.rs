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
//!
//! What of this needs no GTK is in blur_state.rs, which Runa shares.

use crate::blur_state::*;
use crate::gtk;
use gtk::prelude::*;
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

/// The class a blurred part carries.
pub const BLURRED: &str = "tuna-blur";
/// The `backdrop-filter` radius GTK is asked for. GTK sends a box as a
/// blur region only from 20 px (`BACKGROUND_BLUR_THRESHOLD`,
/// gsk/gskblurutils.c); the compositor blurs with Mutter's own radius.
const RADIUS_PX: u32 = 24;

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
        ".tuna-switcher .switcher-list:not(.window-switcher)",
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

/// Whether this GTK sends `backdrop-filter` boxes as blur regions: 4.24
/// does (GTK !10145); Ubuntu 24.04's 4.14 has neither the property nor
/// the protocol.
fn gtk_sends_blur_regions() -> bool {
    gtk::check_version(4, 24, 0).is_none()
}

/// The shell's blur for the bar `panel` (the window holding the bar's
/// center box), the dash's background box `dash` and the quick settings
/// popover, kept to the settings, the overview and the compositor's window
/// proximity.
pub fn new(
    panel: &impl IsA<gtk::Widget>,
    dash: &impl IsA<gtk::Widget>,
    quick_settings: &impl IsA<gtk::Widget>,
) -> Rc<ShellBlur> {
    let widgets: [gtk::Widget; 3] = [
        panel.clone().upcast(),
        dash.clone().upcast(),
        quick_settings.clone().upcast(),
    ];
    // The rules, once a part was blurred, and what they say now.
    let style = OnceCell::<gtk::CssProvider>::new();
    let loaded = RefCell::new(String::new());
    ShellBlur::new(
        gtk_sends_blur_regions,
        Box::new(move |blurred, look| {
            if let Some(rules) = stylesheet(blurred, look, style.get().is_some()) {
                let provider = style.get_or_init(|| {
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
                if *loaded.borrow() != rules {
                    provider.load_from_string(&rules);
                    *loaded.borrow_mut() = rules;
                }
            }
            let on = [blurred.panel, blurred.dash, blurred.quick_settings];
            for (widget, on) in widgets.iter().zip(on) {
                if on {
                    widget.add_css_class(BLURRED);
                } else {
                    widget.remove_css_class(BLURRED);
                }
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::{dispatch_until, SettingsFixture};
    use std::cell::Cell;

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
                        ".tuna-switcher .switcher-list:not(.window-switcher)",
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
        let mut blur = shell_blur(&root, BlurMyShell::default());
        blur.apps = Some(apps.clone());
        let blur = Rc::new(blur);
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
