//! An app that is started: its icon grows and fades over everything while the overview goes away.

use std::cell::OnceCell;
use std::sync::Arc;

use adw::shell::{self, LAUNCH, LAUNCH_SCALE};
use rune::*;

use crate::app_menu::Anchor;
use crate::grid;
use crate::launcher::Item;
use crate::motion::Leaving;
use crate::session::Session;
use crate::spot::Spot;

/// What grows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    /// A tile with its name, whose icon is this big.
    Tile(f32),
    /// An icon alone.
    Icon(f32),
}

struct Launch {
    session: Arc<Session>,
    app: String,
    what: What,
    on: Spot,
    /// Its picture on that monitor before it grows: x, y, width and height.
    from: [f32; 4],
}

/// The surface it is drawn on.
#[derive(Default)]
pub struct Zoom {
    launch: Option<Launch>,
    /// It has started to grow.
    gone: bool,
    leaving: Leaving,
}

thread_local! {
    static SURFACE: OnceCell<OverlayHandle<Zoom>> = const { OnceCell::new() };
}

/// Draws launches on this surface from now on. On the thread that draws.
pub fn start(surface: &OverlayHandle<Zoom>) {
    let own = surface.clone();
    surface.update(move |_: &mut Zoom, _| SURFACE.with(|s| _ = s.set(own)));
}

/// Whether opening an app starts it, rather than going to its window.
fn starts(s: &Session, app: &str, new: bool) -> bool {
    new || !s.windows.iter().any(|w| w.app.as_deref() == Some(app))
}

/// The element `key` of a surface at `origin` of a monitor was pressed to open an app, or a `new` window of it.
pub fn launch<S: 'static>(
    key: &str,
    (on, origin): (Spot, [f32; 2]),
    session: &Arc<Session>,
    (app, new): (&str, bool),
    what: What,
    tx: &mut Tx,
) {
    if session.look.still || !starts(session, app, new) {
        return;
    }
    let Some(surface) = SURFACE.with(|s| s.get().cloned()) else {
        return;
    };
    let (session, app) = (session.clone(), app.to_owned());
    tx.read_presented(key, move |_: &mut S, drawn, _| {
        let Some(([x, y, width, height], _)) = drawn else {
            return;
        };
        let launch = Launch {
            session,
            app,
            what,
            on,
            from: [origin[0] + x, origin[1] + y, width, height],
        };
        launch.start(&surface);
    });
}

/// A row of its menu, which is at this icon, opens another window of an app or starts it.
pub fn from_menu(session: &Arc<Session>, app: &str, at: &Anchor) {
    let Some(surface) = SURFACE.with(|s| s.get().cloned()) else {
        return;
    };
    if !session.look.still {
        let launch = Launch {
            session: session.clone(),
            app: app.to_owned(),
            what: at.what,
            on: at.on.clone(),
            from: at.icon,
        };
        launch.start(&surface);
    }
}

impl Launch {
    fn start(self, surface: &OverlayHandle<Zoom>) {
        let [x, y, width, height] = covered(self.from, self.on.size);
        surface.set_display(self.on.target.clone());
        surface.resize((width, height));
        surface.set_placement(Some(OverlayPlacement::Rect {
            x,
            y,
            width,
            height,
        }));
        surface.update(move |z: &mut Zoom, tx| {
            (z.launch, z.gone) = (Some(self), false);
            z.leaving.stop();
            tx.instant();
        });
        surface.show();
        // It grows from what has been seen.
        surface.after_presented(|z: &mut Zoom, _, tx| {
            z.gone = true;
            tx.animated();
            z.leaving.start(shell::time(LAUNCH), tx);
        });
    }
}

/// How far the middle goes, so that all of it stays on the screen.
fn moves([x, y, width, height]: [f32; 4], screen: (f32, f32)) -> [f32; 2] {
    let inside = |at: f32, size: f32, room: f32| {
        let grown = size * LAUNCH_SCALE;
        let start = at + (size - grown) / 2.0;
        start.clamp(0.0, (room - grown).max(0.0)) - start
    };
    [inside(x, width, screen.0), inside(y, height, screen.1)]
}

/// Where it is drawn from its start to its end.
fn covered(from: [f32; 4], screen: (f32, f32)) -> [f32; 4] {
    let [x, y, width, height] = from;
    let [right, down] = moves(from, screen);
    let (grown_w, grown_h) = (width * LAUNCH_SCALE, height * LAUNCH_SCALE);
    let left = (x + right - (grown_w - width) / 2.0).min(x).floor();
    let top = (y + down - (grown_h - height) / 2.0).min(y).floor();
    let end_x = (x + right + (grown_w + width) / 2.0).max(x + width).ceil();
    let end_y = (y + down + (grown_h + height) / 2.0).max(y + height).ceil();
    [left, top, end_x - left, end_y - top]
}

pub fn poll(z: &mut Zoom, _: f64, tx: &mut Tx) -> bool {
    if z.leaving.done(tx) {
        z.launch = None;
        SURFACE.with(|s| s.get().into_iter().for_each(OverlayHandle::hide));
        return true;
    }
    false
}

pub fn view(z: &Zoom, _: &mut Cx<Zoom>) -> El {
    let page = el().w_full().h_full().a11y_hidden();
    let Some(l) = &z.launch else { return page };
    let [x, y, width, height] = l.from;
    let [left, top, ..] = covered(l.from, l.on.size);
    let s = &*l.session;
    let picture = match l.what {
        What::Tile(icon) => grid::tile(s, &Item::App(l.app.clone()), icon),
        What::Icon(icon) => shell::app_icon(s.icon(s.app(&l.app)), icon),
    };
    let picture = col()
        .key("launch")
        .absolute(x - left, y - top)
        .size(width, height)
        .items_center()
        .justify_center()
        .child(picture);
    page.child(shell::launching(picture, moves(l.from, l.on.size), z.gone))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (f32, f32) = (1280.0, 800.0);

    #[test]
    fn it_stays_on_the_screen() {
        assert_eq!(moves([600.0, 300.0, 100.0, 100.0], SCREEN), [0.0, 0.0]);
        // The dash is at the bottom.
        let icon = [600.0, 720.0, 64.0, 64.0];
        assert_eq!(moves(icon, SCREEN), [0.0, 800.0 - (720.0 + 128.0)]);
        assert_eq!(covered(icon, SCREEN), [536.0, 608.0, 192.0, 192.0]);
        let corner = [0.0, 0.0, 10.0, 10.0];
        assert_eq!(covered(corner, SCREEN), [0.0, 0.0, 30.0, 30.0]);
    }

    #[test]
    fn only_what_starts_grows() {
        let s = crate::tests::session();
        let open = s
            .windows
            .iter()
            .find_map(|w| w.app.clone())
            .expect("one is open");
        assert!(!starts(&s, &open, false));
        assert!(starts(&s, &open, true) && starts(&s, "none", false));
    }

    #[test]
    fn it_grows_and_fades_for_a_quarter_of_a_second() {
        let session = Arc::new(Session {
            screen: SCREEN,
            ..crate::tests::session()
        });
        let zoom = Zoom {
            launch: Some(Launch {
                session,
                app: "calc".into(),
                what: What::Icon(64.0),
                on: Spot::primary(SCREEN),
                from: [600.0, 300.0, 64.0, 64.0],
            }),
            ..Zoom::default()
        };
        let mut rt = Runtime::new(zoom, view, (192.0, 192.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let look = |rt: &Runtime<Zoom>| {
            let mut all = rt.elements().into_iter();
            let part = all.find(|e| e.key.as_deref() == Some("launch"));
            part.map(|e| (e.scale, e.opacity)).expect("it is there")
        };
        assert_eq!(look(&rt), (1.0, 1.0));
        rt.update(|z, tx| {
            z.gone = true;
            tx.animated();
        });
        rt.frame(0.0);
        assert!(rt.frame(0.125), "it doesn't move");
        // Ease-out-quad is at 75% in the middle.
        let (scale, opacity) = look(&rt);
        assert!((2.35..2.65).contains(&scale), "{scale}");
        assert!((0.18..0.32).contains(&opacity), "{opacity}");
        rt.frame(0.13);
        assert!(!rt.frame(0.02), "it is drawn after its end");
        assert_eq!(look(&rt), (LAUNCH_SCALE, 0.0));
    }
}
