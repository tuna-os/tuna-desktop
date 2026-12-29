use rune::edit::Key;
use rune::{Color, Curve, Direction, El, KeyEvent, Phase, Tx, el};
use tuna_shell_control::features::strip_scroll::StripScroll;

use crate::panel::{Panel, panel_height};
use crate::session::{Cmd, Session};
use crate::ws_grid::{self, Press, Request};

pub const KEY: &str = "workspace-rows";
const BAR_PADDING: f32 = 8.0;
const TRACK: f32 = ws_grid::TRACK_ALPHA as f32;
/// The GTK shell draws the rows inside Activities, after its 12 px padding and the gutter, and ends
/// the button 12 px after them. Runa's rows sit beside the button, so the button's own end margin
/// comes out of the gutter, and the rows keep the rest of the GTK shell's room after them.
pub const GUTTER_IN_ACTIVITIES: f32 = ws_grid::GUTTER as f32 - 3.0;
const AFTER: f32 = 15.0;

fn room() -> f64 {
    f64::from(panel_height() - BAR_PADDING)
}

impl Panel {
    fn rows(&self) -> (ws_grid::Rows, usize) {
        let active = self.dots.active();
        let count = self.session.workspaces.len();
        (ws_grid::rows(count, active, room()), active)
    }

    pub fn ask_rows(&mut self, request: Request) {
        match request {
            Request::Scroll(scroll) => self.cmds.send(Cmd::StripScroll(scroll)),
            Request::Column(step) => self.cmds.send(Cmd::Column(step)),
            Request::Workspace(index) => {
                if let Some(workspace) = self.session.workspaces.get(index) {
                    self.cmds.send(Cmd::FocusWorkspace(*workspace));
                }
            }
            Request::KeepKeyboard => {}
        }
    }

    fn rows_dragged(&mut self, d: &rune::Drag, tx: &mut Tx) {
        match d.phase {
            Phase::Down => self.rows_pressed(d.x, d.y),
            Phase::Move => {
                tx.instant();
                self.rows_moved(d.x);
            }
            Phase::Up => self.rows_released(d.cancelled || d.escaped),
        }
    }

    pub fn rows_pressed(&mut self, x: f32, y: f32) {
        let (rows, active) = self.rows();
        let view = self.session.strip.view;
        match ws_grid::press(&rows, room(), active, view, f64::from(x), f64::from(y)) {
            Press::Nothing => self.rows_held = None,
            Press::Workspace(index) => self.ask_rows(Request::Workspace(index)),
            Press::Track(jump) => self.ask_rows(Request::Scroll(jump)),
            Press::Thumb(thumb) => {
                self.rows_held = Some(thumb);
                self.ask_rows(Request::Scroll(StripScroll::Grab));
            }
        }
    }

    pub fn rows_moved(&mut self, x: f32) {
        if let Some(thumb) = self.rows_held {
            self.ask_rows(Request::Scroll(thumb.to(f64::from(x))));
        }
    }

    pub fn rows_released(&mut self, cancelled: bool) {
        if self.rows_held.take().is_some() {
            let end = match cancelled {
                true => StripScroll::Cancel,
                false => StripScroll::Release,
            };
            self.ask_rows(Request::Scroll(end));
        }
    }

    fn rows_key(&mut self, key: &KeyEvent) -> bool {
        let named = match key.key {
            Key::Left => ws_grid::Key::Left,
            Key::Right => ws_grid::Key::Right,
            Key::Home => ws_grid::Key::Home,
            Key::End => ws_grid::Key::End,
            _ => return false,
        };
        match ws_grid::key(named, self.session.strip.view) {
            Some(request) => {
                self.ask_rows(request);
                true
            }
            None => false,
        }
    }
}

fn track(index: usize, width: f32, height: f32, y: f32) -> El {
    el().key(format!("row-{index}"))
        .absolute(0.0, y)
        .size(width, height)
        .radius(height / 2.0)
        .fill(Color::WHITE)
        .opacity(TRACK)
}

fn thumb(
    index: usize,
    (x, width): (f32, f32),
    height: f32,
    y: f32,
    open: f32,
    motion: Curve,
) -> El {
    el().key(format!("thumb-{index}"))
        .absolute(x, y)
        .size(width, height)
        .radius(height / 2.0)
        .fill(Color::WHITE)
        .opacity(open)
        .opacity_motion(motion)
}

pub fn view(p: &Panel, at: f32, motion: Curve) -> El {
    let s: &Session = &p.session;
    let (rows, active) = p.rows();
    let view = s.strip.view;
    let name = ws_grid::text(active, s.workspaces.len(), view);
    let (column, columns) = ws_grid::column_value(view).unwrap_or((1, 1));
    let height = rows.height as f32;
    let top = ((room() - rows.total_height()) / 2.0) as f32;
    let (thumb_x, thumb_w) = view
        .and_then(|v| crate::strip_view::shown(Some(v)))
        .map_or((0.0, ws_grid::WIDTH), ws_grid::thumb);
    let width = ws_grid::WIDTH as f32;
    let children = (rows.first..rows.first + rows.count).flat_map(|i| {
        let y = top + rows.top(i) as f32;
        let open = (1.0 - (i as f32 - at).abs()).clamp(0.0, 1.0);
        [
            track(i, width, height, y),
            thumb(i, (thumb_x as f32, thumb_w as f32), height, y, open, motion),
        ]
    });
    el().key(KEY)
        .role("slider")
        .label(name)
        .a11y_value(format!("column {column} of {columns}"))
        .range_value(f64::from(column), 1.0, f64::from(columns))
        .focusable(true)
        .dir(Direction::Ltr)
        .size(width, panel_height() - BAR_PADDING)
        .shrink_by(0.0)
        .mr(AFTER)
        .on_drag(|p: &mut Panel, d: &mut rune::Drag, tx: &mut Tx| p.rows_dragged(d, tx))
        .on_key(|p: &mut Panel, key: &KeyEvent, _: &mut Tx| p.rows_key(key))
        .children(children)
}

#[cfg(test)]
mod tests {
    use tuna_shell_control::StripView;
    use tuna_shell_control::features::strip_scroll::StripScroll as S;

    use super::*;
    use crate::direction;
    use crate::session::Session;
    use crate::strip::Strip;
    use crate::tests::{Surface, session};

    const VIEW: StripView = StripView {
        columns: 4,
        focused: Some(1),
        start: 250,
        end: 750,
    };

    fn bar(view: StripView) -> Surface<Panel> {
        let session = Session {
            strip: Strip {
                view: Some(view),
                stacked: true,
                ..Strip::default()
            },
            workspaces: vec![1, 2, 3],
            ..session()
        };
        let make = |session, cmds| {
            let mut panel = Panel::new(cmds);
            panel.session = session;
            panel
        };
        Surface::new(make, crate::panel::view, (1280.0, 32.0), session)
    }

    fn at(ui: &Surface<Panel>, key: &str) -> [f32; 4] {
        let found = ui
            .runtime
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key));
        found.unwrap_or_else(|| panic!("there is no {key}")).rect
    }

    fn act(ui: &mut Surface<Panel>, f: impl FnOnce(&mut Panel)) -> Vec<Cmd> {
        ui.runtime.update(|p, _| f(p));
        ui.commands()
    }

    #[test]
    fn the_rows_say_the_workspace_and_the_column() {
        let ui = bar(VIEW);
        assert!(ui.read().contains("Workspace 1 of 3, column 2 of 4"));
        let (activities, rows) = (at(&ui, "activities"), at(&ui, KEY));
        assert!(activities[0] + activities[2] <= rows[0]);
        assert_eq!(rows[0], 25.0, "where the GTK shell draws them");
        assert_eq!(rows[2], ws_grid::WIDTH as f32);
        assert!(
            ui.runtime.find("strip").is_none(),
            "the separate bar is gone"
        );
    }

    #[test]
    fn the_part_in_view_is_drawn_on_the_same_side_in_every_language() {
        for rtl in [false, true] {
            direction::FORCED.set(Some(rtl));
            let ui = bar(StripView {
                start: 0,
                end: 250,
                ..VIEW
            });
            let (row, thumb) = (at(&ui, "row-0"), at(&ui, "thumb-0"));
            direction::FORCED.set(None);
            assert_eq!(thumb[0], row[0], "rtl {rtl}");
            assert_eq!(thumb[2], 10.0);
        }
    }

    #[test]
    fn dragging_the_thumb_scrolls_the_strip_and_letting_go_settles_it() {
        let mut ui = bar(VIEW);
        let y = 6.0;
        let rows = ws_grid::WIDTH as f32;
        assert_eq!(
            act(&mut ui, |p| p.rows_pressed(rows / 2.0, y)),
            [Cmd::StripScroll(S::Grab)]
        );
        assert_eq!(
            act(&mut ui, |p| p.rows_moved(rows / 2.0 + 4.0)),
            [Cmd::StripScroll(S::Drag { start: 350 })]
        );
        assert_eq!(
            act(&mut ui, |p| p.rows_released(false)),
            [Cmd::StripScroll(S::Release)]
        );
        assert_eq!(act(&mut ui, |p| p.rows_released(false)), []);
    }

    #[test]
    fn escape_during_a_drag_gives_the_view_back() {
        let mut ui = bar(VIEW);
        act(&mut ui, |p| p.rows_pressed(20.0, 6.0));
        assert_eq!(
            act(&mut ui, |p| p.rows_released(true)),
            [Cmd::StripScroll(S::Cancel)]
        );
    }

    #[test]
    fn a_press_on_the_track_jumps_and_one_on_another_row_switches_workspace() {
        let mut ui = bar(VIEW);
        assert_eq!(
            act(&mut ui, |p| p.rows_pressed(2.0, 6.0)),
            [Cmd::StripScroll(S::Jump { start: 0 })]
        );
        assert_eq!(
            act(&mut ui, |p| p.rows_pressed(10.0, 14.0)),
            [Cmd::FocusWorkspace(2)]
        );
    }

    #[test]
    fn keys_move_a_column_or_go_to_an_end() {
        let mut ui = bar(VIEW);
        let mut press = |key| {
            let event = KeyEvent {
                key,
                mods: Default::default(),
            };
            ui.runtime.update(|p, _| _ = p.rows_key(&event));
            ui.commands()
        };
        assert_eq!(press(Key::Right), [Cmd::Column(1)]);
        assert_eq!(press(Key::Left), [Cmd::Column(-1)]);
        assert_eq!(press(Key::Home), [Cmd::StripScroll(S::Jump { start: 0 })]);
        assert_eq!(press(Key::End), [Cmd::StripScroll(S::Jump { start: 500 })]);
    }
}
