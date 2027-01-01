//! The blur behind the shell's parts, after Blur my Shell. What is blurred when, and the colours
//! that keep text readable over it, are the GTK shell's (`blur_state`); here they become colours of
//! the parts, and the compositor hears how to blur.

use std::cell::Cell;
use std::rc::Rc;

use adw::shell::{Glass, OverviewStyle as OverviewColors};
use gio::prelude::*;
use rune::Color;
use tuna_shell_control::features::{
    lock_effects::LockEffects, overview_window_blur::OverviewWindowBlur,
    refraction_lighting::RefractionLighting, refraction_sampling::RefractionSampling,
    refraction_shape::RefractionShape, static_blur::StaticBlur,
};
use tuna_shell_control::{BlurEffects, BlurPartStyle};
use tuna_shell_host::control::ControlClient;

use crate::blur_state::*;

/// The schemas of Tuna's `transparent` keys: the top bar's and the dock's.
const TRANSPARENT_PANEL_SCHEMA: &str = "org.tuna.shell.panel";
const TRANSPARENT_DOCK_SCHEMA: &str = "org.tuna.shell.dock";

/// What the compositor was told, each with the connection it was told over.
#[derive(Default)]
struct Told {
    windows: Option<(u64, WindowBlur)>,
    style: Option<(u64, (u32, u32))>,
    effects: Option<(u64, BlurEffects)>,
    parts: Option<(u64, Vec<BlurPartStyle>)>,
    sampling: Option<(u64, RefractionSampling)>,
    shape: Option<(u64, RefractionShape)>,
    lighting: Option<(u64, RefractionLighting)>,
    still: Option<(u64, StaticBlur)>,
    in_overview: Option<(u64, OverviewWindowBlur)>,
    overview: Option<(u64, Option<(u32, u32)>)>,
    lock_effects: Option<(u64, LockEffects)>,
    lock: Option<(u64, Option<(u32, u32)>)>,
}

pub struct Blur {
    state: Rc<ShellBlur>,
    glass: Rc<Cell<Glass>>,
    told: Told,
    /// The settings of the `transparent` keys, kept to hear of a change.
    _transparent: [Option<gio::Settings>; 2],
}

impl Blur {
    /// `changed` runs when a setting has changed, or the compositor blurs at last.
    pub fn start(changed: impl Fn() + 'static) -> Self {
        let changed = Rc::new(changed);
        let glass = Rc::new(Cell::new(Glass::NONE));
        let paint = {
            let (glass, changed) = (glass.clone(), changed.clone());
            move |blurred: &Blurred, look, components: Option<OverviewComponents>| {
                let new = Glass {
                    overview: components.map(overview),
                    ..of(blurred, look)
                };
                if glass.replace(new) != new {
                    changed();
                }
            }
        };
        let state = ShellBlur::new(sends_regions, Box::new(paint));
        let transparent = [
            follow_transparent(&state, TRANSPARENT_PANEL_SCHEMA, |t| &mut t.panel, &changed),
            follow_transparent(&state, TRANSPARENT_DOCK_SCHEMA, |t| &mut t.dock, &changed),
        ];
        state.watch(Rc::new(move || changed()));
        Self {
            state,
            glass,
            told: Told::default(),
            _transparent: transparent,
        }
    }

    /// The colours of the parts now.
    pub fn glass(&self, overview: bool) -> Glass {
        self.state.set_overview(overview);
        self.glass.get()
    }

    /// The parts to draw with nothing behind them now; ask after [`Self::glass`].
    pub fn bare(&self) -> Transparent {
        let high_contrast = self.state.a11y.as_ref().is_some_and(|a11y| {
            a11y.settings_schema()
                .is_some_and(|s| s.has_key("high-contrast"))
                && a11y.boolean("high-contrast")
        });
        bare(
            &self.state.shown.get(),
            self.state.transparent.get(),
            high_contrast,
        )
    }

    /// A window has come to the top bar, or left it.
    pub fn near(&self, near: bool) {
        self.state.set_window_near_panel(near);
    }

    /// The power profile that saves power is on, or not: nothing is blurred then.
    pub fn power_saver(&self, on: bool) {
        self.state.set_power_saver(on);
    }

    /// Tells the compositor what has changed since it was told, or everything to a new one.
    pub fn send(&mut self, control: &mut ControlClient) {
        let to = control.connection_generation();
        let (told, state) = (&mut self.told, &self.state);
        tell(&mut told.windows, to, state.window_blur(), |w| {
            control.set_blur_windows(w.apps, w.all, w.except).is_ok()
        });
        tell(&mut told.style, to, state.blur_style(), |(sigma, b)| {
            control.set_blur_style(sigma, b).is_ok()
        });
        tell(&mut told.effects, to, state.blur_effects(), |e| {
            control.set_blur_effects(e).is_ok()
        });
        tell(&mut told.parts, to, state.part_styles(), |parts| {
            let mut parts = parts.into_iter();
            parts.all(|p| control.set_blur_part_style(p).is_ok())
        });
        // A compositor that hasn't said yet what it can do is asked again next time.
        tell(&mut told.sampling, to, state.refraction_sampling(), |r| {
            control.send_feature(&r).is_ok()
        });
        tell(&mut told.shape, to, state.refraction_shape(), |r| {
            control.send_feature(&r).is_ok()
        });
        tell(&mut told.lighting, to, state.refraction_lighting(), |r| {
            control.send_feature(&r).is_ok()
        });
        tell(&mut told.still, to, state.static_blur(), |parts| {
            control.send_feature(&parts).is_ok()
        });
        tell(
            &mut told.in_overview,
            to,
            state.overview_window_blur(),
            |w| control.send_feature(&w).is_ok(),
        );
        tell(&mut told.overview, to, state.overview_blur(), |blur| {
            control.set_overview_blur(blur).is_ok()
        });
        tell(&mut told.lock_effects, to, state.lock_effects(), |e| {
            control.send_feature(&e).is_ok()
        });
        tell(&mut told.lock, to, state.lock_blur(), |blur| {
            control.set_lock_blur(blur).is_ok()
        });
    }
}

/// Which parts to draw with neither background nor tint: those whose key says they are
/// transparent and that no blur covers. High contrast keeps them opaque.
fn bare(blurred: &Blurred, transparent: Transparent, high_contrast: bool) -> Transparent {
    Transparent {
        panel: transparent.panel && !high_contrast && !blurred.panel,
        dock: transparent.dock && !high_contrast && !blurred.dash,
    }
}

/// Keeps `part` of the blur's transparent parts to the `transparent` key of `schema`, live.
fn follow_transparent(
    state: &Rc<ShellBlur>,
    schema: &str,
    part: fn(&mut Transparent) -> &mut bool,
    changed: &Rc<impl Fn() + 'static>,
) -> Option<gio::Settings> {
    const KEY: &str = "transparent";
    let settings =
        crate::settings(schema).filter(|s| s.settings_schema().is_some_and(|s| s.has_key(KEY)))?;
    let (weak, changed) = (Rc::downgrade(state), changed.clone());
    let read = move |settings: &gio::Settings| {
        let Some(state) = weak.upgrade() else {
            return;
        };
        let mut clear = state.transparent.get();
        *part(&mut clear) = settings.boolean(KEY);
        state.transparent.set(clear);
        state.apply();
        // The compositor hears of the live blur from the sync, also when no colour changes.
        changed();
    };
    read(&settings);
    settings.connect_changed(Some(KEY), move |settings, _| read(settings));
    Some(settings)
}

/// Sends `now` unless this connection has it already.
fn tell<T: Clone + PartialEq>(
    told: &mut Option<(u64, T)>,
    to: u64,
    now: T,
    send: impl FnOnce(T) -> bool,
) {
    let new = Some((to, now.clone()));
    if *told != new && send(now) {
        *told = new;
    }
}

/// Whether Rune asks the compositor to blur: not when somebody has turned that off for it.
fn sends_regions() -> bool {
    let mode = std::env::var("RUNE_SYSTEM_MATERIAL").unwrap_or_default();
    !matches!(mode.trim(), "off" | "0")
}

fn color(tint: Tint) -> Color {
    let [r, g, b] = tint.rgb.map(u32::from);
    Color::srgb(r << 16 | g << 8 | b).alpha(tint.alpha as f32)
}

/// The colours of the overview's parts in one of Blur my Shell's styles.
fn overview(components: OverviewComponents) -> OverviewColors {
    let palette = components.style.palette(components.brightness);
    let lit = |rgb, alpha| color(Tint { rgb, alpha });
    let solid = |rgb| lit(rgb, 1.0);
    let (highlight, items) = palette.highlight;
    OverviewColors {
        text: solid(palette.text),
        fill: color(palette.fill),
        hover: color(palette.hover),
        typing: color(palette.typing),
        items: items.map(|alpha| lit(highlight, alpha)),
        rings: palette
            .rings
            .map(|(focus, urgent)| [solid(focus), solid(urgent)]),
        dash: components.dash,
    }
}

fn of(blurred: &Blurred, look: Look) -> Glass {
    let popups = blurred.popups;
    let popup = |on: bool, tint: Tint| on.then(|| color(tint.over_brightness(look.popup)));
    let dash = match look.dash_transparent {
        true => transparent_dash(look.dash),
        false => DASH_TINT.over_brightness(look.dash),
    };
    // Clear glass is the blur alone.
    let clear = |on: bool, tint: Tint| Tint {
        alpha: if on { 0.0 } else { tint.alpha },
        ..tint
    };
    let dash = clear(look.clear.dock, dash);
    let panel = clear(look.clear.panel, PANEL_TINT.over_brightness(look.panel));
    let corners = look.screenshot_radius.clamp(0, SCREENSHOT_RADIUS_MAX) as f32;
    let folder = FOLDER_TINT.over_brightness(look.app_folder);
    Glass {
        panel: blurred.panel,
        panel_tint: color(panel),
        dash: blurred.dash.then(|| color(dash)),
        quick_settings: popup(blurred.quick_settings, QUICK_SETTINGS_TINT),
        quick_settings_dimmed: popup(blurred.quick_settings, QUICK_SETTINGS_DIMMED_TINT),
        menus: popup(popups.menus, MENU_TINT),
        calendar: popup(popups.calendar, MENU_TINT),
        banners: popup(popups.notifications, BANNER_TINT),
        osds: popup(popups.osds, OSD_TINT),
        switchers: popup(popups.switchers, OSD_TINT),
        resize: popup(popups.resize, OSD_TINT),
        dialogs: popup(popups.dialogs, MENU_TINT),
        backdrops: popups.dialog_backdrops,
        candidates: popup(popups.candidates, CANDIDATE_TINT),
        keyboard: popup(popups.keyboard, KEYBOARD_TINT),
        folder: blurred.app_folder.then(|| color(folder)),
        screenshot: popups.screenshot.then(|| (color(SCREENSHOT_TINT), corners)),
        overview: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Blurred {
        let prefs = Prefs {
            enabled: true,
            panel_opaque_near_windows: false,
            ..Prefs::default()
        };
        let now = Conditions {
            supported: true,
            ..Conditions::default()
        };
        blurred(prefs, now)
    }

    #[test]
    fn nothing_shows_through_until_it_is_blurred() {
        let none = of(&Blurred::default(), Look::default());
        let tint = none.panel_tint;
        assert_eq!(
            none,
            Glass {
                panel_tint: tint,
                ..Glass::NONE
            }
        );
    }

    #[test]
    fn each_part_has_the_colour_of_the_gtk_shell() {
        let glass = of(&all(), Look::default());
        assert!(glass.panel && glass.backdrops);
        assert_eq!(glass.panel_tint, Color::BLACK.alpha(0.72));
        assert_eq!(glass.dash, Some(Color::srgb(0x38383b).alpha(0.6)));
        let menu = Some(Color::srgb(0x36363a).alpha(0.8));
        assert_eq!((glass.menus, glass.calendar), (menu, menu));
        assert_eq!((glass.dialogs, glass.quick_settings), (menu, menu));
        let dimmed = Some(Color::srgb(0x202023).alpha(0.8));
        assert_eq!(glass.quick_settings_dimmed, dimmed);
        let osd = Color::srgb(0x2e2e33).alpha(0.8);
        assert_eq!((glass.osds, glass.switchers), (Some(osd), Some(osd)));
        assert_eq!(glass.screenshot, Some((osd, 32.0)));
    }

    #[test]
    fn a_transparent_part_has_no_tint_over_its_blur() {
        let usual = of(&all(), Look::default());
        let look = |panel, dock| Look {
            clear: Transparent { panel, dock },
            ..Look::default()
        };
        let bar = of(&all(), look(true, false));
        assert_eq!(bar.panel_tint, Color::BLACK.alpha(0.0));
        assert_eq!((bar.panel, bar.dash), (true, usual.dash));
        let dock = of(&all(), look(false, true));
        assert_eq!(dock.dash, Some(Color::srgb(0x38383b).alpha(0.0)));
        assert_eq!(dock.panel_tint, usual.panel_tint);
        // Without a blur there is nothing to see through to.
        assert_eq!(of(&Blurred::default(), look(true, true)).dash, None);
    }

    #[test]
    fn a_transparent_part_with_no_blur_is_bare() {
        let both = Transparent {
            panel: true,
            dock: true,
        };
        let off = Blurred::default();
        assert_eq!(bare(&off, both, false), both);
        // A key that is off leaves its part as it was.
        assert_eq!(
            bare(&off, Transparent::default(), false),
            Transparent::default()
        );
        // Over a blur it is clear glass instead.
        assert_eq!(bare(&all(), both, false), Transparent::default());
        assert_eq!(bare(&off, both, true), Transparent::default());
        // One part's own blur switch is off.
        let prefs = Prefs {
            enabled: true,
            dash: false,
            transparent: both,
            ..Prefs::default()
        };
        let now = Conditions {
            supported: true,
            ..Conditions::default()
        };
        let dock = Transparent {
            panel: false,
            dock: true,
        };
        assert_eq!(bare(&blurred(prefs, now), both, false), dock);
    }

    #[test]
    fn the_overviews_parts_take_blur_my_shells_style() {
        let drawn = |style, brightness| {
            overview(OverviewComponents {
                style,
                brightness,
                dash: true,
            })
        };
        let light = drawn(OverviewStyle::Light, 1.0);
        assert_eq!(light.text, Color::srgb(0x222226));
        assert_eq!(light.fill, Color::srgb(0xfafafb).alpha(0.75));
        assert_eq!(light.items[1], Color::srgb(0x222226).alpha(0.14));
        assert!(light.rings.is_some() && light.dash);
        let clear = drawn(OverviewStyle::Transparent, 1.0);
        assert_eq!(clear.text, Color::WHITE);
        assert_eq!(clear.fill, Color::BLACK.alpha(0.54));
        assert_eq!(clear.rings, None);
        // Less is needed over a darker one.
        assert!(drawn(OverviewStyle::Transparent, 0.6).fill.a < clear.fill.a);
    }

    #[test]
    fn a_darker_blur_shows_more_of_itself_but_not_behind_the_screenshot_panel() {
        let ohio = Look {
            panel: 0.6,
            dash: 0.6,
            popup: 0.6,
            app_folder: 0.6,
            screenshot_radius: 200,
            ..Look::default()
        };
        let (dark, light) = (of(&all(), ohio), of(&all(), Look::default()));
        assert!(dark.panel_tint.a < light.panel_tint.a);
        assert!(dark.menus.unwrap().a < light.menus.unwrap().a);
        let (tint, corners) = dark.screenshot.unwrap();
        assert_eq!((Some(tint), corners), (light.osds, 84.0));
    }

    #[test]
    fn the_compositor_hears_each_thing_once_per_connection() {
        let mut told = None;
        let mut heard = Vec::new();
        for (to, now, taken) in [
            (1, 5, false),
            (1, 5, true),
            (1, 5, true),
            (2, 5, true),
            (2, 6, true),
        ] {
            tell(&mut told, to, now, |n| {
                heard.push((to, n));
                taken
            });
        }
        assert_eq!(heard, [(1, 5), (1, 5), (2, 5), (2, 6)]);
    }
}
