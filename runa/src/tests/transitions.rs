//! What Runa draws at each time of GNOME 51.2's captures of the app grid's slide and the search
//! fades (tests/gnome-reference/overview-transitions-reference.json), of the dash under a dragged
//! window and of the title and close button of a hovered one; and of the dash's items, their names
//! and the room for a dragged app (overview-dash-reference.json).

use adw::shell::GridWay;
use rune::edit::{Key, KeyEvent};
use rune::{ElementInfo, Env, Runtime, ScreenEdge};
use serde_json::Value;
use tuna_shell_control::{PreviewInfo, preview_hover_growth};

use super::launcher::{dash, grid};
use super::*;
use crate::dash::Named;
use crate::dash_name;
use crate::dock::{Prefs, View};
use crate::drag::Target;
use crate::grid::{self as app_grid, Grid};
use crate::overview::{self, Dash, Search};
use crate::panel::{self, Panel};
use crate::spot::Spot;

const CAPTURE: &str =
    include_str!("../../../tests/gnome-reference/overview-transitions-reference.json");

const DASH_CAPTURE: &str =
    include_str!("../../../tests/gnome-reference/overview-dash-reference.json");

/// One direction of a capture, and its times in seconds.
fn gnome(name: &str) -> (Value, Vec<f64>) {
    let capture = match name.starts_with("dash-") || name.starts_with("label-") {
        true => DASH_CAPTURE,
        false => CAPTURE,
    };
    let capture: Value = serde_json::from_str(capture).unwrap();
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

/// The release in GNOME 51.2's `app-grid-swipe-return`, sampled by the capture from main after
/// #4053 (run 53102721115, 1280x800, image
/// 71201c39af68fb8658efe5d9ed0f2105fe280a529285ade7b156c49a06d1b546, artifact
/// `gnome51-overview-transitions`, not committed): ms since the fingers let go, and the y of
/// `app_display`. Its opacity is 255 at each, the entry is [455, 44, 370, 37] and the dash
/// [0, 688, 1280, 112], both at 255.
const RELEASED: [(u32, f64); 9] = [
    (0, 572.8008),
    (50, 647.793),
    (100, 704.1484),
    (150, 744.5312),
    (200, 771.6016),
    (250, 788.0195),
    (300, 796.4492),
    (350, 799.5547),
    (400, 800.0),
];

/// GNOME 51.2's `app-grid-swipe-return` (run 52026252748, 1280x800): its `app_display` at the two
/// holds, and at each sampled time of the release ([`RELEASED`]).
#[test]
fn a_held_app_grid_swipe_and_release_draw_as_in_the_gnome_51_capture() {
    let mut s = session();
    s.screen = (1280.0, 800.0);
    let mut grid = grid(s);
    grid.runtime.update(|g: &mut Grid, tx| {
        g.shown = false;
        tx.instant();
    });
    grid.settle();
    // GNOME's place in the app grid and the way to it from below the screen.
    let (rest, below) = (232.0, 800.0);
    let top = f64::from(app_grid::top((1280.0, 800.0)));
    assert_eq!(top, rest);
    let check = |runtime: &Runtime<Grid>, theirs: f64, what: &str| {
        let pages = part(runtime, "pages").expect("the grid");
        let y = top + f64::from(pages.rect[1]);
        near(y, &theirs.into(), 2.0, what);
        let travel = |y: f64| (y - rest) / (below - rest);
        near(travel(y), &travel(theirs).into(), 0.004, what);
        near(byte(Some(pages)), &255.into(), 1.0, what);
    };
    // Held at state 1.2, then 1.4.
    for (part, theirs) in [(0.2, 686.3984), (0.4, 572.8008)] {
        grid.runtime.update(move |g: &mut Grid, tx| {
            g.pull = Some((part, 0.0));
            tx.instant();
        });
        grid.runtime.frame(0.0);
        check(&grid.runtime, theirs, &format!("held at part {part}"));
    }
    // Let go, back to the window picker.
    grid.runtime.update(|g: &mut Grid, tx| {
        g.pull = Some((0.0, 0.4));
        tx.animated();
    });
    grid.runtime.frame(0.0);
    let mut at = 0.0;
    for (ms, theirs) in RELEASED {
        let t = f64::from(ms) / 1000.0;
        go(&mut grid.runtime, at, t);
        at = t;
        check(&grid.runtime, theirs, &format!("released, at {t} s"));
    }
}

/// Each thing a surface draws: its key, its rectangle and its opacity.
fn drawn<T>(runtime: &Runtime<T>) -> Vec<(Option<String>, [f32; 4], f32)> {
    let all = runtime.elements().into_iter();
    all.map(|e| (e.key, e.rect, e.opacity)).collect()
}

/// The search entry and the dash through the same swipe as
/// `a_held_app_grid_swipe_and_release_draw_as_in_the_gnome_51_capture`, in the GNOME 51.2 capture
/// of them (run 52968978065, 1280x800). At states 1.2 and 1.4 and once back at 1 GNOME's
/// `search_entry` is [455, 44, 370, 37] and its `dash` [0, 688, 1280, 112], both at opacity 255:
/// neither moves or fades. The same holds at each sampled time of the release ([`RELEASED`]).
///
/// GNOME's dash actor is as wide as the monitor and Runa's surface as wide as its items, so only
/// its top is compared as it is, and the rest as no movement from the window picker.
#[test]
fn the_entry_and_dash_stay_put_through_an_app_grid_swipe_as_in_the_gnome_51_capture() {
    let mut s = session();
    s.screen = (1280.0, 800.0);
    let mut search = super::search_in(s.clone());
    let mut dash = dash(s.clone());
    let picker = (drawn(&search.runtime), drawn(&dash.runtime));

    // The entry: the search surface is centred under the top bar.
    let left = (1280.0 - overview::search_size(&s).0) / 2.0;
    let entry = picker.0.iter().find(|e| e.1[2] == 370.0);
    let &(_, [x, y, width, height], opacity) = entry.expect("the entry");
    let (x, y) = (left + x, panel::panel_height() + y);
    for (ours, theirs) in [(x, 455.0), (y, 44.0), (width, 370.0), (height, 37.0)] {
        near(ours.into(), &theirs.into(), 1.0, "the entry");
    }
    assert_eq!((opacity * 255.0).floor(), 255.0);
    let layout = crate::dash::layout(&s, false);
    let top = layout.at[1] + layout.bar[1];
    near(top.into(), &688.into(), 1.0, "the dash's top");
    for key in ["dash-calc", "show-apps"] {
        near(byte(part(&dash.runtime, key)), &255.into(), 0.0, key);
    }

    // Held at 1.2 and 1.4, then let go back to the window picker over 400 ms.
    let held = [(1.2, None, 0.0), (1.4, None, 0.0)];
    let released = RELEASED.map(|(ms, _)| (1.0, Some(0.4), f64::from(ms) / 1000.0));
    let mut at = 0.0;
    for (state, settle, t) in held.into_iter().chain(released) {
        // The release's first frame starts its clock; the others go on from it.
        if settle.is_none() || t == 0.0 {
            s.swipe.overview = Some((state, settle));
            let next = Arc::new(s.clone());
            search.runtime.update(|v: &mut Search, tx| {
                v.set(next.clone());
                // What the fingers hold is drawn at once.
                match settle {
                    Some(_) => tx.animated(),
                    None => tx.instant(),
                }
            });
            dash.runtime.update(|d: &mut Dash, tx| {
                d.session = next;
                match settle {
                    Some(_) => tx.animated(),
                    None => tx.instant(),
                }
            });
            search.runtime.frame(0.0);
            dash.runtime.frame(0.0);
        }
        go(&mut search.runtime, at, t);
        go(&mut dash.runtime, at, t);
        at = t;
        let what = format!("state {state}, {t} s");
        assert_eq!(drawn(&search.runtime), picker.0, "the search, {what}");
        assert_eq!(drawn(&dash.runtime), picker.1, "the dash, {what}");
        assert_eq!(crate::dash::layout(&s, false), layout, "{what}");
    }
}

/// GNOME's entry of the capture above is 37 px high. What a search finds under it starts 70 px
/// down the surface, and large text makes the entry taller rather than being cut off.
#[test]
fn the_search_entry_is_as_high_as_gnome_s_typed_and_grows_with_the_text() {
    let height = |search: &Surface<Search>| {
        let all = search.runtime.elements();
        let entry = all.iter().find(|e| e.rect[2] == 370.0);
        entry.expect("the entry").rect[3]
    };
    let typed = || {
        let mut search = super::search();
        search.press(Key::Text("c".into()));
        search.settle();
        search
    };
    let search = typed();
    near(height(&search).into(), &37.into(), 1.0, "typed in");
    let found = search.drawn("app-calc").expect("what was found");
    near(found[1].into(), &70.into(), 1.0, "what was found");

    adw::shell::set_look(adw::shell::Look {
        text_scale: 2.0,
        ..Default::default()
    });
    let large = (height(&super::search()), height(&typed()));
    let line = adw::shell::body().line_height;
    adw::shell::set_look(Default::default());
    for ours in [large.0, large.1] {
        assert!(ours > 38.0 && ours >= line, "{ours} for a line of {line}");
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

/// GNOME 51.2's `search-show-app-grid` and `search-clear-app-grid` (run 52004968303, 1280x800),
/// every 50 ms: the app grid's opacity as a search starts over Show Apps and as it is cleared.
/// The committed capture doesn't hold these two directions.
///
/// The results go the same two series the other way round. Runa's search surface draws them the
/// same over Show Apps as over the window picker, so
/// `search_results_fade_as_in_the_gnome_51_capture` holds them for both.
#[test]
fn the_app_grid_comes_back_from_a_search_as_in_the_gnome_51_capture() {
    let out = [255.0, 163.0, 91.0, 40.0, 10.0, 0.0];
    let back = [0.0, 91.0, 163.0, 214.0, 244.0, 255.0];
    let top = f64::from(app_grid::top((1280.0, 800.0)));
    let mut grid = moving_grid(false, GridWay::Search);
    for (name, shows, theirs) in [
        ("search-show-app-grid", false, out),
        ("search-clear-app-grid", true, back),
    ] {
        // The grid went in the first direction: once it is at rest, it is brought back.
        if shows {
            grid.settle();
            grid.runtime.update(|g: &mut Grid, tx| {
                g.moves(true, GridWay::Search, tx.clock());
                g.shown = true;
                tx.animated();
            });
            grid.runtime.frame(0.0);
        }
        let mut at = 0.0;
        for (i, theirs) in theirs.into_iter().enumerate() {
            let t = i as f64 * 0.05;
            go(&mut grid.runtime, at, t);
            at = t;
            let what = format!("{name} at {t} s");
            let pages = part(&grid.runtime, "pages").expect("the grid");
            near(
                top + f64::from(pages.rect[1]),
                &232.into(),
                2.0,
                &format!("{what}: y"),
            );
            near(
                byte(Some(pages)),
                &theirs.into(),
                1.0,
                &format!("{what}: opacity"),
            );
        }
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

/// The overview's dash with these favorites.
fn pinned(apps: &[&str]) -> Session {
    Session {
        favorites: apps.iter().map(|a| a.to_string()).collect(),
        ..session()
    }
}

#[test]
fn an_item_comes_into_the_dash_and_leaves_it_as_in_the_gnome_51_capture() {
    let (with, without) = (pinned(&["calc", "editor"]), pinned(&["editor"]));
    for (name, from, to) in [
        ("dash-add", &without, &with),
        ("dash-remove", &with, &without),
    ] {
        let (gnome, times) = gnome(name);
        let mut dash = dash(from.clone());
        // It has been filled once: what comes after that moves.
        let first = Arc::new(from.clone());
        dash.runtime.update(|d: &mut Dash, tx| {
            d.set(first, tx);
        });
        dash.settle();
        let next = Arc::new(to.clone());
        dash.runtime.update(|d: &mut Dash, tx| {
            d.set(next, tx);
        });
        dash.runtime.frame(0.0);
        dash.runtime.update(|d: &mut Dash, tx| d.places.come(tx));
        dash.runtime.frame(0.0);
        let mut at = 0.0;
        for (i, &t) in times.iter().enumerate() {
            go(&mut dash.runtime, at, t);
            at = t;
            let what = format!("{name} at {t} s");
            let item = &gnome["item"];
            let drawn = part(&dash.runtime, "dash-calc").expect("the item");
            let opacity = byte(Some(drawn));
            near(
                opacity,
                &item["opacity"][i],
                1.0,
                &format!("{what}: opacity"),
            );
            // GNOME draws the item's room scaled, and that room is as wide as the scale: an item
            // of 64 px icons is 80 px wide at rest.
            let scale = item["scale_x"][i].as_f64().unwrap();
            let room = f64::from(part(&dash.runtime, "place-of-calc").unwrap().rect[2]);
            near(room, &(80.0 * scale).into(), 1.0, &format!("{what}: room"));
            // What is in the room is scaled by the same: 76 px wide at rest. GNOME's rectangle is
            // narrower, as it lays the item out in the scaled room before it scales it, which
            // only the icon shows (`dash_place_icon`).
            let width = f64::from(part(&dash.runtime, "dash-calc").unwrap().rect[2]);
            near(
                width,
                &(76.0 * scale).into(),
                1.0,
                &format!("{what}: scale"),
            );
        }
    }
}

#[test]
fn a_name_fades_in_and_out_as_in_the_gnome_51_capture() {
    let mut card = Runtime::new(
        dash_name::Card::default(),
        dash_name::view,
        (400.0, 33.0),
        Env::new(true, 1.0),
    );
    card.frame(0.0);
    for (name, shows) in [("label-show", true), ("label-hide", false)] {
        let (gnome, times) = gnome(name);
        let named = shows.then(|| Named {
            name: "Files".into(),
            on: Default::default(),
            at: [600.0, 700.0],
            edge: ScreenEdge::Bottom,
        });
        card.update(|c: &mut dash_name::Card, tx| c.set(named, tx));
        card.frame(0.0);
        let mut at = 0.0;
        for (i, &t) in times.iter().enumerate() {
            go(&mut card, at, t);
            at = t;
            let ours = byte(part(&card, "name"));
            near(
                ours,
                &gnome["label"]["opacity"][i],
                1.0,
                &format!("{name} at {t} s"),
            );
        }
        for _ in 0..30 {
            card.frame(0.01);
        }
    }
}

/// How far apart Calculator and Text Editor are, which is around the first room.
fn gap(dash: &Surface<Dash>) -> f64 {
    let left = |key| f64::from(part(&dash.runtime, key).expect(key).rect[0]);
    left("place-of-editor") - left("place-of-calc")
}

/// An app is dragged there, or away.
fn aim(dash: &mut Surface<Dash>, over: Option<Target>) {
    dash.runtime.update(|d: &mut Dash, tx| d.aim(over, tx));
    dash.runtime.frame(0.0);
}

#[test]
fn the_dash_opens_and_closes_a_dragged_apps_room_as_in_the_gnome_51_capture() {
    // GNOME's placeholder's scale from `the_placeholder_matches_the_gnome_51_capture` in
    // crates/shell-gtk/src/dash_motion.rs: GNOME 51.2, run 51915584814. Its room is 64 px wide
    // at rest, for icons of 64 px.
    let times = [0.05, 0.1, 0.125, 0.15, 0.2];
    let shown = [0.4375, 0.75, 0.8594, 0.9375, 1.0];
    let hidden = [0.5625, 0.25, 0.1406, 0.0625, 0.0];
    let mut dash = dash(pinned(&["calc", "editor"]));
    dash.settle();
    let without = gap(&dash);
    for (over, theirs) in [(Some(Target::Dash(1)), shown), (None, hidden)] {
        let from = if over.is_some() { 0.0 } else { 64.0 };
        let shows = over.is_some();
        aim(&mut dash, over);
        assert!((gap(&dash) - without - from).abs() <= 1.0, "it jumps");
        let mut at = 0.0;
        for (t, scale) in times.into_iter().zip(theirs) {
            go(&mut dash.runtime, at, t);
            at = t;
            let ours = gap(&dash) - without;
            assert!(
                (ours - 64.0 * scale).abs() <= 1.0,
                "shown {shows} at {t} s: {ours}, GNOME {}",
                64.0 * scale
            );
        }
        dash.settle();
        let rest = if shows { 64.0 } else { 0.0 };
        assert!((gap(&dash) - without - rest).abs() <= 1.0, "it stays");
    }
}

#[test]
fn a_dragged_apps_room_moves_at_once_and_grows_again_from_where_it_is() {
    let mut dash = dash(pinned(&["calc", "editor"]));
    dash.settle();
    let without = gap(&dash);
    aim(&mut dash, Some(Target::Dash(1)));
    go(&mut dash.runtime, 0.0, 0.05);
    // Another slot, also while it grows: it is there whole.
    aim(&mut dash, Some(Target::Dash(0)));
    assert!((gap(&dash) - without).abs() <= 1.0, "{}", gap(&dash));
    let calc = |dash: &Surface<Dash>| part(&dash.runtime, "place-of-calc").unwrap().rect[0];
    let room = |dash: &Surface<Dash>| part(&dash.runtime, "room-0").unwrap().rect;
    assert!((room(&dash)[2] - 64.0).abs() <= 1.0);
    assert!((calc(&dash) - room(&dash)[0] - 64.0).abs() <= 1.0);
    // It goes, and the drag is back before it has.
    aim(&mut dash, None);
    go(&mut dash.runtime, 0.0, 0.05);
    let left = room(&dash)[2];
    assert!((left - 36.0).abs() <= 1.0, "{left}");
    aim(&mut dash, Some(Target::Dash(0)));
    assert!((room(&dash)[2] - left).abs() <= 1.0, "it jumps");
    dash.settle();
    assert!((room(&dash)[2] - 64.0).abs() <= 1.0);
}

fn pressed(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: Default::default(),
    }
}

/// Whether the mark in the room before item `at` is seen only inside the room.
fn mark_stays_in_room(dash: &Surface<Dash>, at: usize) {
    let room = part(&dash.runtime, &format!("room-{at}")).expect("the room");
    let mark = part(&dash.runtime, "dash-room").expect("the mark");
    let ([x, y, w, h], [left, top, width, height]) = (mark.visible, room.rect);
    assert!(
        w <= 0.0
            || h <= 0.0
            || (x >= left - 0.5
                && y >= top - 0.5
                && x + w <= left + width + 0.5
                && y + h <= top + height + 0.5),
        "{:?} is seen out of {:?}",
        mark.visible,
        room.rect
    );
}

#[test]
fn a_dragged_apps_room_keeps_what_it_draws_to_itself() {
    for edge in [None, Some(ScreenEdge::Left)] {
        let mut session = pinned(&["calc", "editor"]);
        if let Some(edge) = edge {
            let prefs = Prefs {
                edge,
                ..Prefs::default()
            };
            let spot = Spot::primary(session.screen);
            session.dock = Some(View::alone(prefs, spot));
        }
        let mut dash = dash(session);
        dash.settle();
        for over in [Some(Target::Dash(1)), None] {
            aim(&mut dash, over);
            let mut at = 0.0;
            for t in [0.02, 0.1, 0.15] {
                go(&mut dash.runtime, at, t);
                at = t;
                mark_stays_in_room(&dash, 1);
            }
            dash.settle();
        }
    }
}

/// GNOME's panel fade is an St CSS transition: 250 ms (`_panel.scss`) of ease-in-out-quad
/// (`st-theme-node-transition.c`, gnome-shell 51.0). The values come from that source, not from a
/// capture. The patched bezier is within 0.9 byte levels of the curve.
#[test]
fn the_panel_black_fades_as_gnome_51s_source_says() {
    let make = |session, cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = session;
        panel
    };
    // The tests' session starts in the overview.
    let mut desktop = session();
    desktop.overview = false;
    let mut bar = Surface::new(make, panel::view, (1280.0, 32.0), desktop);
    // Opening: 255 times what is left of the quad. Closing is the reverse.
    let times = [0.0, 0.05, 0.1, 0.15, 0.2, 0.25];
    let opening = [255.0, 234.6, 173.4, 81.6, 20.4, 0.0];
    for overview in [true, false] {
        bar.runtime.update(|p: &mut Panel, tx| {
            Arc::make_mut(&mut p.session).overview = overview;
            tx.animated();
        });
        bar.runtime.frame(0.0);
        let mut at = 0.0;
        for (t, open) in times.into_iter().zip(opening) {
            go(&mut bar.runtime, at, t);
            at = t;
            let theirs = if overview { open } else { 255.0 - open };
            let ours = byte(part(&bar.runtime, "black"));
            near(
                ours,
                &theirs.into(),
                2.0,
                &format!("overview {overview} at {t} s"),
            );
        }
        bar.settle();
    }
}

/// GNOME 51.2's capture of the panel's fade (`panel` in `overview-hover-panel-reference.json`, run
/// 53078860577, image `d7418b26db7970548966de75a533b15bfbb3d3e7084636b57e34ac6173ca156e`, not
/// committed): one pixel of the panel's background picked in real time with GNOME slowed 20 times,
/// over a flat backdrop of 204 in the overview. Each sample is its time in ms and the grey picked.
const PANEL_SLOW_DOWN: f64 = 20.0;
const PANEL_BACKDROP: f64 = 204.0;
/// `panel-overview-show`, settled from 0 to 204.
const PANEL_SHOW: [(f64, u8); 60] = [
    (108.141, 0),
    (210.908, 0),
    (311.648, 1),
    (412.353, 2),
    (513.328, 3),
    (614.184, 5),
    (716.086, 7),
    (821.444, 10),
    (922.194, 13),
    (1023.058, 16),
    (1123.792, 19),
    (1224.465, 23),
    (1325.3, 27),
    (1426.931, 31),
    (1527.58, 36),
    (1628.36, 42),
    (1729.004, 46),
    (1829.749, 53),
    (1930.658, 58),
    (2031.405, 65),
    (2132.772, 73),
    (2237.709, 80),
    (2338.245, 87),
    (2438.804, 95),
    (2539.351, 103),
    (2639.904, 111),
    (2740.494, 118),
    (2841.033, 126),
    (2941.669, 133),
    (3042.532, 139),
    (3143.238, 146),
    (3243.969, 152),
    (3344.58, 158),
    (3445.269, 162),
    (3545.923, 168),
    (3646.568, 172),
    (3747.087, 177),
    (3847.596, 181),
    (3948.097, 185),
    (4049.441, 188),
    (4153.309, 191),
    (4253.825, 194),
    (4354.339, 196),
    (4454.829, 198),
    (4555.373, 200),
    (4655.877, 202),
    (4756.388, 202),
    (4856.925, 203),
    (4957.433, 203),
    (5057.994, 204),
    (5158.645, 204),
    (5259.311, 204),
    (5359.916, 204),
    (5460.567, 204),
    (5561.152, 204),
    (5661.769, 204),
    (5762.485, 204),
    (5863.082, 204),
    (5963.725, 204),
    (6064.336, 204),
];
/// `panel-overview-hide`, settled from 204 to 0.
const PANEL_HIDE: [(f64, u8); 60] = [
    (101.35, 204),
    (206.725, 204),
    (307.956, 203),
    (408.57, 202),
    (509.216, 200),
    (609.766, 198),
    (710.274, 196),
    (810.85, 194),
    (919.819, 191),
    (1020.506, 188),
    (1121.118, 184),
    (1221.81, 181),
    (1322.559, 176),
    (1423.427, 172),
    (1524.371, 167),
    (1625.36, 162),
    (1726.104, 157),
    (1826.84, 151),
    (1927.437, 145),
    (2033.688, 138),
    (2134.322, 130),
    (2234.886, 123),
    (2335.452, 116),
    (2436.014, 108),
    (2536.56, 100),
    (2637.139, 92),
    (2737.702, 85),
    (2838.236, 78),
    (2938.872, 70),
    (3039.519, 64),
    (3140.146, 58),
    (3240.801, 52),
    (3341.475, 46),
    (3442.122, 41),
    (3542.788, 36),
    (3643.451, 31),
    (3744.078, 27),
    (3851.444, 22),
    (3952.125, 18),
    (4053.087, 15),
    (4153.881, 12),
    (4254.52, 9),
    (4355.136, 7),
    (4455.787, 5),
    (4556.446, 4),
    (4657.095, 2),
    (4757.745, 2),
    (4858.375, 1),
    (4959.093, 1),
    (5059.847, 0),
    (5160.562, 0),
    (5261.235, 0),
    (5361.955, 0),
    (5462.707, 0),
    (5563.55, 0),
    (5664.399, 0),
    (5765.164, 0),
    (5865.866, 0),
    (5966.612, 0),
    (6067.407, 0),
];

/// The captured panel, both ways. A pick comes some time after the fade is asked for, so one start
/// offset is fitted to each direction: at most 50 ms of the capture's time, 2.5 ms of the fade.
/// Within 2 levels: one for the pick's and the blend's rounding, one for a pick landing part of a
/// frame early or late (a 60 Hz frame is at most 1.4 levels of this fade).
#[test]
fn the_panel_black_fades_as_in_the_gnome_51_capture() {
    let make = |session, cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = session;
        panel
    };
    // The tests' session starts in the overview.
    let mut desktop = session();
    desktop.overview = false;
    let mut bar = Surface::new(make, panel::view, (1280.0, 32.0), desktop);
    for (overview, samples) in [(true, PANEL_SHOW), (false, PANEL_HIDE)] {
        // The grey Runa's black leaves of the backdrop.
        let grey = |runtime: &Runtime<Panel>| {
            let black = part(runtime, "black").map_or(0.0, |p| f64::from(p.opacity));
            PANEL_BACKDROP * (1.0 - black)
        };
        let ends = if overview {
            [0.0, PANEL_BACKDROP]
        } else {
            [PANEL_BACKDROP, 0.0]
        };
        near(grey(&bar.runtime), &ends[0].into(), 0.5, "before");
        bar.runtime.update(|p: &mut Panel, tx| {
            Arc::make_mut(&mut p.session).overview = overview;
            tx.animated();
        });
        bar.runtime.frame(0.0);
        // Runa's grey at each millisecond of the capture's time, past its last sample.
        let last = samples[samples.len() - 1].0;
        let mut ours = vec![grey(&bar.runtime)];
        for _ in 0..last.ceil() as usize + 100 {
            bar.runtime.frame(0.001 / PANEL_SLOW_DOWN);
            ours.push(grey(&bar.runtime));
        }
        let worst = |offset: i32| {
            let off = samples.iter().map(|&(t, theirs)| {
                let at = (t - f64::from(offset)).round().max(0.0) as usize;
                (ours[at] - f64::from(theirs)).abs()
            });
            off.fold(0.0, f64::max)
        };
        let offset = (-100..=100)
            .min_by(|&a, &b| worst(a).total_cmp(&worst(b)))
            .unwrap();
        let worst = worst(offset);
        assert!(
            (0..=50).contains(&offset) && worst <= 2.0,
            "overview {overview}: {worst} levels off at an offset of {offset} ms"
        );
        bar.settle();
        near(grey(&bar.runtime), &ends[1].into(), 0.5, "settled");
    }
}

/// GNOME's `.panel-button` takes 150 ms (the `panel_button` mixin in `_drawing.scss`, gnome-shell
/// 51.0, which `_panel.scss` includes over the panel's own 250 ms) of the same ease-in-out-quad.
/// The values come from that source, not from a capture.
#[test]
fn the_panel_buttons_pill_fades_as_gnome_51s_source_says() {
    let make = |session, cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = session;
        panel
    };
    // The tests' session starts in the overview, where Activities is open.
    let mut desktop = session();
    desktop.overview = false;
    let mut bar = Surface::new(make, panel::view, (1280.0, 32.0), desktop);
    // Every button's pill has the key `open`: Activities' is the first one after its button.
    let pill = |runtime: &Runtime<Panel>| {
        let all = runtime.elements().into_iter();
        let mut after = all.skip_while(|e| e.key.as_deref() != Some("activities"));
        byte(after.find(|e| e.key.as_deref() == Some("open")))
    };
    let times = [0.0, 0.05, 0.075, 0.1, 0.15];
    let opening = [0.0, 56.7, 127.5, 198.3, 255.0];
    for overview in [true, false] {
        bar.runtime.update(|p: &mut Panel, tx| {
            Arc::make_mut(&mut p.session).overview = overview;
            tx.animated();
        });
        bar.runtime.frame(0.0);
        let mut at = 0.0;
        for (t, open) in times.into_iter().zip(opening) {
            go(&mut bar.runtime, at, t);
            at = t;
            let theirs: f64 = if overview { open } else { 255.0 - open };
            near(
                pill(&bar.runtime),
                &theirs.into(),
                2.0,
                &format!("overview {overview} at {t} s"),
            );
        }
        bar.settle();
    }
}
