//! What Runa draws at each time of GNOME 51.2's capture of the app grid's slide and the search
//! fades (tests/gnome-reference/overview-transitions-reference.json).

use adw::shell::GridWay;
use rune::edit::{Key, KeyEvent};
use rune::{ElementInfo, Runtime};
use serde_json::Value;

use super::launcher::grid;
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

fn pressed(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: Default::default(),
    }
}
