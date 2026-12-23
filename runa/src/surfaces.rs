//! The layer-shell surfaces: which there are, and when each is on screen.

use std::cell::Cell;
use std::sync::Arc;

use adw::shell::PANEL_HEIGHT as PANEL;
use rune::*;
use tuna_shell_control::app_grid::grid_top;
use tuna_shell_control::{
    APP_GRID_NAMESPACE, DASH_NAMESPACE, GTK_BANNERS_NAMESPACE, GTK_PANEL_NAMESPACE, OSD_NAMESPACE,
    OVERVIEW_NAMESPACE, PREVIEW_CHROME_NAMESPACE, SWITCHER_NAMESPACE, WORKSPACE_POPUP_NAMESPACE,
};

use crate::core;
use crate::overview::{self, Dash, Grid, Search};
use crate::panel::{self, Panel};
use crate::popups::{self, Popup};
use crate::session::{Cmds, Session};

/// Space GNOME leaves under the app grid, for the dash.
const GRID_BOTTOM: f32 = 127.0;

fn layer<T: 'static>(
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
fn regions() -> OverlayOptions {
    OverlayOptions {
        input: OverlayInput::Regions,
        ..Default::default()
    }
}

/// Shows and hides a surface once per change.
struct Shown<T: 'static> {
    handle: OverlayHandle<T>,
    on: Cell<bool>,
}

impl<T: 'static> Shown<T> {
    fn new(handle: OverlayHandle<T>) -> Self {
        Self {
            handle,
            on: Cell::new(false),
        }
    }

    /// True when it has just been shown.
    fn set(&self, on: bool) -> bool {
        if self.on.replace(on) == on {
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

pub fn run() {
    let (send, commands) = async_channel::unbounded();
    let cmds = Cmds(send);
    let spec = AppSpec::new("Runa Tuna", (320.0, 200.0), || (), |(), _| el());
    let mut app = App::new(spec).windowless();

    let bar = app.overlay(
        layer(
            GTK_PANEL_NAMESPACE,
            (1280.0, PANEL),
            ScreenEdge::Top,
            panel::view,
        )
        .exclusive_zone(ExclusiveZone::Reserve(PANEL as u32))
        .span_edge(true)
        .options(OverlayOptions {
            keys: KeyPolicy::Exclusive,
            ..Default::default()
        })
        .poll(panel::poll),
        Panel::new(cmds.clone()),
    );
    let parent = bar.clone();
    bar.update(move |p: &mut Panel, _| {
        p.host.bind_overlay(&parent);
        p.bar = Some(parent);
    });
    bar.show();

    let keys = OverlayOptions {
        keys: KeyPolicy::Exclusive,
        ..regions()
    };
    let search = Shown::new(
        app.overlay(
            layer(
                OVERVIEW_NAMESPACE,
                overview::SEARCH_SIZE,
                ScreenEdge::Top,
                overview::search,
            )
            .options(keys),
            Search::new(cmds.clone()),
        ),
    );
    let grid = Shown::new(
        app.overlay(
            layer(
                APP_GRID_NAMESPACE,
                (1280.0, 400.0),
                ScreenEdge::Bottom,
                overview::grid,
            )
            .margin(GRID_BOTTOM)
            .span_edge(true),
            Grid {
                session: Arc::default(),
                cmds: cmds.clone(),
            },
        ),
    );
    let dash = Shown::new(
        app.overlay(
            layer(
                DASH_NAMESPACE,
                (600.0, 100.0),
                ScreenEdge::Bottom,
                overview::dash_view,
            )
            .margin(overview::DASH_MARGIN),
            Dash {
                session: Arc::default(),
                cmds: cmds.clone(),
            },
        ),
    );

    let popup = || Popup {
        session: Arc::default(),
        cmds: cmds.clone(),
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
            .options(regions()),
            popup(),
        ),
    );
    let switcher = Shown::new(
        app.overlay(
            layer(
                SWITCHER_NAMESPACE,
                (400.0, 160.0),
                ScreenEdge::Top,
                popups::switcher,
            )
            .interactive(false)
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore),
            popup(),
        ),
    );
    let banner = Shown::new(
        app.overlay(
            layer(
                GTK_BANNERS_NAMESPACE,
                popups::BANNER_SIZE,
                ScreenEdge::Top,
                popups::banner_view,
            )
            .options(regions()),
            popup(),
        ),
    );
    let floating = |name, view| {
        layer(name, popups::OSD_SIZE, ScreenEdge::Bottom, view)
            .margin(popups::OSD_MARGIN)
            .interactive(false)
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore)
    };
    let osd = Shown::new(app.overlay(floating(OSD_NAMESPACE, popups::osd_view), popup()));
    let workspace = Shown::new(app.overlay(
        floating(WORKSPACE_POPUP_NAMESPACE, popups::workspace_view),
        popup(),
    ));

    // Runs on the session thread, after every change.
    let show = move |s: Arc<Session>| {
        let next = s.clone();
        bar.update(move |p: &mut Panel, _| p.set(next));

        // The compositor draws the lock screen; nothing of ours may cover it.
        let open = s.overview && !s.locked;
        let next = s.clone();
        search.handle.update(move |v: &mut Search, _| v.set(next));
        if search.set(open) {
            search.handle.request_keys();
            search.handle.update(Search::focus);
        }
        search.handle.resize(match s.searching {
            true => (overview::SEARCH_SIZE.0, overview::RESULTS_HEIGHT),
            false => overview::SEARCH_SIZE,
        });

        let next = s.clone();
        grid.handle.update(move |v: &mut Grid, _| v.session = next);
        let work = s.screen.1 - PANEL;
        let height = work - grid_top(work as i32) as f32 - GRID_BOTTOM;
        grid.handle.resize((s.screen.0, height.max(140.0)));
        grid.set(open && s.app_grid && !s.searching);

        let next = s.clone();
        dash.handle.update(move |v: &mut Dash, _| v.session = next);
        dash.handle.resize(overview::dash_size(&s));
        dash.set(open);

        let next = s.clone();
        previews
            .handle
            .update(move |v: &mut Popup, _| v.session = next);
        previews.handle.resize(s.screen);
        previews.set(open && !s.searching && !s.previews.is_empty());

        let on = !s.locked;
        for (popup, on) in [
            (&switcher, on && s.switcher.is_some()),
            (&banner, on && s.banner.is_some()),
            (&osd, s.osd.is_some()),
            (&workspace, on && s.workspace_popup.is_some()),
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
        if s.switcher.is_some() {
            let [x, y, width, height] = popups::switcher_rect(&s);
            switcher.handle.resize((width, height));
            let at = OverlayPlacement::Rect {
                x,
                y,
                width,
                height,
            };
            switcher.handle.set_placement(Some(at));
        }
    };
    core::spawn(commands, show);
    app.run();
}
