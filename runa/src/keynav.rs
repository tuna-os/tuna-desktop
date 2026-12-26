//! The keyboard goes from the search entry into the app grid, the window previews and the dash,
//! and back. Each is a surface of its own, and only one has the keyboard at a time.

use std::sync::{Arc, OnceLock};

use rune::edit::{Key, KeyEvent};

use crate::direction::right_to_left;

/// A surface of the overview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Search,
    Grid,
    Previews,
    Dash,
}

/// What gets the keyboard there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum At {
    First,
    Last,
    /// The entry, with this typed.
    Typing(String),
    /// Stays where it is: only the grid goes a page back or on.
    Page(bool),
}

type Go = Box<dyn Fn(Place, At) + Send + Sync>;

/// Sends the keyboard to another surface. Goes nowhere until the surfaces are there.
#[derive(Clone, Default)]
pub struct Keys(Arc<OnceLock<Go>>);

impl Keys {
    pub fn connect(&self, go: impl Fn(Place, At) + Send + Sync + 'static) {
        let _ = self.0.set(Box::new(go));
    }

    pub fn go(&self, place: Place, at: At) {
        if let Some(go) = self.0.get() {
            go(place, at);
        }
    }

    /// Takes what is typed outside of the entry to it. Space presses what has the keyboard.
    pub fn typed(&self, key: &KeyEvent) -> bool {
        match &key.key {
            Key::Text(text) if plain(key) && !text.trim().is_empty() => {
                self.go(Place::Search, At::Typing(text.clone()));
                true
            }
            _ => false,
        }
    }
}

/// No modifier that makes a shortcut of it.
fn plain(key: &KeyEvent) -> bool {
    !(key.mods.ctrl || key.mods.alt || key.mods.cmd || key.mods.logo)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Left,
    Right,
    Up,
    Down,
    /// Tab and Shift+Tab.
    Next,
    Previous,
}

/// Which way a key goes.
pub fn way(key: &KeyEvent) -> Option<Way> {
    if !plain(key) {
        return None;
    }
    Some(match key.key {
        Key::Left => Way::Left,
        Key::Right => Way::Right,
        Key::Up => Way::Up,
        Key::Down => Way::Down,
        Key::Tab if key.mods.shift => Way::Previous,
        Key::Tab => Way::Next,
        _ => return None,
    })
}

/// The same along items that are laid out the way the user reads, where Right goes on.
pub fn reading(way: Way) -> Way {
    match way {
        Way::Left if right_to_left() => Way::Right,
        Way::Right if right_to_left() => Way::Left,
        way => way,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// This one of the page.
    To(usize, usize),
    /// Out at the top, or before the first.
    Before,
    /// Out at the bottom, or after the last.
    After,
    Stay,
}

/// Goes from item `at` of `page` to another one, through all pages. `counts` says how many
/// items each page has.
pub fn step((page, at): (usize, usize), counts: &[usize], columns: usize, way: Way) -> Step {
    let here = counts.get(page).copied().unwrap_or(0);
    let count = |page: usize| counts.get(page).copied().filter(|n| *n > 0);
    match way {
        Way::Right | Way::Next if at + 1 < here => Step::To(page, at + 1),
        Way::Right | Way::Next => match count(page + 1) {
            Some(_) => Step::To(page + 1, 0),
            None if way == Way::Next => Step::After,
            None => Step::Stay,
        },
        Way::Left | Way::Previous if at > 0 => Step::To(page, at - 1),
        Way::Left | Way::Previous => match page.checked_sub(1).and_then(|p| Some((p, count(p)?))) {
            Some((page, count)) => Step::To(page, count - 1),
            None if way == Way::Previous => Step::Before,
            None => Step::Stay,
        },
        Way::Down if at + columns < here => Step::To(page, at + columns),
        Way::Down => Step::After,
        Way::Up if at >= columns => Step::To(page, at - columns),
        Way::Up => Step::Before,
    }
}

/// Goes from one rectangle to the nearest one that way: how far off to the side counts twice.
pub fn nearest(rects: &[[f32; 4]], from: usize, way: Way) -> Step {
    let to = |at: usize| Step::To(0, at);
    let middle = |[x, y, w, h]: [f32; 4]| (x + w / 2.0, y + h / 2.0);
    let Some(here) = rects.get(from).copied().map(middle) else {
        return Step::Stay;
    };
    let far = |at: usize| {
        let there = middle(rects[at]);
        let (x, y) = (there.0 - here.0, there.1 - here.1);
        let (along, across) = match way {
            Way::Left => (-x, y),
            Way::Right => (x, y),
            Way::Up => (-y, x),
            _ => (y, x),
        };
        (along > 0.0).then_some(along + 2.0 * across.abs())
    };
    match way {
        Way::Next if from + 1 < rects.len() => to(from + 1),
        Way::Next => Step::After,
        Way::Previous => from.checked_sub(1).map_or(Step::Before, to),
        _ => {
            let found = (0..rects.len()).filter_map(|at| Some((far(at)?, at)));
            match found.min_by(|a, b| a.0.total_cmp(&b.0)) {
                Some((_, at)) => to(at),
                None if way == Way::Up => Step::Before,
                None if way == Way::Down => Step::After,
                None => Step::Stay,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_goes_through_all_pages() {
        let go = |from, way| step(from, &[24, 24, 12], 8, way);
        assert_eq!(go((0, 23), Way::Right), Step::To(1, 0));
        assert_eq!(go((1, 0), Way::Left), Step::To(0, 23));
        assert_eq!(go((0, 3), Way::Down), Step::To(0, 11));
        assert_eq!(go((0, 11), Way::Up), Step::To(0, 3));
        assert_eq!(go((0, 3), Way::Up), Step::Before);
        assert_eq!(go((2, 9), Way::Down), Step::After);
        assert_eq!(go((2, 11), Way::Next), Step::After);
        assert_eq!(go((2, 11), Way::Right), Step::Stay);
        assert_eq!(go((0, 0), Way::Previous), Step::Before);
        assert_eq!(go((0, 0), Way::Left), Step::Stay);
    }

    #[test]
    fn windows_are_reached_by_where_they_are() {
        // Two beside each other, and one below the first.
        let rects = [
            [0.0, 0.0, 100.0, 50.0],
            [120.0, 5.0, 100.0, 50.0],
            [10.0, 80.0, 90.0, 50.0],
        ];
        let go = |from, way| nearest(&rects, from, way);
        assert_eq!(go(0, Way::Right), Step::To(0, 1));
        assert_eq!(go(0, Way::Down), Step::To(0, 2));
        assert_eq!(go(2, Way::Up), Step::To(0, 0));
        assert_eq!(go(1, Way::Up), Step::To(0, 0));
        assert_eq!(go(0, Way::Up), Step::Before);
        assert_eq!(go(2, Way::Next), Step::After);
        assert_eq!(go(0, Way::Left), Step::Stay);
    }
}
