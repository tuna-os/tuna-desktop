//! What Runa draws at each time of GNOME 51.2's captures of the app grid's slide and the search
//! fades (tests/gnome-reference/overview-transitions-reference.json), of the dash under a dragged
//! window and of the title and close button of a hovered one.

use adw::shell::GridWay;
use rune::edit::{Key, KeyEvent};
use rune::{ElementInfo, Runtime};
use serde_json::Value;
use tuna_shell_control::{PreviewInfo, preview_hover_growth};

use super::launcher::{dash, grid};
use super::*;
use crate::grid::{self as app_grid, Grid};

const CAPTURE: &str =
    include_str!("../../../tests/gnome-reference/overview-transitions-reference.json");

/// One direction of the capture, and its times in seconds.
fn gnome(name: &str) -> (Value, Vec<f64>) {
    let capture: Value = serde_json::from_str(CAPTURE).unwrap();
    let all = capture["directions"].as_array().unwrap().iter();
    let found = all.clone().find(|d| d["name"] == name).unwrap().clone();
    let times = found["t_ms"].as_array().unwrap().iter();
    let times = times.map(|t| t.as_f64().unwrap() / 1000.0).collect();
    (found, times)
}

/// What is drawn under `key`, also on its way out.
fn part<T>(runtime: &Runtime<T>, key: &str) -> Option<ElementInfo> {
    runtime.elements().into_iter().find(|e| {
        e.key
            .as_deref()
            .is_some_and(|k| k.rsplit('/').next() == Some(key))
    })
}

/// Goes on from `from` to `to` seconds after a change, a millisecond a frame.
fn go<T>(runtime: &mut Runtime<T>, from: f64, to: f64) {
    let frames = ((to - from) * 1000.0).round() as u32;
    for _ in 0..frames {
        runtime.frame(0.001);
    }
}

/// An opacity in GNOME's bytes; what isn't there is not seen.
fn byte(part: Option<ElementInfo>) -> f64 {
    part.map_or(0.0, |p| (f64::from(p.opacity) * 255.0).floor())
}

fn near(ours: f64, theirs: &Value, within: f64, what: &str) {
    let theirs = theirs.as_f64().unwrap();
    assert!(
        (ours - theirs).abs() <= within,
        "{what}: {ours}, GNOME {theirs}"
    );
}

/// The app grid, at rest in its place or out of it, set on its way to the other.
fn moving_grid(to_shown: bool, way: GridWay) -> Surface<Grid> {
    let mut s = session();
    s.screen = (1280.0, 800.0);
    let mut grid = grid(s);
    grid.runtime.update(|g: &mut Grid, tx| {
        g.shown = !to_shown;
        tx.instant();
    });
    grid.settle();
    grid.runtime.update(|g: &mut Grid, tx| {
        g.moves(to_shown, way, tx.clock());
        g.shown = to_shown;
        tx.animated();
    });
    grid.runtime.frame(0.0);
    grid
}

#[test]
fn the_app_grid_slides_as_in_the_gnome_51_capture() {
    for (name, shows) in [("app-grid-show", true), ("app-grid-hide", false)] {
        let (gnome, times) = gnome(name);
        let mut grid = moving_grid(shows, GridWay::Apps);
        let top = f64::from(app_grid::top((1280.0, 800.0)));
        // GNOME's place and the way to it from below the screen.
        let (rest, below) = (232.0, 800.0);
        assert_eq!(top, rest);
        let mut at = 0.0;
        for (i, &t) in times.iter().enumerate() {
            go(&mut grid.runtime, at, t);
            at = t;
            // A hidden actor has no rectangle: the show's first sample.
            let Some(theirs) = gnome["app_display"]["rect"][i][1].as_f64() else {
                continue;
            };
            let pages = part(&grid.runtime, "pages").expect("the grid");
            let y = top + f64::from(pages.rect[1]);
            let what = format!("{name} at {t} s");
            near(y, &theirs.into(), 2.0, &what);
            let travel = |y: f64| (y - rest) / (below - rest);
            near(travel(y), &travel(theirs).into(), 0.004, &what);
            let opacity = byte(Some(pages));
            near(opacity, &gnome["app_display"]["opacity"][i], 1.0, &what);
        }
    }
}

#[test]
fn the_app_grid_makes_way_for_a_search_as_in_the_gnome_51_capture() {
    // GNOME's was taken from the window picker, where its grid is below the screen. Runa's is only
    // seen to fade from its place.
    let (gnome, times) = gnome("search-show");
    let mut grid = moving_grid(false, GridWay::Search);
    let mut at = 0.0;
    for (i, &t) in times.iter().enumerate() {
        go(&mut grid.runtime, at, t);
        at = t;
        let what = format!("app grid at {t} s");
        let ours = byte(part(&grid.runtime, "pages"));
        near(ours, &gnome["app_display"]["opacity"][i], 1.0, &what);
    }
}

#[test]
fn search_results_fade_as_in_the_gnome_51_capture() {
    let mut search = search();
    for name in ["search-show", "search-clear"] {
        let (gnome, times) = gnome(name);
        let key = match name {
            "search-show" => Key::Text("c".into()),
            _ => Key::Escape,
        };
        search.runtime.key(pressed(key));
        search.runtime.frame(0.0);
        let mut at = 0.0;
        for (i, &t) in times.iter().enumerate() {
            go(&mut search.runtime, at, t);
            at = t;
            let what = format!("{name} at {t} s");
            let ours = byte(part(&search.runtime, "found"));
            near(ours, &gnome["search_results"]["opacity"][i], 1.0, &what);
        }
        search.settle();
    }
}

/// The times of the dash's and the hover's captures, in seconds.
const DASH_TIMES: [f64; 8] = [0.0, 0.05, 0.1, 0.125, 0.15, 0.2, 0.25, 0.3];
const HOVER_TIMES: [f64; 6] = [0.0, 0.05, 0.1, 0.15, 0.2, 0.25];

#[test]
fn the_dash_dims_under_a_dragged_window_as_in_the_gnome_51_capture() {
    // `DIM` and `RESTORE` of `the_window_drag_dash_fade_matches_the_gnome_51_capture` in
    // crates/shell-gtk/src/dash_motion.rs: GNOME 51.2, run 51813661867.
    let dim = [255.0, 173.0, 133.0, 128.0, 128.0, 128.0, 128.0, 128.0];
    let restore = [128.0, 148.0, 209.0, 255.0, 255.0, 255.0, 255.0, 255.0];
    let mut dash = dash(session());
    dash.settle();
    for (dragging, theirs) in [(true, dim), (false, restore)] {
        let mut next = (*dash.runtime.state.session).clone();
        next.dragging = dragging;
        // As the surfaces do it for the overview's dash.
        dash.runtime.update(|d: &mut Dash, tx| {
            d.set(Arc::new(next), tx);
        });
        dash.runtime.frame(0.0);
        let mut at = 0.0;
        for (t, theirs) in DASH_TIMES.into_iter().zip(theirs) {
            go(&mut dash.runtime, at, t);
            at = t;
            // Something in the dash: it has the dash's opacity.
            let ours = byte(part(&dash.runtime, "show-apps"));
            let what = format!("dragging {dragging} at {t} s");
            near(ours, &theirs.into(), 1.0, &what);
        }
        dash.settle();
    }
}

/// GNOME 51.2's title and close button of one preview, going onto it or off it.
struct Hover {
    name: &'static str,
    /// The preview at rest.
    size: (i32, i32),
    /// Where the title's and the close button's rectangles are at [`HOVER_TIMES`], pointer onto
    /// the preview. Off it, GNOME's are `off`.
    on: [[[i32; 2]; 6]; 2],
    off: [[[i32; 2]; 6]; 2],
}

/// The rectangles of `the_hover_chrome_travel_matches_the_rectangles_gnome_51_drew` in
/// crates/shell-gtk/src/preview_chrome.rs: runs 51723243515 (landscape), 51956783548 (portrait)
/// and 51979835509 (square). Each is the title's, then the close button's.
const HOVERS: [Hover; 3] = [
    Hover {
        name: "landscape",
        size: (608, 456),
        on: [
            [
                [537, 637],
                [537, 638],
                [537, 639],
                [537, 640],
                [537, 640],
                [537, 640],
            ],
            [
                [923, 135],
                [925, 134],
                [926, 133],
                [927, 132],
                [928, 132],
                [928, 132],
            ],
        ],
        off: [
            [
                [537, 640],
                [537, 639],
                [537, 637],
                [537, 637],
                [537, 637],
                [537, 637],
            ],
            [
                [928, 132],
                [925, 133],
                [924, 135],
                [923, 135],
                [923, 135],
                [923, 135],
            ],
        ],
    },
    Hover {
        name: "portrait",
        size: (342, 532),
        on: [
            [
                [537, 675],
                [537, 677],
                [537, 678],
                [537, 679],
                [537, 680],
                [537, 680],
            ],
            [
                [790, 97],
                [791, 95],
                [792, 94],
                [793, 93],
                [793, 92],
                [793, 92],
            ],
        ],
        off: [
            [
                [537, 680],
                [537, 677],
                [537, 676],
                [537, 675],
                [537, 675],
                [537, 675],
            ],
            [
                [793, 92],
                [791, 95],
                [790, 96],
                [790, 97],
                [790, 97],
                [790, 97],
            ],
        ],
    },
    Hover {
        name: "square",
        size: (456, 456),
        on: [
            [
                [537, 637],
                [537, 639],
                [537, 640],
                [537, 641],
                [537, 641],
                [537, 641],
            ],
            [
                [847, 135],
                [849, 133],
                [850, 132],
                [851, 131],
                [851, 131],
                [851, 131],
            ],
        ],
        off: [
            [
                [537, 641],
                [537, 639],
                [537, 638],
                [537, 637],
                [537, 637],
                [537, 637],
            ],
            [
                [851, 131],
                [849, 133],
                [848, 134],
                [847, 135],
                [847, 135],
                [847, 135],
            ],
        ],
    },
];

/// The session with one window's preview, resting at `size` or grown under the pointer.
fn previewing((w, h): (i32, i32), hovered: bool) -> Session {
    let (gx, gy) = match hovered {
        true => preview_hover_growth(w, h, 1.0),
        false => (0, 0),
    };
    let preview = PreviewInfo {
        window: 1,
        x: 300 - gx,
        y: 100 - gy,
        width: w + 2 * gx,
        height: h + 2 * gy,
    };
    Session {
        previews: vec![preview],
        hovered: hovered.then_some(1),
        ..session()
    }
}

#[test]
fn a_hovered_previews_title_and_close_button_move_as_in_the_gnome_51_capture() {
    // `the_hover_overlay_matches_the_gnome_51_capture` in preview_chrome.rs, run 51723243515.
    let enter = [0.0, 111.0, 191.0, 239.0, 255.0, 255.0];
    let leave = [255.0, 143.0, 63.0, 15.0, 0.0, 0.0];
    for hover in HOVERS {
        let make = |session, cmds| Previews {
            session,
            cmds,
            keys: Keys::default(),
            focused: None,
        };
        let session = previewing(hover.size, false);
        let mut chrome = Surface::new(make, overview::previews, (1280.0, 800.0), session);
        chrome.settle();
        let place = |chrome: &Surface<Previews>, key| {
            let rect = part(&chrome.runtime, key).expect("it is there").rect;
            [f64::from(rect[0]), f64::from(rect[1])]
        };
        let keys = ["caption-1", "close-1"];
        let rest = keys.map(|key| place(&chrome, key));
        for (hovered, theirs, opacity) in [(true, hover.on, enter), (false, hover.off, leave)] {
            let next = Arc::new(previewing(hover.size, hovered));
            // As the surfaces do it when the pointer comes or goes.
            chrome.runtime.update(|p: &mut Previews, tx| {
                tx.animated();
                p.session = next;
            });
            chrome.runtime.frame(0.0);
            let mut at = 0.0;
            for (i, t) in HOVER_TIMES.into_iter().enumerate() {
                go(&mut chrome.runtime, at, t);
                at = t;
                for (part_of, key) in keys.into_iter().enumerate() {
                    let what = format!("{} {key}, hovered {hovered} at {t} s", hover.name);
                    let ours = byte(part(&chrome.runtime, key));
                    near(ours, &opacity[i].into(), 1.0, &what);
                    let ours = place(&chrome, key);
                    // GNOME's place at rest: going on it starts there, going off ends there.
                    let resting = hover.on[part_of][0];
                    for axis in 0..2 {
                        let travel = ours[axis] - rest[part_of][axis];
                        let gnome = theirs[part_of][i][axis] - resting[axis];
                        near(travel, &gnome.into(), 1.0, &what);
                    }
                }
            }
            chrome.settle();
        }
    }
}

fn pressed(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: Default::default(),
    }
}
