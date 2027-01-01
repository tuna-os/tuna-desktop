//! The layer-shell surfaces: which there are, and when each is on screen.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::panel::panel_height;
use adw::shell::{self, GridWay};
use rune::*;
use tuna_shell_control::{
    APP_GRID_NAMESPACE, CLOSE_DIALOG_NAMESPACE, CTRL_ALT_TAB_NAMESPACE, DASH_NAMESPACE,
    DOCK_EDGE_NAMESPACE, END_SESSION_NAMESPACE, FOLDER_DIALOG_NAMESPACE, GTK_BANNERS_NAMESPACE,
    GTK_PANEL_NAMESPACE, KBD_A11Y_NAMESPACE, LAYOUT_TOUR_NAMESPACE, OSD_NAMESPACE,
    OVERVIEW_NAMESPACE, POLKIT_NAMESPACE, PREVIEW_CHROME_NAMESPACE, SCREENSHOT_NAMESPACE,
    SHARE_PROMPT_NAMESPACE, STRIP_MINIMAP_NAMESPACE, SWITCHER_ICONS_NAMESPACE, SWITCHER_NAMESPACE,
    SWITCHER_THUMBNAILS_NAMESPACE, WINDOW_MENU_NAMESPACE, WORKSPACE_POPUP_NAMESPACE,
    close_dialog_namespace,
};

use crate::a11y;
use crate::banner::{self, Banner};
use crate::core;
use crate::dash::{self, Names};
use crate::dash_name;
use crate::dialogs::{self, Run, Warning};
use crate::dock;
use crate::drag::{self, Carried, Links, Tell};
use crate::grid::{self, Grid};
use crate::guard;
use crate::input_views;
use crate::input_views::Chooser;
use crate::keyboard_aids;
use crate::keyboard_shortcuts::{self, KeyboardShortcuts};
use crate::keynav::{At, Keys, Place};
use crate::labels::Labels;
use crate::lock::Locker;
use crate::overview::{self, Dash, Previews, Search};
use crate::pad_osd::{self, PadUi};
use crate::panel::{self, Panel};
use crate::parts;
use crate::popups::{self, Popup};
use crate::prompt::{self, PromptUi};
use crate::read_aloud;
use crate::resize_popup::ResizeSurface;
use crate::session::{Cmd, Cmds, Redraw, Session, Stuck, Swipe};
use crate::share_prompt::{self, ShareUi};
use crate::sheet::{self, Sheet};
use crate::spot::{Spot, screens};
use crate::switcher;
use crate::words::{trs, trs_or};
use crate::{
    device_dialog, direction, layout_guide, monitors, motion, pie, practice, screenshot,
    strip as columns, webcam_bubble, welcome, zoom,
};

/// Over how many windows that don't answer it can say so at once.
const WARNINGS: usize = 8;

pub fn layer<T: 'static>(
    name: &'static str,
    size: (f32, f32),
    edge: ScreenEdge,
    view: fn(&T, &mut Cx<T>) -> El,
) -> OverlaySpec<T> {
    OverlaySpec::new(name, size, view)
        .edge(edge)
        .margin(0.0)
        .interactive(true)
        .wayland_layer(WaylandLayer::Top)
        // Below the panel, and never moving windows.
        .exclusive_zone(ExclusiveZone::None)
}

/// Takes the pointer where something is drawn, and passes on the rest.
pub fn regions() -> OverlayOptions {
    OverlayOptions {
        input: OverlayInput::Regions,
        ..Default::default()
    }
}

/// Shows and hides a surface once per change.
pub struct Shown<T: 'static> {
    pub handle: OverlayHandle<T>,
    on: Cell<bool>,
}

/// A surface whose content comes and goes with a motion.
pub struct Moving<T: 'static> {
    pub handle: OverlayHandle<T>,
    /// How long going away takes, however much slower motions are.
    time: Cell<Duration>,
    on: Cell<bool>,
    /// Hides the surface once its content is gone.
    leaving: Arc<Mutex<Option<glib::SourceId>>>,
}

/// What a [`Moving`] surface draws from.
pub trait Content: 'static {
    fn shown(&mut self) -> &mut bool;

    /// Its surface is off the screen now.
    fn hidden(&mut self) {}
}

impl Content for Popup {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }
}

impl Content for Dash {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }
}

impl Content for Grid {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }

    fn hidden(&mut self) {
        self.there = false;
    }
}

impl Content for Banner {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }
}

impl Content for Warning {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }
}

impl Content for Run {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }
}

impl Content for KeyboardShortcuts {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }
}

impl Content for PromptUi {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }
}

impl Content for ShareUi {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }
}

impl Content for Sheet {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }
}

/// A change that moves, or a jump with animations off. Rune fades whatever comes and goes in a
/// moving change, the parts within a [`shell::fading`] one too.
pub fn change(tx: &mut rune::Tx) {
    match shell::look().still {
        true => tx.instant(),
        false => tx.animated(),
    }
}

impl<T: Content> Moving<T> {
    pub fn new(handle: OverlayHandle<T>, seconds: f32) -> Self {
        Self {
            handle,
            time: Cell::new(Duration::from_secs_f32(shell::time(seconds))),
            on: Cell::new(false),
            leaving: Arc::default(),
        }
    }

    /// True when it has just been shown. On the thread of the main loop only.
    pub fn set(&self, on: bool) -> bool {
        if self.on.replace(on) == on {
            if on {
                self.handle.show();
            }
            return false;
        }
        if on {
            self.stay();
            self.handle.show();
            // The first frame has nothing in it: what is in that doesn't move.
            self.handle.after_presented(|content, _, tx| {
                *content.shown() = true;
                change(tx);
            });
            return true;
        }
        self.handle.release_keys();
        self.handle.update(|content, tx| {
            *content.shown() = false;
            change(tx);
        });
        let (handle, leaving) = (self.handle.clone(), self.leaving.clone());
        let hide = move || {
            *leaving.lock().unwrap_or_else(PoisonError::into_inner) = None;
            handle.hide();
            handle.update(|content, tx| {
                content.hidden();
                tx.instant();
            });
        };
        let timer = glib::timeout_add_local_once(self.time.get(), hide);
        *self.leaving.lock().unwrap_or_else(PoisonError::into_inner) = Some(timer);
        false
    }

    /// Whether its content is still going away.
    pub fn leaves(&self) -> bool {
        let leaving = self.leaving.lock().unwrap_or_else(PoisonError::into_inner);
        leaving.is_some()
    }

    /// Forgets that it was to be hidden.
    fn stay(&self) {
        let mut leaving = self.leaving.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(leaving) = leaving.take() {
            leaving.remove();
        }
    }

    /// The same without a motion.
    pub fn put(&self, on: bool) {
        if !on {
            return self.drop_now();
        }
        self.stay();
        self.on.set(true);
        self.handle.update(|content, _| *content.shown() = true);
        self.handle.show();
    }

    /// Takes it off the screen at once.
    pub fn drop_now(&self) {
        self.stay();
        self.on.set(false);
        self.handle.update(|content, tx| {
            *content.shown() = false;
            content.hidden();
            tx.instant();
        });
        self.handle.hide();
    }
}

impl<T: 'static> Shown<T> {
    pub fn new(handle: OverlayHandle<T>) -> Self {
        Self {
            handle,
            on: Cell::new(false),
        }
    }

    /// True when it has just been shown.
    pub fn set(&self, on: bool) -> bool {
        if self.on.replace(on) == on {
            // Its monitor may have been unplugged; this does nothing otherwise.
            if on {
                self.handle.show();
            }
            return false;
        }
        if on {
            self.handle.show()
        } else {
            self.handle.hide()
        }
        on
    }
}

/// A dash, and the edge of the screen that brings it back when it is a dock that hides.
struct Dock {
    dash: Moving<Dash>,
    strip: Shown<dash::Strip>,
    /// The monitor they are on, unless that is the primary one.
    on: RefCell<DisplayTarget>,
    /// The connector of the monitor it is a further dock on.
    output: RefCell<Option<String>>,
}

impl Dock {
    fn new(app: &mut App<()>, state: Dash, keys: KeyPolicy) -> Self {
        let cmds = state.cmds.clone();
        let spec = layer(
            DASH_NAMESPACE,
            (600.0, 100.0),
            ScreenEdge::Bottom,
            overview::dash_view,
        );
        let options = OverlayOptions {
            keys,
            ..Default::default()
        };
        let spec = spec.options(options).poll(dash::poll).on_key(dash::key);
        let dash = app.overlay(spec, state);
        let own = dash.clone();
        dash.update(move |d: &mut Dash, _| d.own = Some(own));
        let spec = layer(
            DOCK_EDGE_NAMESPACE,
            (600.0, 1.0),
            ScreenEdge::Bottom,
            dash::strip,
        );
        let spec = spec.exclusive_zone(ExclusiveZone::Ignore);
        let output = None;
        let strip = app.overlay(spec, dash::Strip { cmds, output });
        a11y::name(&strip, "Dock Edge");
        Self {
            dash: Moving::new(dash, 0.0),
            strip: Shown::new(strip),
            on: RefCell::default(),
            output: RefCell::default(),
        }
    }

    /// Shows it as this dock, or as the overview's dash without one.
    fn set(&self, s: &Arc<Session>, dock: Option<&dock::One>, open: bool) {
        let on = dock.map_or_else(|| Spot::primary(s.screen), |d| d.on.clone());
        if self.on.replace(on.target.clone()) != on.target {
            self.dash.handle.set_display(on.target.clone());
            self.strip.handle.set_display(on.target.clone());
        }
        let place = dash::layout_on(s, &on, 0, false);
        let prefs = s.dock.as_ref().map(|d| d.prefs).filter(|_| dock.is_some());
        // Over the overview it is there at once.
        let fades = dock.is_some() && !open;
        let next = s.clone();
        let handle = self.dash.handle.clone();
        self.dash.handle.update(move |v: &mut Dash, tx| {
            if v.set(next, tx) {
                handle.after_presented(|d: &mut Dash, _, tx| d.places.come(tx));
            }
            v.fades = fades;
            if fades {
                tx.animated();
            }
            handle.resize(v.size());
        });
        let [_, y, width, height] = place.at;
        let margin = match dock {
            Some(_) => 0.0,
            None => on.size.1 - y - height,
        };
        self.dash.handle.place(place.look.edge, margin);
        let thick = if place.look.vertical() { width } else { height };
        let zone = match prefs.is_some_and(|p| p.fixed) {
            true => ExclusiveZone::Reserve(thick as u32),
            false => ExclusiveZone::None,
        };
        self.dash.handle.set_exclusive_zone(zone);
        match (dock, prefs) {
            (Some(dock), Some(prefs)) if fades => {
                let time = prefs.animation.mul_f32(shell::time(1.0));
                self.dash.time.set(time);
                self.dash.set(dock.shown);
            }
            _ => self.dash.put(open),
        }
        let [x, y, width, height] = dash::strip_rect(&place);
        self.strip.handle.resize((width, height));
        self.strip
            .handle
            .set_placement(Some(OverlayPlacement::Rect {
                x,
                y,
                width,
                height,
            }));
        self.strip
            .handle
            .update(move |s: &mut dash::Strip, _| s.output = on.output);
        self.strip.set(dock.is_some_and(|d| d.strip));
    }

    /// Has it be the further dock of this monitor from now on, or of none.
    fn belong(&self, output: Option<String>) {
        self.dash.drop_now();
        self.strip.set(false);
        self.output.replace(output.clone());
        self.dash.handle.update(move |d: &mut Dash, _| {
            d.further = output;
            d.places = Default::default();
        });
    }
}

/// Has each further dock keep the surfaces it got first.
fn further(all: &[Dock], s: &Arc<Session>, docks: &[dock::One], open: bool) {
    let of = |own: &Dock| docks.iter().find(|d| d.on.output == *own.output.borrow());
    for own in all {
        if own.output.borrow().is_some() && of(own).is_none() {
            own.belong(None);
        }
    }
    for dock in docks {
        let has = |output: &Option<String>| {
            let own = |d: &&Dock| *d.output.borrow() == *output;
            all.iter().find(own)
        };
        let own = has(&dock.on.output).or_else(|| {
            let free = has(&None)?;
            free.belong(dock.on.output.clone());
            Some(free)
        });
        if let Some(own) = own {
            own.set(s, Some(dock), open);
        }
    }
}

/// The monitor plugged into this connector. Everything else has none, and is put on the primary one
/// by the compositor.
fn display(connector: Option<&str>, all: Vec<Display>) -> DisplayTarget {
    let found = connector.and_then(|c| all.into_iter().find(|d| d.name.as_deref() == Some(c)));
    let id = found.and_then(|d| d.id);
    id.map_or(DisplayTarget::Primary, DisplayTarget::Id)
}

/// A surface over a window that doesn't answer.
struct OverStuck {
    /// The window it is over.
    of: Cell<Option<u64>>,
    /// The window it was last named for. It still is while it goes away.
    named: Cell<Option<u64>>,
    surface: Moving<Warning>,
}

/// Which free surface a window that stopped answering gets, of the window each was named for and
/// whether it is still going away. Its own if it has one: the compositor knows one for each window.
/// Else one that is off the screen, so that none is cut short.
fn pick(window: u64, free: impl Iterator<Item = (usize, Option<u64>, bool)>) -> Option<usize> {
    free.min_by_key(|(_, named, leaving)| (*named != Some(window), *leaving))
        .map(|(i, ..)| i)
}

/// Has each window that doesn't answer keep the surface it got first.
fn warn(surfaces: &[OverStuck], s: &Arc<Session>) {
    let all: &[Stuck] = if s.locked { &[] } else { &s.stuck };
    for own in surfaces {
        let gone = |window| all.iter().all(|w| w.window != window);
        if own.of.get().is_some_and(gone) {
            own.of.set(None);
            own.surface.set(false);
        }
        if s.locked {
            own.surface.drop_now();
        }
    }
    for stuck in all {
        let window = stuck.window;
        let has = surfaces.iter().find(|o| o.of.get() == Some(window));
        let own = has.or_else(|| {
            let free = surfaces.iter().enumerate();
            let free = free.filter(|(_, o)| o.of.get().is_none());
            let i = pick(
                window,
                free.map(|(i, o)| (i, o.named.get(), o.surface.leaves())),
            )?;
            Some(&surfaces[i])
        });
        let Some(own) = own else { continue };
        let surface = &own.surface;
        own.of.set(Some(window));
        if own.named.replace(Some(window)) != Some(window) {
            // The compositor stacks it with this window, and gives it the keyboard with it.
            surface
                .handle
                .set_wayland_namespace(close_dialog_namespace(window));
        }
        let (handle, monitor) = (surface.handle.clone(), stuck.monitor.clone());
        let next = s.clone();
        // On the thread that knows the displays.
        surface.handle.update(move |w: &mut Warning, _| {
            (w.window, w.session) = (window, next);
            handle.set_display(display(monitor.as_deref(), displays()));
        });
        let [x, y, width, height] = stuck.at;
        surface.handle.resize((width, height));
        surface.handle.set_placement(Some(OverlayPlacement::Rect {
            x,
            y,
            width,
            height,
        }));
        surface.set(true);
        // As in GNOME, Return is its default button with no click first, and Escape is Wait.
        if has.is_none() {
            let button = dialogs::default_button(&stuck.dialog);
            surface
                .handle
                .update(move |_: &mut Warning, tx| tx.focus_when_shown(button, true));
        }
    }
}

/// Puts a surface over all of its monitor.
fn cover<T: 'static>(handle: &OverlayHandle<T>, (width, height): (f32, f32)) {
    handle.resize((width, height));
    handle.set_placement(Some(OverlayPlacement::Rect {
        x: 0.0,
        y: 0.0,
        width,
        height,
    }));
}

/// The top bar counts as shown once it was, and not when its surface was refused.
fn appeared(p: &mut Panel, outcome: PresentedOutcome) {
    if outcome.is_presented() {
        guard::drawn();
    } else if let Some(bar) = &p.bar {
        bar.after_presented(|p, outcome, _| appeared(p, outcome));
    }
}

pub fn run() {
    let (send, commands) = async_channel::unbounded();
    let (answer, answers) = async_channel::unbounded();
    let cmds = Cmds(send, answer);
    let mut spec = AppSpec::new("Runa Tuna", (320.0, 200.0), || (), |(), _| el());
    spec.families = adw::FONTS;
    let mut app = App::new(spec).windowless();

    let bar = app.overlay(
        layer(
            GTK_PANEL_NAMESPACE,
            (1280.0, panel_height()),
            ScreenEdge::Top,
            panel::view,
        )
        .exclusive_zone(ExclusiveZone::Reserve(panel_height() as u32))
        .span_edge(true)
        .options(OverlayOptions {
            keys: KeyPolicy::Exclusive,
            ..Default::default()
        })
        .poll(panel::poll)
        .on_availability(|_, a, _| {
            if a == Availability::Unavailable {
                guard::failed();
            }
        }),
        Panel::new(cmds.clone()),
    );
    let parent = bar.clone();
    bar.update(move |p: &mut Panel, _| {
        p.host.bind_overlay(&parent);
        p.bar = Some(parent);
    });
    bar.show();
    bar.after_presented(|p, outcome, _| {
        appeared(p, outcome);
        p.cmds.send(Cmd::Screens(screens(&displays())));
    });

    let locker = Locker::new(&mut app, &cmds);
    let labels = Labels::new(&mut app);
    let resizing = ResizeSurface::new(&mut app);
    let pie = pie::Surface::new(&mut app);
    let keys = || OverlayOptions {
        keys: KeyPolicy::Exclusive,
        ..regions()
    };
    let (nav, names, links) = (Keys::default(), Names::default(), Links::default());
    // The whole surface takes the pointer, and the keyboard when it is sent there.
    let held = || OverlayOptions {
        keys: KeyPolicy::Exclusive,
        ..Default::default()
    };
    let search = Shown::new(
        app.overlay(
            layer(
                OVERVIEW_NAMESPACE,
                overview::search_size(&Session::default()),
                ScreenEdge::Top,
                overview::search,
            )
            // It stays in the middle of the screen beside a dock.
            .exclusive_zone(ExclusiveZone::Ignore)
            .margin(panel_height())
            .options(keys()),
            Search::new(cmds.clone(), nav.clone()),
        ),
    );
    let grid = Moving::new(
        app.overlay(
            layer(
                APP_GRID_NAMESPACE,
                (1280.0, 400.0),
                ScreenEdge::Bottom,
                grid::grid,
            )
            .span_edge(true)
            .exclusive_zone(ExclusiveZone::Ignore)
            .options(keys())
            .on_key(grid::key),
            Grid::new(cmds.clone(), nav.clone(), links.clone()),
        ),
        0.0,
    );
    let state = || Dash::new(cmds.clone(), nav.clone(), names.clone(), links.clone());
    let dash = Dock::new(&mut app, state(), KeyPolicy::Exclusive);
    let others: Vec<_> = (1..screenshot::MONITORS)
        .map(|_| Dock::new(&mut app, state(), KeyPolicy::None))
        .collect();

    let popup = || Popup {
        session: Arc::default(),
        cmds: cmds.clone(),
        shown: false,
        alt: false,
    };
    // Everywhere, as the previews are given in the screen's coordinates.
    let previews = Shown::new(
        app.overlay(
            layer(
                PREVIEW_CHROME_NAMESPACE,
                (1280.0, 800.0),
                ScreenEdge::Top,
                overview::previews,
            )
            .exclusive_zone(ExclusiveZone::Ignore)
            .options(keys())
            .on_key(overview::preview_key),
            Previews {
                session: Arc::default(),
                cmds: cmds.clone(),
                keys: nav.clone(),
                focused: None,
            },
        ),
    );
    let mut listed = |name, view| {
        let spec = layer(name, (400.0, 160.0), ScreenEdge::Top, view)
            .interactive(false)
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore);
        Moving::new(app.overlay(spec, popup()), shell::FADE)
    };
    let switcher = listed(SWITCHER_NAMESPACE, switcher::view);
    let switcher_icons = listed(SWITCHER_ICONS_NAMESPACE, switcher::icons);
    let switcher_windows = listed(SWITCHER_THUMBNAILS_NAMESPACE, switcher::windows);
    let banner = Moving::new(
        app.overlay(
            layer(
                GTK_BANNERS_NAMESPACE,
                banner::size(),
                ScreenEdge::Top,
                banner::view,
            )
            .options(keys())
            .on_key(banner::key),
            Banner::new(cmds.clone()),
        ),
        shell::DROP,
    );
    let surface = banner.handle.clone();
    banner
        .handle
        .update(move |b: &mut Banner, _| b.surface = Some(surface));
    let floating = |name, view| {
        layer(name, popups::osd_size(), ScreenEdge::Bottom, view)
            .margin(popups::OSD_MARGIN)
            .interactive(false)
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore)
    };
    let osd = Moving::new(
        app.overlay(floating(OSD_NAMESPACE, popups::osd_view), popup()),
        shell::FADE,
    );
    let read_aloud = Moving::new(
        app.overlay(
            layer(
                read_aloud::NAMESPACE,
                read_aloud::size(),
                ScreenEdge::Bottom,
                read_aloud::view,
            )
            .margin(popups::OSD_MARGIN)
            .options(OverlayOptions {
                keys: KeyPolicy::OnDemand,
                ..regions()
            })
            .on_key(read_aloud::key)
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore),
            popup(),
        ),
        shell::FADE,
    );
    let workspace = Moving::new(
        app.overlay(
            floating(WORKSPACE_POPUP_NAMESPACE, popups::workspace_view),
            popup(),
        ),
        shell::FADE,
    );
    let there = || Popup {
        shown: true,
        ..popup()
    };
    let map = Moving::new(
        app.overlay(
            layer(
                STRIP_MINIMAP_NAMESPACE,
                (400.0, 122.0),
                ScreenEdge::Top,
                columns::map_view,
            )
            .margin(columns::map_top())
            .interactive(false)
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore),
            popup(),
        ),
        columns::MAP_FADE,
    );
    let start = match direction::right_to_left() {
        true => ScreenEdge::Right,
        false => ScreenEdge::Left,
    };
    // Beside the windows, which the user tries things on: it gets the keyboard when it is clicked.
    let tour = Shown::new(
        app.overlay(
            layer(
                LAYOUT_TOUR_NAMESPACE,
                layout_guide::size(),
                start,
                layout_guide::view,
            )
            .margin(layout_guide::MARGIN)
            .wayland_layer(WaylandLayer::Overlay)
            .options(OverlayOptions {
                keys: KeyPolicy::OnDemand,
                ..regions()
            }),
            there(),
        ),
    );
    fn over<T: 'static>(name: &'static str, view: fn(&T, &mut Cx<T>) -> El) -> OverlaySpec<T> {
        layer(name, (1280.0, 800.0), ScreenEdge::Top, view)
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore)
            .options(OverlayOptions {
                keys: KeyPolicy::Exclusive,
                ..regions()
            })
    }
    let dialog = {
        let mut spec = over(END_SESSION_NAMESPACE, dialogs::dialog)
            .on_focus(|p: &mut Popup, on, _| p.alt &= on);
        spec.runtime.on_mods = Some(|p, mods, _| p.alt = mods.alt);
        Moving::new(app.overlay(spec, popup()), shell::FADE)
    };
    let aid = Moving::new(
        app.overlay(over(KBD_A11Y_NAMESPACE, keyboard_aids::view), popup()),
        shell::FADE,
    );
    let window_menu = Moving::new(
        app.overlay(
            over(WINDOW_MENU_NAMESPACE, dialogs::window_menu).on_key(dialogs::menu_key),
            popup(),
        ),
        shell::UNFOLD,
    );
    // Over a window, whose number `warn` adds to its name. The compositor gives it the keyboard while
    // its window has the focus, as it takes that on demand.
    let mut warning = || {
        Moving::new(
            app.overlay(
                layer(
                    CLOSE_DIALOG_NAMESPACE,
                    (600.0, 400.0),
                    ScreenEdge::Top,
                    dialogs::stuck,
                )
                .exclusive_zone(ExclusiveZone::Ignore)
                .options(OverlayOptions {
                    keys: KeyPolicy::OnDemand,
                    ..Default::default()
                }),
                Warning {
                    session: Arc::default(),
                    cmds: cmds.clone(),
                    shown: false,
                    window: 0,
                },
            ),
            shell::FADE,
        )
    };
    let stuck: Vec<_> = (0..WARNINGS)
        .map(|_| OverStuck {
            of: Cell::new(None),
            named: Cell::new(None),
            surface: warning(),
        })
        .collect();
    let run = Moving::new(
        app.overlay(
            layer(
                "tuna-run-dialog",
                (1280.0, 800.0),
                ScreenEdge::Top,
                dialogs::run,
            )
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore)
            .options(keys()),
            Run::new(cmds.clone()),
        ),
        shell::FADE,
    );

    let mut list = over(keyboard_shortcuts::NAMESPACE, keyboard_shortcuts::view)
        .on_key(keyboard_shortcuts::key);
    // Rune has a method for this on windows only.
    list.runtime.on_mods = Some(KeyboardShortcuts::hold);
    let shortcuts = Moving::new(
        app.overlay(list, KeyboardShortcuts::new(cmds.clone())),
        shell::FADE,
    );
    let shot = Shown::new(
        app.overlay(
            over(SCREENSHOT_NAMESPACE, screenshot::view)
                .on_key(screenshot::key)
                .on_focus(|t: &mut screenshot::Tool, on, tx| t.focus(on, tx))
                .options(OverlayOptions {
                    keys: KeyPolicy::Exclusive,
                    ..Default::default()
                }),
            screenshot::Tool::new(cmds.clone()),
        ),
    );
    let shot_others: Vec<_> = (1..screenshot::MONITORS)
        .map(|_| {
            let spec = layer(
                SCREENSHOT_NAMESPACE,
                (1280.0, 800.0),
                ScreenEdge::Top,
                screenshot::other,
            )
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore);
            Shown::new(app.overlay(spec, screenshot::Other::new()))
        })
        .collect();
    let handles: Vec<_> = shot_others.iter().map(|o| o.handle.clone()).collect();
    screenshot::join(&shot.handle, &handles);
    let webcam = Shown::new(
        app.overlay(
            layer(
                webcam_bubble::NAMESPACE,
                (1280.0, 800.0),
                ScreenEdge::Top,
                webcam_bubble::view,
            )
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore)
            .options(OverlayOptions {
                keys: KeyPolicy::None,
                ..regions()
            }),
            webcam_bubble::Bubble::new(),
        ),
    );
    let webcam_handle = webcam.handle.clone();
    webcam
        .handle
        .update(move |b: &mut webcam_bubble::Bubble, _| b.bind(webcam_handle));
    let chooses = |mut spec: OverlaySpec<Chooser>| {
        // Rune has a method for this on windows only.
        spec.runtime.on_mods = Some(|c, mods, _| c.hold(input_views::held(mods)));
        spec.on_focus(|c: &mut Chooser, on, tx| c.focus(on, input_views::held(tx.mods())))
    };
    let monitors = Shown::new(app.overlay(
        chooses(over(monitors::NAMESPACE, monitors::view).on_key(input_views::switcher_key)),
        monitors::chooser(cmds.clone()),
    ));
    let parts = Shown::new(app.overlay(
        chooses(over(CTRL_ALT_TAB_NAMESPACE, parts::view).on_key(parts::key)),
        parts::chooser(cmds.clone()),
    ));
    let devices = Moving::new(
        app.overlay(over(device_dialog::NAMESPACE, device_dialog::view), popup()),
        shell::FADE,
    );
    let pad = Shown::new(
        app.overlay(
            over(pad_osd::NAMESPACE, pad_osd::view)
                .on_key(pad_osd::key)
                .options(held()),
            PadUi::new(cmds.clone()),
        ),
    );
    let welcomed = Moving::new(
        app.overlay(over(welcome::NAMESPACE, welcome::view), popup()),
        shell::FADE,
    );
    let prompt = Moving::new(
        app.overlay(
            over(POLKIT_NAMESPACE, prompt::view).on_key(prompt::key),
            PromptUi::new(cmds.clone()),
        ),
        shell::FADE,
    );
    let share = Moving::new(
        app.overlay(
            over(SHARE_PROMPT_NAMESPACE, share_prompt::view)
                .on_focus(ShareUi::focus)
                .poll(share_prompt::poll),
            ShareUi::new(cmds.clone()),
        ),
        shell::FADE,
    );
    let own = share.handle.clone();
    share.handle.update(move |ui: &mut ShareUi, _| ui.own(own));

    if motion::starts_in_overview() {
        // The first frame has neither, and each is on its way after it.
        search.handle.update(|s: &mut Search, _| s.here = false);
        dash.dash.handle.update(|d: &mut Dash, _| d.here = false);
        search.handle.after_presented(|s: &mut Search, _, tx| {
            s.here = true;
            tx.animated();
        });
        dash.dash.handle.after_presented(|d: &mut Dash, _, tx| {
            d.here = true;
            tx.animated();
        });
    }

    a11y::name(&bar, trs("Top Bar"));
    a11y::name(&search.handle, trs("Search"));
    a11y::name(&grid.handle, trs_or("App grid", "App Grid"));
    a11y::name(&dash.dash.handle, trs("Dash"));
    for other in &others {
        a11y::name(&other.dash.handle, "Dock");
    }
    a11y::name(&previews.handle, "Window Previews");
    a11y::name(&switcher.handle, "Switch Windows");
    a11y::name(&switcher_icons.handle, "Icons");
    a11y::name(&switcher_windows.handle, trs("Windows"));
    a11y::name(&banner.handle, "Notifications");
    a11y::name(&osd.handle, "On-Screen Display");
    a11y::name(&workspace.handle, "Workspace");
    a11y::name(&read_aloud.handle, "Read Aloud");
    a11y::name(&map.handle, "Strip Minimap");
    a11y::name(&tour.handle, "Tour");
    a11y::name(&dialog.handle, "Dialog");
    a11y::name(&window_menu.handle, "Window Menu");
    a11y::name(&aid.handle, "Keyboard Accessibility");
    for own in &stuck {
        a11y::name(&own.surface.handle, "Not Responding");
    }
    a11y::name(&run.handle, trs("Run a Command"));
    a11y::name(&prompt.handle, "Authentication");
    a11y::name(&share.handle, "Cloud Drives");
    a11y::name(&shot.handle, trs_or("Screen Capture", "Screenshot"));
    for other in &shot_others {
        a11y::name(&other.handle, trs_or("Screen Capture", "Screenshot"));
    }
    a11y::name(&webcam.handle, "Webcam");
    a11y::name(&monitors.handle, trs_or("Switch monitor", "Switch Monitor"));
    a11y::name(&parts.handle, "Switch System Controls");
    a11y::name(&devices.handle, trs("Select Audio Device"));
    a11y::name(&welcomed.handle, "Welcome");
    a11y::name(&pad.handle, "Tablet Buttons");
    let input = input_views::Surfaces::new(&mut app, &cmds);
    let sheet = Moving::new(
        app.overlay(
            over(FOLDER_DIALOG_NAMESPACE, sheet::view)
                .options(held())
                .on_key(sheet::key),
            Sheet::new(cmds.clone(), links.clone()),
        ),
        shell::UNFOLD,
    );
    a11y::name(&sheet.handle, "App Folder");
    // On the primary monitor, and on that of the dash.
    let mut carried = || app.overlay(untouched("tuna-shell-drag", drag::carried), None::<Carried>);
    let carried = [carried(), carried()];
    let label = app.overlay(
        untouched("tuna-shell-dash-label", dash_name::view).poll(dash_name::poll),
        dash_name::Card::default(),
    );
    dash_name::start(&label);
    let zoom = app.overlay(
        untouched("tuna-shell-launch-zoom", zoom::view).poll(zoom::poll),
        zoom::Zoom::default(),
    );
    zoom::start(&zoom);
    navigate(
        &nav,
        &search.handle,
        &grid.handle,
        &previews.handle,
        &dash.dash.handle,
    );
    names.connect({
        let label = label.clone();
        move |named| dash_name::show(&label, named)
    });
    links.connect({
        let dash = dash.dash.handle.clone();
        move |what| match what {
            Tell::Carry(None) => {
                for surface in &carried {
                    surface.hide();
                    surface.update(|c, _| *c = None);
                }
            }
            Tell::Carry(Some(icon)) => {
                let there = icon.session.dash_spot();
                let there = (there.at != [0.0; 2]).then_some(there);
                for (surface, on) in carried.iter().zip([Some(icon.on.clone()), there]) {
                    let Some(on) = on else { continue };
                    surface.set_display(on.target.clone());
                    surface.resize(on.size);
                    let icon = Carried { on, ..icon.clone() };
                    surface.update(move |c, _| *c = Some(icon));
                    surface.show();
                }
            }
            Tell::Dash(over) => {
                let handle = dash.clone();
                dash.update(move |d: &mut Dash, tx| {
                    d.aim(over, tx);
                    handle.resize(d.size());
                });
            }
        }
    });

    let shares = share.handle.clone();
    // Runs on the session thread, after every change.
    let asked = RefCell::new(None);
    let asked_aid = RefCell::new(None);
    let looked = Cell::new((shell::Look::default(), 1.0));
    let glazed = Cell::new(shell::Glass::NONE);
    // The monitor that the on-screen display was last put on, if not on the primary one.
    let osd_monitor = RefCell::new(None);
    let menu_monitor = RefCell::new(None);
    let fonts = RefCell::new(adw::FONTS.0.to_owned());
    let text_rendering = Cell::new(None);
    let said = RefCell::new(None);
    let toured = RefCell::new(None);
    let practised = RefCell::new(Vec::new());
    let greeted = RefCell::new(None);
    let greets = cmds.clone();
    let sheet_on = RefCell::new(DisplayTarget::Primary);
    let popup_at = Cell::new(popups::workspace_place(false));
    // Which part of the overview gets the keyboard as soon as it is there.
    let asked_for = Cell::new(0);
    let going = Cell::new(None::<Place>);
    let (on_banner, on_dock) = (Cell::new(false), Cell::new((false, 0)));
    let focused = Cell::new(0);
    let swiped = Cell::new(Swipe::default());
    let pulling = Cell::new(None::<(f32, Option<f32>)>);
    let recorded = Cell::new(false);
    let copied = RefCell::new(None);
    let looked_for = Cell::new(false);
    let found = Cell::new(false);
    // Makes the search surface small again.
    let shrinking = Arc::new(Mutex::new(None::<glib::SourceId>));
    let (opened, bringing) = (Cell::new(false), Cell::new(false));
    let show = move |s: Arc<Session>, redraw: Redraw| {
        if looked.replace((s.look, s.text_scaling)) != (s.look, s.text_scaling) {
            // Sizes are asked for on this thread, and everything is drawn on the other.
            let (look, scaling) = (s.look, s.text_scaling);
            let set = move || {
                shell::set_look(look);
                crate::panel::set_text_scaling(scaling);
            };
            set();
            bar.update(move |_, _| set());
            bar.resize((s.screen.0, panel_height()));
            search.handle.place(ScreenEdge::Top, panel_height());
            bar.set_exclusive_zone(ExclusiveZone::Reserve(panel_height() as u32));
            banner.handle.resize(banner::size());
            osd.handle.resize(popups::osd_size());
            map.handle.place(ScreenEdge::Top, columns::map_top());
            tour.handle.resize(layout_guide::size());
        }
        // After the look: large text makes a row of dots higher.
        if let Some(at) = popups::workspace_moved(&popup_at, s.strip.stacked) {
            workspace.handle.place(at.edge, at.margin);
            workspace.handle.resize(at.size);
        }
        if glazed.replace(s.glass) != s.glass {
            let glass = s.glass;
            bar.update(move |_, _| shell::set_glass(glass));
        }
        if fonts.replace(s.fonts.clone()) != s.fonts {
            let fonts = s.fonts.clone();
            // For all surfaces.
            bar.update(move |_, tx| tx.set_font_families(fonts, adw::FONTS.1));
        }
        if text_rendering.replace(Some(s.text_rendering)) != Some(s.text_rendering) {
            // For all surfaces (patches/rune-text-rendering.patch). Not in an update of the bar's:
            // a surface that drew before it would keep the old words until something else changed.
            s.text_rendering.apply();
        }
        // The compositor draws the lock screen; nothing of ours may cover it.
        let open = s.overview && !s.locked;
        let next = s.clone();
        previews.handle.update(move |v: &mut Previews, tx| {
            if v.session.hovered != next.hovered {
                tx.animated();
            }
            v.session = next;
        });
        previews.handle.resize(s.screen);
        if swiped.replace(s.swipe) != s.swipe && redraw == Redraw::Previews {
            let next = s.clone();
            bar.update(move |p: &mut Panel, tx| p.swipe(&next, tx));
        }
        let here = open && !s.searching;
        let pull = s.swipe.overview.filter(|_| here);
        let pulled = pull.map(|(state, _)| (state - 1.0).clamp(0.0, 1.0));
        // Fingers bring it in before Show Apps is set.
        let held = pull.is_some_and(|(_, settle)| settle.is_none());
        let grid_on = here && (s.app_grid || (held && pulled > Some(0.0)));
        if pulling.replace(s.swipe.overview) != s.swipe.overview
            && let (Some(to), Some((_, settle))) = (pulled, pull)
        {
            grid.time
                .set(Duration::from_secs_f32(settle.unwrap_or(0.0)));
            if grid_on {
                grid.put(true);
            }
            grid.handle.update(move |g: &mut Grid, tx| {
                g.there |= grid_on;
                g.pull = Some((to, settle.unwrap_or(0.0)));
                match settle {
                    Some(_) => tx.animated(),
                    None => tx.instant(),
                }
            });
        } else if grid.on.get() != grid_on {
            let way = match open && s.app_grid && looked_for.get() != s.searching {
                true => GridWay::Search,
                false => GridWay::Apps,
            };
            grid.time
                .set(Duration::from_secs_f32(shell::grid_time(way)));
            grid.handle.update(move |g: &mut Grid, tx| {
                g.moves(grid_on, way, tx.clock());
            });
        }
        looked_for.set(s.searching);
        if !open {
            grid.drop_now();
        }
        grid.set(grid_on);
        let pickable = open && !s.searching && !s.previews.is_empty();
        previews.set(overview::drawn_over_previews(&s));
        if asked_for.replace(s.go_to.0) != s.go_to.0 {
            going.set(s.go_to.1);
        }
        if !open || s.search_focus != focused.get() {
            going.set(None);
        }
        if pickable && !s.app_grid && going.get() == Some(Place::Previews) {
            going.set(None);
            nav.go(Place::Previews, At::First);
        }
        // Fingers bring the search entry and the dash before the overview is open. They stay until
        // it is, or until what fingers let go of is back.
        let brings = |(state, settle): (f32, Option<f32>)| state > 0.0 || settle.is_some();
        let brought = !open && !s.locked && s.swipe.overview.is_some_and(brings);
        let docks = s.dock.as_ref().filter(|_| !s.locked);
        let docks = docks.map_or(&[][..], |d| &d.docks);
        if bringing.replace(brought) != brought && !open {
            search.handle.resize(overview::search_size(&s));
            search.set(brought);
            dash.set(&s, docks.first(), brought);
            further(&others, &s, docks.get(1..).unwrap_or_default(), brought);
        }
        if redraw != Redraw::All {
            return;
        }

        let next = s.clone();
        let recording = s.recording.is_some();
        let begins = !recorded.replace(recording) && recording;
        bar.update(move |p: &mut Panel, tx| {
            p.set(next, tx);
            if begins {
                // The first picture has the whole button and not a part of its fade.
                tx.instant();
            }
        });
        bar.show();
        if begins {
            bar.after_presented(|p, outcome, _| {
                if outcome.is_presented() {
                    p.cmds.send(Cmd::RecordingShown);
                }
            });
        }

        let next = s.clone();
        search.handle.update(move |v: &mut Search, tx| {
            if v.set(next) {
                tx.animated();
            }
        });
        let wanted = focused.replace(s.search_focus) != s.search_focus;
        search.set(open || brought);
        if (!opened.replace(open) || wanted) && open {
            grid.handle.release_keys();
            previews.handle.release_keys();
            previews.handle.update(|p: &mut Previews, tx| {
                p.focused = None;
                tx.blur();
            });
            dash.dash.handle.release_keys();
            grid.handle.update(|_, tx| tx.blur());
            dash.dash.handle.update(|_, tx| tx.blur());
            search.handle.request_keys();
            search.handle.update(Search::focus);
        }
        let size = overview::search_size(&s);
        let looks = open && s.searching;
        let mut late = shrinking.lock().unwrap_or_else(PoisonError::into_inner);
        if found.replace(looks) && open && !looks {
            // What was found is still on its way out.
            let (handle, shrinks) = (search.handle.clone(), shrinking.clone());
            let shrink = move || {
                *shrinks.lock().unwrap_or_else(PoisonError::into_inner) = None;
                handle.resize(size);
            };
            let time = Duration::from_secs_f32(shell::time(shell::SEARCH_FADE));
            *late = Some(glib::timeout_add_local_once(time, shrink));
        } else if looks || !open || late.is_none() {
            late.take().into_iter().for_each(glib::SourceId::remove);
            search.handle.resize(size);
        }
        drop(late);

        let next = s.clone();
        grid.handle.update(move |v: &mut Grid, tx| {
            if v.set(next) {
                tx.instant();
            }
            if let Some(key) = v.returning() {
                tx.focus_when_shown(key, tx.focus_visible());
            }
        });
        grid.handle
            .resize((s.screen.0, grid::height(s.screen) + grid::BOTTOM));

        locker.set(&s);
        labels.set(&s);
        resizing.set(&s);
        pie.set(&s);
        input.set(&s);
        let over = open || brought;
        dash.set(&s, docks.first(), over);
        further(&others, &s, docks.get(1..).unwrap_or_default(), over);
        let has = s.dock.as_ref().map_or((false, 0), |d| (d.keys, d.left));
        let keys = !docks.is_empty() && has.0;
        if on_dock.replace((keys, has.1)) != (keys, has.1) {
            let dash = &dash.dash.handle;
            if keys {
                dash.request_keys();
                dash.update(|d, tx| d.enter(tx));
            } else if !open {
                dash.release_keys();
                dash.update(|_, tx| tx.blur());
            }
        }
        let there = match going.get() {
            Some(Place::Dash) => true,
            Some(Place::Grid) => s.app_grid && !s.searching,
            _ => false,
        };
        if let Some(place) = going.get().filter(|_| there) {
            going.set(None);
            nav.go(place, At::First);
        }
        if !(open || docks.iter().any(|d| d.shown)) || s.launcher.anchor().is_some() {
            dash_name::show(&label, None);
        }

        let (folder, menu) = (&s.launcher.folder, s.launcher.anchor());
        let previews = s.launcher.previews.is_some();
        let sheets = (open || !docks.is_empty()) && (folder.is_some() || menu.is_some());
        if sheets {
            let next = s.clone();
            sheet.handle.update(move |v: &mut Sheet, tx| {
                // The compositor's pictures don't slide when a window comes or goes.
                match previews {
                    true => tx.instant(),
                    false => tx.animated(),
                }
                if let Some(key) = v.set(next) {
                    tx.focus_when_shown(key, true);
                }
                tx.set_title(v.title());
            });
        }
        // It keeps what it showed last while that goes.
        if sheets {
            let on = Sheet::on(&s);
            if on.target != *sheet_on.borrow() {
                sheet.handle.set_display(on.target.clone());
                sheet_on.replace(on.target);
            }
            sheet.handle.resize(on.size);
            sheet.time.set(Duration::from_secs_f32(match folder {
                Some(_) => shell::time(shell::FOLDER),
                None if previews => shell::time(shell::FADE),
                None => shell::time(shell::UNFOLD),
            }));
        }
        if s.locked {
            sheet.drop_now();
        } else if sheet.set(sheets) {
            sheet.handle.request_keys();
        }

        let on = !s.locked;
        let open = s.switcher.as_ref().filter(|_| on);
        let below = open.and_then(|o| o.strip.as_ref());
        for (surface, at) in [
            (&switcher, open.map(|o| &o.list)),
            (&switcher_icons, open.filter(|o| o.all).map(|o| &o.list)),
            (&switcher_windows, below),
        ] {
            if let Some(at) = at {
                let [x, y, width, height] = at.surface();
                let next = s.clone();
                surface.handle.update(move |v: &mut Popup, tx| {
                    v.session = next;
                    tx.animated();
                });
                surface.handle.resize((width, height));
                surface.handle.set_placement(Some(OverlayPlacement::Rect {
                    x,
                    y,
                    width,
                    height,
                }));
            }
            if s.locked {
                surface.drop_now();
            }
            surface.set(at.is_some());
        }
        let now = open.and_then(|_| switcher::words(&s));
        if said.replace(now.clone()) != now
            && let Some((.., name)) = now
        {
            a11y::say(&switcher.handle, name);
        }
        if on && s.banner.is_some() {
            let next = s.clone();
            banner.handle.update(move |b: &mut Banner, tx| {
                let was = b.open;
                let keys = b.set(next);
                if b.open != was {
                    tx.animated();
                }
                if keys {
                    tx.focus_when_shown("banner", true);
                }
            });
        } else {
            banner.handle.update(|b: &mut Banner, _| b.gone());
        }
        if s.locked {
            banner.drop_now();
        }
        banner.set(on && s.banner.is_some());
        let monitor = s.osd.as_ref().map(|o| &o.monitor);
        if let Some(monitor) = monitor.filter(|m| m.is_some() || osd_monitor.borrow().is_some()) {
            osd_monitor.replace(monitor.clone());
            let (handle, monitor) = (osd.handle.clone(), monitor.clone());
            // On the thread that knows the displays.
            osd.handle.update(move |_: &mut Popup, _| {
                handle.set_display(display(monitor.as_deref(), displays()));
            });
        }
        if let Some(shown) = s.strip.map.as_ref().filter(|_| on) {
            map.handle.resize(columns::map_size(&s, shown));
        }
        for (popup, on) in [
            (&osd, s.osd.is_some()),
            (&read_aloud, s.read_aloud.is_some()),
            (&workspace, on && s.workspace_popup.is_some()),
            (&map, on && s.strip.map.is_some()),
        ] {
            // The last content stays while a surface goes away.
            if on {
                let next = s.clone();
                popup
                    .handle
                    .update(move |v: &mut Popup, _| v.session = next);
            }
            popup.set(on);
        }
        let toured_now = on && layout_guide::shown(s.layout_tour.as_ref(), s.overview);
        if toured_now {
            let next = s.clone();
            tour.handle.update(move |v: &mut Popup, _| v.session = next);
        }
        tour.set(toured_now);
        let card = s.layout_tour.clone().filter(|_| on);
        let before = toured.replace(card.clone());
        if let Some(card) = card.filter(|c| before.as_ref() != Some(c)) {
            let title = card.title();
            tour.handle.update(move |_, tx| tx.set_title(title));
            a11y::say(&tour.handle, card.words(before.as_ref()));
        }
        let greeting = s.welcome.as_ref().is_some_and(|w| w.modal);
        if greeted.replace(s.welcome.clone()) != s.welcome {
            let (welcome, cmds) = (s.welcome.clone(), greets.clone());
            bar.update(move |_, _| welcome::set_aside(welcome.as_ref(), &cmds));
        }
        if practised.replace(s.practice.clone()) != s.practice {
            let windows = s.practice.clone();
            bar.update(move |_, _| practice::show(&windows));
        }
        let keyboard = on && s.on_banner;
        if on_banner.replace(keyboard) != keyboard {
            match keyboard {
                true => {
                    banner.handle.request_keys();
                    banner
                        .handle
                        .update(|_: &mut Banner, tx| tx.focus_when_shown("banner", true));
                }
                false => banner.handle.release_keys(),
            }
        }
        for (surface, on) in [
            (&dialog, on && s.dialog.is_some()),
            (&window_menu, on && s.window_menu.is_some()),
            (&aid, on && s.aid.is_some()),
            (&devices, on && s.devices.is_some()),
            (&welcomed, on && greeting),
        ] {
            if on {
                let next = s.clone();
                surface
                    .handle
                    .update(move |v: &mut Popup, _| v.session = next);
            }
            if s.locked {
                surface.drop_now();
            }
        }
        dialog.handle.resize(s.screen);
        if let Some(menu) = &s.window_menu {
            window_menu.handle.resize(dialogs::menu_screen(&s, menu));
            let monitor = menu.monitor.as_ref().map(|(name, _)| name.clone());
            if menu_monitor.replace(monitor.clone()) != monitor {
                let handle = window_menu.handle.clone();
                // On the thread that knows the displays.
                window_menu.handle.update(move |_: &mut Popup, _| {
                    handle.set_display(display(monitor.as_deref(), displays()));
                });
            }
        }
        // Another question must not find the keys on the button for the last one.
        let asks = s.dialog.as_ref().map(|d| d.cancel.clone());
        let other = asked.replace(asks.clone()) != asks;
        if (dialog.set(on && s.dialog.is_some()) || (on && other))
            && let Some(shown) = &s.dialog
        {
            let button = dialogs::default_button(shown);
            dialog.handle.request_keys();
            dialog
                .handle
                .update(move |_: &mut Popup, tx| tx.focus_when_shown(button, true));
        }
        aid.handle.resize(s.screen);
        let asks = s.aid.as_ref().map(|d| d.cancel.clone());
        let other = asked_aid.replace(asks.clone()) != asks;
        aid.set(on && s.aid.is_some());
        if let Some(shown) = s.aid.as_ref().filter(|_| on && other) {
            let button = dialogs::default_button(shown);
            aid.handle.request_keys();
            aid.handle
                .update(move |_: &mut Popup, tx| tx.focus_when_shown(button, true));
        }
        if window_menu.set(on && s.window_menu.is_some()) {
            window_menu.handle.request_keys();
            window_menu
                .handle
                .update(|_: &mut Popup, tx| tx.focus_when_shown("row-0", true));
        }
        devices.handle.resize(s.screen);
        if devices.set(on && s.devices.is_some())
            && let Some(first) = s.devices.as_ref().and_then(|d| d.first())
        {
            let first = first.name();
            devices.handle.request_keys();
            devices
                .handle
                .update(move |_: &mut Popup, tx| tx.focus_when_shown(first, true));
        }
        welcomed.handle.resize(s.screen);
        if welcomed.set(on && greeting) {
            let first = s.welcome.as_ref().map_or("skip", |w| w.first());
            welcomed.handle.request_keys();
            welcomed
                .handle
                .update(move |_: &mut Popup, tx| tx.focus_when_shown(first, true));
        }
        let frozen = s.shot.open.as_ref().filter(|_| on);
        let primary = frozen.map_or(0, |f| f.primary());
        let next = s.clone();
        shot.handle.update(move |t: &mut screenshot::Tool, tx| {
            if t.set(next, tx) {
                tx.focus_when_shown("screenshot", false);
            }
        });
        let mut rest = frozen.into_iter().flat_map(|f| {
            let screens = f.screens.iter().enumerate();
            screens.filter(move |(i, _)| *i != primary)
        });
        for other in &shot_others {
            let next = rest.next();
            if let Some((i, (output, _))) = next {
                let (handle, name) = (other.handle.clone(), output.name.clone());
                other.handle.update(move |o: &mut screenshot::Other, _| {
                    o.put(i);
                    handle.set_display(display(Some(&name), displays()));
                });
                cover(&other.handle, (output.rect.w as f32, output.rect.h as f32));
            }
            other.set(next.is_some());
        }
        if let Some((output, _)) = frozen.and_then(|f| f.screens.get(primary)) {
            cover(&shot.handle, (output.rect.w as f32, output.rect.h as f32));
        }
        if shot.set(on && (frozen.is_some() || s.shot.busy)) {
            shot.handle.request_keys();
        }
        let shown_webcam = s.webcam.as_ref().filter(|_| on).cloned();
        if let Some(ref w) = shown_webcam {
            let name = w.monitor_name.as_deref();
            webcam.handle.set_display(display(name, displays()));
            cover(
                &webcam.handle,
                (w.monitor_size.0 as f32, w.monitor_size.1 as f32),
            );
        }
        webcam
            .handle
            .update(move |b: &mut webcam_bubble::Bubble, _| {
                b.set(shown_webcam.as_ref());
            });
        webcam.set(on && s.webcam.is_some());
        for (surface, on, height) in [
            (&monitors, on && s.monitors.is_some(), monitors::height()),
            (&parts, on && s.parts.is_some(), parts::height()),
        ] {
            if on {
                let next = s.clone();
                let handle = &surface.handle;
                handle.update(move |c: &mut Chooser, tx| c.set(next, input_views::held(tx.mods())));
                handle.set_placement(Some(OverlayPlacement::Rect {
                    x: 0.0,
                    y: ((s.screen.1 - height) / 2.0).floor(),
                    width: s.screen.0,
                    height,
                }));
                handle.resize((s.screen.0, height));
            }
            if surface.set(on) {
                surface.handle.request_keys();
            }
        }
        let shown = s.pad.as_ref().filter(|_| on);
        let connector = shown.map(|p| p.info.connector.clone());
        let next = s.clone();
        let handle = pad.handle.clone();
        pad.handle.update(move |p: &mut PadUi, tx| {
            p.set(next, tx);
            // On the thread that knows the displays.
            let Some(connector) = connector else { return };
            let named = |d: &Display| connector.is_some() && d.name == connector;
            let size = displays().into_iter().find(named).map(|d| {
                let [_, _, width, height] = d.native_bounds();
                (width as f32, height as f32)
            });
            handle.set_display(display(connector.as_deref(), displays()));
            cover(&handle, size.unwrap_or(p.screen()));
        });
        if pad.set(shown.is_some()) {
            pad.handle.request_keys();
            pad.handle
                .update(|_: &mut PadUi, tx| tx.focus_when_shown("pad-osd", false));
        }
        warn(&stuck, &s);
        if on && s.run.is_some() {
            let next = s.clone();
            run.handle.update(move |v: &mut Run, _| v.set(next));
        }
        if s.locked {
            run.drop_now();
            shortcuts.drop_now();
            prompt.drop_now();
            share.drop_now();
        }
        prompt.handle.resize(s.screen);
        let asks = on && s.prompt.is_some();
        let came = prompt.set(asks);
        if came {
            prompt.handle.request_keys();
        }
        let next = s.clone();
        prompt.handle.update(move |p: &mut PromptUi, tx| {
            if p.set(next) || came {
                tx.focus_when_shown(p.first(), true);
            }
            if !asks {
                p.wipe();
            }
        });
        if copied.replace(s.copied.clone()) != s.copied
            && let Some(link) = s.copied.clone()
        {
            // While it still has the keyboard, which the clipboard needs.
            share
                .handle
                .update(move |_, tx| tx.copy(String::clone(&link)));
        }
        share.handle.resize(s.screen);
        if share.set(on && s.share.is_some()) {
            share.handle.request_keys();
        }
        let next = s.clone();
        share.handle.update(move |ui, tx| ui.set(&next, tx));
        run.handle.resize(s.screen);
        if run.set(on && s.run.is_some()) {
            run.handle.request_keys();
            run.handle.update(Run::open);
        }
        let next = s.clone();
        shortcuts
            .handle
            .update(move |k: &mut KeyboardShortcuts, _| k.set(next));
        shortcuts.handle.resize(s.screen);
        if shortcuts.set(on && s.shortcuts.is_some()) {
            shortcuts.handle.request_keys();
            shortcuts.handle.update(KeyboardShortcuts::open);
        }
    };
    core::spawn(commands, answers, show);
    app.on_displays(move |_, _| {
        shares.update(ShareUi::moved);
        cmds.send(Cmd::Screens(screens(&displays())));
        cmds.send(Cmd::Displays);
    })
    .run();
}

/// A surface above the others that never takes the pointer.
fn untouched<T: 'static>(name: &'static str, view: fn(&T, &mut Cx<T>) -> El) -> OverlaySpec<T> {
    layer(name, (1280.0, 800.0), ScreenEdge::Top, view)
        .interactive(false)
        .wayland_layer(WaylandLayer::Overlay)
        .exclusive_zone(ExclusiveZone::Ignore)
}

/// Lets the keyboard go from one surface of the overview to another: the compositor gives it to
/// the one that asks for it, and otherwise to the search entry.
fn navigate(
    keys: &Keys,
    search: &OverlayHandle<Search>,
    grid: &OverlayHandle<Grid>,
    previews: &OverlayHandle<Previews>,
    dash: &OverlayHandle<Dash>,
) {
    let (search, grid) = (search.clone(), grid.clone());
    let (previews, dash) = (previews.clone(), dash.clone());
    keys.connect(move |place, at| {
        if let At::Page(on) = at {
            return grid.update(move |g, tx| g.turn(on, tx));
        }
        if place != Place::Grid {
            grid.release_keys();
            grid.update(|_, tx| tx.blur());
        }
        if place != Place::Previews {
            previews.release_keys();
            previews.update(|_, tx| tx.blur());
        }
        if place != Place::Dash {
            dash.release_keys();
            dash.update(|_, tx| tx.blur());
        }
        match place {
            Place::Search => search.update(move |s, tx| s.enter(at, tx)),
            Place::Grid => {
                grid.request_keys();
                grid.update(move |g, tx| g.enter(at, tx));
            }
            Place::Previews => {
                previews.request_keys();
                previews.update(move |p, tx| p.enter(at, tx));
            }
            Place::Dash => {
                dash.request_keys();
                dash.update(move |d, tx| d.enter(tx));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dialog_finds_its_windows_monitor() {
        let monitor = |raw, name: &str| Display {
            id: Some(DisplayId::from_raw(raw)),
            name: Some(name.into()),
            position: (0, 0),
            size: (1280, 800),
            scale: 1.0,
            primary: raw == 1,
        };
        let all = || vec![monitor(1, "DP-1"), monitor(2, "HDMI-A-1")];
        let second = DisplayTarget::Id(DisplayId::from_raw(2));
        assert_eq!(display(Some("HDMI-A-1"), all()), second);
        assert_eq!(display(Some("DP-9"), all()), DisplayTarget::Primary);
        assert_eq!(display(None, all()), DisplayTarget::Primary);
    }

    #[test]
    fn a_window_that_hangs_again_gets_the_question_that_is_going_away() {
        let free = [(0, None, false), (2, Some(7), true), (3, Some(8), false)];
        assert_eq!(pick(7, free.into_iter()), Some(2));
        assert_eq!(pick(8, free.into_iter()), Some(3));
        // Another window has one that is off the screen, if there is any.
        assert_eq!(pick(9, free[1..].iter().copied()), Some(3));
        assert_eq!(pick(9, free[1..2].iter().copied()), Some(2));
        assert_eq!(pick(9, [].into_iter()), None);
    }
}
