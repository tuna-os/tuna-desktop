//! Tuna's scrolling layout as the shell shows it: the workspace's name and where the view is on the
//! strip of columns, both in the top bar, and a map of the strip while Super is held to move along
//! it. What they say is the GTK shell's own ([`workspace_names`], [`strip_view`] and
//! [`strip_minimap_layout`](crate::strip_minimap_layout)).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::shell;
use rune::{Color, Cx, El, GesturePhase, Tx, WheelEvent, el};
use tuna_shell_control::gsettings::settings;
use tuna_shell_control::{StripMinimap, StripView};
use tuna_shell_host::control::ControlClient;

use crate::layout_mode;
use crate::panel::Panel;
use crate::popups::Popup;
use crate::session::{Cmd, Session};
use crate::strip_minimap_layout::{self as map_layout, COLUMN_INSET, ICON_GAP};
use crate::strip_view;
use crate::workspace_names::{self, Rgb, WorkspaceNames};

/// How far fingers go on a touchpad for a step of a wheel.
const STEP: f32 = 30.0;
/// Between the top bar and the map.
const MAP_MARGIN: f32 = 12.0;
/// What the map leaves free of the monitor's width, beside itself.
const MAP_SIDES: f32 = 2.0 * (shell::MAP_EDGE + 24.0);

/// Empty in the other layouts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Strip {
    /// Of the active workspace, when the user gave it a name.
    pub name: Option<String>,
    pub color: Option<Rgb>,
    /// `None` too when there is nowhere to go.
    pub view: Option<StripView>,
    /// The workspaces are one above the other.
    pub stacked: bool,
    /// While Super is held.
    pub map: Option<StripMinimap>,
}

/// Follows the compositor and the settings.
pub struct Follow {
    pub names: Rc<WorkspaceNames>,
    layout: Option<gio::Settings>,
    named: Rc<RefCell<(Option<String>, Option<Rgb>)>>,
    view: Cell<Option<StripView>>,
    map: RefCell<Option<StripMinimap>>,
    /// The connection the map came over: nothing would take away one of an earlier one.
    connection: Cell<u64>,
}

impl Follow {
    /// `changed` runs whenever the name may differ, also while it is read.
    pub fn start(changed: impl Fn() + 'static) -> Rc<Self> {
        let named = Rc::new(RefCell::default());
        let layout = layout_mode::settings();
        let names = WorkspaceNames::new(
            workspace_names::settings(),
            layout.clone(),
            settings("org.tuna.shell.strip"),
            {
                let named = named.clone();
                move |name: Option<&str>, color| {
                    named.replace((name.map(str::to_owned), color));
                    changed();
                }
            },
        );
        names.connect_directory(|directory| {
            tuna_shell_host::apps::set_launch_directory(directory.map(Into::into));
        });
        Rc::new(Self {
            names,
            named,
            layout,
            view: Cell::default(),
            map: RefCell::default(),
            connection: Cell::default(),
        })
    }

    pub fn view(&self, view: Option<StripView>) {
        self.view.set(strip_view::shown(view));
    }

    pub fn map(&self, map: Option<StripMinimap>) {
        self.map.replace(map);
    }

    pub fn read(&self, control: Option<&ControlClient>, s: &mut Session) {
        let connection = control.map_or(0, |c| c.connection_generation());
        if self.connection.replace(connection) != connection {
            self.map.replace(None);
        }
        let active = s.workspaces.iter().position(|w| *w == s.active_workspace);
        self.names.set_active(active);
        let (name, color) = self.named.borrow().clone();
        s.strip = Strip {
            name,
            color,
            view: self.view.get(),
            stacked: self.layout.as_ref().is_some_and(layout_mode::scrolling),
            map: self.map.borrow().clone(),
        };
    }
}

/// What comes after Activities.
pub fn in_bar(s: &Session) -> impl Iterator<Item = El> {
    let swatch = s.strip.color.map(|[r, g, b]| {
        let part = |amount: f64| (amount * 255.0).round() as u32;
        shell::panel_swatch(Color::srgb(part(r) << 16 | part(g) << 8 | part(b)))
    });
    let view = s.strip.view.filter(|_| !s.strip.stacked).map(|view| {
        let (start, width) = strip_view::thumb(view, shell::PANEL_STRIP.into());
        let words = strip_view::text(view);
        shell::panel_strip(&words, start as f32, width as f32).help(words)
    });
    let name = s.strip.name.as_deref().map(shell::panel_name);
    [swatch, name, view].into_iter().flatten()
}

impl Panel {
    /// The wheel over the top bar goes from column to column.
    pub fn wheel(&mut self, w: WheelEvent, tx: &mut Tx) -> bool {
        let view = self.session.strip.view;
        if view.is_none() || (w.dx.abs() > w.dy.abs()) {
            return false;
        }
        tx.live_only();
        self.scrolled += w.dy;
        if w.precise && w.phase != GesturePhase::Ended && self.scrolled.abs() < STEP {
            return true;
        }
        let by = std::mem::take(&mut self.scrolled);
        // The content goes up when the wheel goes down.
        let step = strip_view::wheel_step(f64::from(-by), view);
        if let Some(step) = step.filter(|_| w.phase != GesturePhase::Ended) {
            self.cmds.send(Cmd::Column(step));
        }
        true
    }
}

/// How long the map takes to come and to go.
pub const MAP_FADE: f32 = 0.15;

/// How far the map is from the top of the screen.
pub fn map_top() -> f32 {
    crate::panel::panel_height() + MAP_MARGIN
}

fn laid_out(s: &Session, map: &StripMinimap) -> map_layout::Layout {
    map_layout::layout(map, (s.screen.0 - MAP_SIDES) as i32)
}

pub fn map_size(s: &Session, map: &StripMinimap) -> (f32, f32) {
    let l = laid_out(s, map);
    let edges = 2.0 * shell::MAP_EDGE;
    (l.width as f32 + edges, l.height as f32 + edges)
}

pub fn map_view(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let s = &*p.session;
    let Some(map) = s.strip.map.as_ref().filter(|_| p.shown) else {
        return el();
    };
    let l = laid_out(s, map);
    let accent = u32::from_str_radix(s.accent.trim_start_matches('#'), 16).unwrap_or(0x3584e4);
    let columns = map.columns.iter().zip(&l.columns).enumerate();
    let columns = columns.map(|(i, (column, tile))| {
        let windows = column.windows.iter().filter(|_| tile.icon > 0);
        let icons = windows.map(|window| {
            let app = s.window(*window).and_then(|w| w.app.as_deref());
            shell::app_icon(s.icon(app.and_then(|id| s.app(id))), tile.icon as f32)
        });
        let at = [
            tile.x,
            COLUMN_INSET,
            tile.width,
            l.height - 2 * COLUMN_INSET,
        ];
        let selected = map.view.focused == Some(i as u32);
        shell::map_column(
            at.map(|v| v as f32),
            ICON_GAP as f32,
            selected.then(|| Color::srgb(accent)),
            icons,
        )
        .a11y_hidden()
    });
    let pill = shell::strip_map(
        &map_layout::name(map.view),
        (l.width as f32, l.height as f32),
        columns,
        (l.view.0 as f32, l.view.1 as f32),
    );
    // In a page: what leaves it fades out.
    el().w_full()
        .h_full()
        .child(shell::fading_for(pill, MAP_FADE))
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};
    use tuna_shell_control::StripMinimapColumn;

    use super::*;
    use crate::panel;
    use crate::popups;
    use crate::tests::{Surface, session};

    const VIEW: StripView = StripView {
        columns: 4,
        focused: Some(1),
        start: 250,
        end: 750,
    };

    fn scrolling() -> Session {
        Session {
            overview: false,
            strip: Strip {
                name: Some("Mail".into()),
                color: Some([1.0, 0.0, 0.0]),
                view: Some(VIEW),
                stacked: true,
                map: None,
            },
            ..session()
        }
    }

    fn bar(session: Session) -> Surface<Panel> {
        let make = |session, cmds| {
            let mut panel = Panel::new(cmds);
            panel.session = session;
            panel
        };
        Surface::new(make, panel::view, (1280.0, 32.0), session)
    }

    fn at(ui: &Surface<Panel>, key: &str) -> [f32; 4] {
        let all = ui.runtime.elements();
        let found = all.into_iter().find(|e| e.key.as_deref() == Some(key));
        found.unwrap_or_else(|| panic!("there is no {key}")).rect
    }

    #[test]
    fn a_long_name_leaves_room_for_the_rows() {
        let mut s = scrolling();
        s.strip.name = Some("Mail and calendar and a lot more".into());
        let ui = bar(s);
        assert_eq!(at(&ui, "workspace-name")[2].round(), 180.0);
        assert_eq!(
            at(&ui, crate::ws_rows::KEY)[2],
            crate::ws_grid::WIDTH as f32
        );
    }

    fn turned(dy: f32, precise: bool) -> WheelEvent {
        let mut w = WheelEvent::default();
        (w.dy, w.precise) = (dy, precise);
        w
    }

    #[test]
    fn the_wheel_goes_from_column_to_column() {
        let mut ui = bar(scrolling());
        let mut turn = |w| {
            let mut took = false;
            ui.runtime.update(|p, tx| took = p.wheel(w, tx));
            (took, ui.commands())
        };
        assert_eq!(turn(turned(-40.0, false)), (true, vec![Cmd::Column(1)]));
        assert_eq!(turn(turned(40.0, false)), (true, vec![Cmd::Column(-1)]));
        // Fingers go a while for a step.
        assert_eq!(turn(turned(-20.0, true)), (true, vec![]));
        assert_eq!(turn(turned(-20.0, true)), (true, vec![Cmd::Column(1)]));
        assert_eq!(turn(turned(-20.0, true)), (true, vec![]));
        // Without a strip the wheel isn't the bar's.
        let mut ui = bar(session());
        let mut took = true;
        ui.runtime
            .update(|p, tx| took = p.wheel(turned(-40.0, false), tx));
        assert!(!took);
        assert_eq!(ui.commands(), []);
    }

    fn map() -> StripMinimap {
        let column = |start, end, windows: &[u64]| StripMinimapColumn {
            start,
            end,
            windows: windows.to_vec(),
        };
        let map = StripMinimap {
            view: StripView {
                columns: 2,
                focused: Some(1),
                start: 500,
                end: 1000,
            },
            columns: vec![column(10, 490, &[1, 2]), column(510, 990, &[1])],
        };
        assert!(map.is_valid());
        map
    }

    #[test]
    fn the_map_says_what_the_strip_has() {
        let mut s = scrolling();
        s.strip.map = Some(map());
        let size = map_size(&s, &map());
        // Half of the strip is in view.
        assert_eq!(size, (480.0 + 26.0, 96.0 + 26.0));
        let popup = |session, cmds| Popup {
            session,
            cmds,
            shown: true,
            alt: false,
        };
        let ui = Surface::new(popup, map_view, size, s);
        let words = "Strip minimap: Column 2 of 2, showing 50–100% of the strip";
        assert!(ui.read().contains(words));
        let pill = ui.runtime.elements();
        let pill = pill
            .iter()
            .find(|e| e.key.as_deref() == Some("strip-map"))
            .unwrap();
        assert_eq!(pill.rect, [0.0, 0.0, size.0, size.1]);
        let nothing: Runtime<Popup> = Runtime::new(
            popup(Default::default(), ui_cmds()),
            map_view,
            size,
            Env::new(true, 1.0),
        );
        assert!(nothing.find("strip-map").is_none());
    }

    fn mapped(shown: bool) -> Surface<Popup> {
        let mut s = scrolling();
        s.strip.map = Some(map());
        let size = map_size(&s, &map());
        let popup = move |session, cmds| Popup {
            session,
            cmds,
            shown,
            alt: false,
        };
        Surface::new(popup, map_view, size, s)
    }

    fn show(ui: &mut Surface<Popup>, shown: bool) {
        ui.runtime.update(|p, tx| {
            p.shown = shown;
            crate::surfaces::change(tx);
        });
        ui.runtime.frame(0.0);
    }

    /// How opaque the map is drawn, if it is.
    fn opacity(ui: &Surface<Popup>) -> Option<f32> {
        let mut all = ui.runtime.elements().into_iter();
        all.find(|e| e.key.as_deref() == Some("strip-map"))
            .map(|e| e.opacity)
    }

    fn part_way(opacity: Option<f32>) -> bool {
        opacity.is_some_and(|o| o > 0.0 && o < 1.0)
    }

    #[test]
    fn the_map_has_nothing_in_it_until_it_is_shown() {
        assert!(mapped(false).runtime.find("strip-map").is_none());
    }

    /// Reduced Motion keeps the fade; with animations off there is none. The slow-down
    /// factor is `shell::tween`'s.
    #[test]
    fn the_map_fades_as_the_motion_policy_has_it() {
        for (fades_only, still) in [(false, false), (true, false), (false, true)] {
            shell::set_look(shell::Look {
                fades_only,
                still,
                ..Default::default()
            });
            let case = format!("fades_only {fades_only}, still {still}");
            let mut ui = mapped(false);
            for shown in [true, false] {
                show(&mut ui, shown);
                ui.runtime.frame(1.0 / 60.0);
                let first = opacity(&ui);
                if still {
                    assert_eq!(first, shown.then_some(1.0), "{shown}, {case}");
                } else {
                    assert!(part_way(first), "{shown}, {case}: {first:?}");
                    // Longer than GNOME's 100 ms for a dialog.
                    ui.runtime.frame(0.1);
                    let late = opacity(&ui);
                    assert!(part_way(late), "{shown}, {case}: {late:?}");
                }
                ui.settle();
                assert_eq!(opacity(&ui), shown.then_some(1.0), "{shown}, {case}");
            }
            if still {
                continue;
            }
            // Super again before it is gone.
            show(&mut ui, true);
            ui.settle();
            show(&mut ui, false);
            ui.runtime.frame(0.05);
            let going = opacity(&ui);
            assert!(part_way(going), "{case}: {going:?}");
            show(&mut ui, true);
            ui.settle();
            assert_eq!(opacity(&ui), Some(1.0), "{case}");
        }
        shell::set_look(shell::Look::default());
    }

    /// They stand in a column, as in the overview then, at the side where its thumbnails are.
    #[test]
    fn the_workspace_popup_is_upright() {
        let mut s = scrolling();
        s.workspace_popup = Some((1, 12));
        let size = popups::workspace_place(true).size;
        let popup = |session, cmds| Popup {
            session,
            cmds,
            shown: true,
            alt: false,
        };
        let ui = Surface::new(popup, popups::workspace_view, size, s);
        let all = ui.runtime.elements();
        let of = |key: &str| all.iter().find(|e| e.key.as_deref() == Some(key));
        let [x, y, w, h] = of("workspace-switcher").unwrap().rect;
        assert_eq!((x, w), (12.0, 58.0));
        assert_eq!(size.0, x + w + 12.0);
        assert_eq!((y + h / 2.0, h), (size.1 / 2.0, 12.0 * 44.0 - 12.0 + 38.0));
        let (first, second) = (of("slot-0").unwrap().rect, of("slot-1").unwrap().rect);
        assert_eq!((second[0], second[1]), (first[0], first[1] + 44.0));
    }

    #[test]
    fn the_upright_popup_is_at_the_side_of_the_monitor() {
        use crate::direction::FORCED;
        use rune::ScreenEdge;

        for (rtl, side) in [(false, ScreenEdge::Right), (true, ScreenEdge::Left)] {
            FORCED.set(Some(rtl));
            let place = popups::workspace_place(true);
            assert_eq!((place.edge, place.margin), (side, 0.0), "rtl {rtl}");
            let row = popups::workspace_place(false);
            assert_eq!(
                (row.edge, row.margin, row.size),
                (ScreenEdge::Bottom, popups::OSD_MARGIN, popups::osd_size())
            );
        }
        FORCED.set(None);
    }

    /// Large text makes the row's pill higher, and its surface with it, in the same layout.
    #[test]
    fn the_workspace_popups_surface_grows_with_the_text() {
        let last = std::cell::Cell::new(popups::workspace_place(false));
        assert_eq!(popups::workspace_moved(&last, false), None);
        shell::set_look(shell::Look {
            text_scale: 3.0,
            ..Default::default()
        });
        let at = popups::workspace_moved(&last, false).expect("a new size");
        let mut s = scrolling();
        s.strip.stacked = false;
        s.workspace_popup = Some((1, 4));
        let popup = |session, cmds| Popup {
            session,
            cmds,
            shown: true,
            alt: false,
        };
        let ui = Surface::new(popup, popups::workspace_view, at.size, s);
        let all = ui.runtime.elements();
        let pill = all
            .iter()
            .find(|e| e.key.as_deref() == Some("workspace-switcher"));
        let [_, y, _, h] = pill.unwrap().rect;
        assert!(y >= 0.0 && y + h <= at.size.1, "{y} {h} {:?}", at.size);
        assert_eq!(popups::workspace_moved(&last, false), None);
        shell::set_look(shell::Look::default());
    }

    fn ui_cmds() -> crate::session::Cmds {
        crate::session::Cmds(async_channel::unbounded().0, async_channel::unbounded().0)
    }
}
