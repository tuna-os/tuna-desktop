//! Keyboard navigation through the overview's search results (#1516),
//! as GNOME Shell 51 does it.
//!
//! `SearchResultsView` (js/ui/search.js) keeps a default result: the
//! first result of the first provider with any (the app row first).
//! While the search entry holds the keys the default is styled
//! `:selected` (`highlightDefault`), which St exposes as the accessible
//! SELECTED state (st-widget.c `check_pseudo_class`), and Enter
//! activates it. Tab, Down and Right at the end of the text move the key
//! focus from the default into the results (searchController.js
//! `_onKeyPress`, search.js `navigateFocus`); the entry's `key-focus-out`
//! drops the default's highlight, so the focused result is the one
//! highlighted. Inside the results St's focus manager moves the focus
//! with the arrows (no wrapping) and Tab (wrapping past the last result
//! to the focus trap, which hands the keys back to the entry).
//!
//! A screen reader follows the focus, which stays in the entry, so the
//! settled default is also announced ([`DefaultSpeech`], #352).
//!
//! [`navigate`] is St's `st_widget_real_navigate_focus` (st-widget.c)
//! over a tree of result groups; [`Selection`] is the GTK side.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;

/// A box in the search surface's coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
}

impl Rect {
    fn midpoint(&self) -> (i64, i64) {
        // St's get_midpoint: integer midpoints.
        (
            ((self.x1 + self.x2) / 2.0) as i64,
            ((self.y1 + self.y2) / 2.0) as i64,
        )
    }
}

/// St's `StDirectionType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    TabForward,
    TabBackward,
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    fn is_tab(self) -> bool {
        matches!(self, Self::TabForward | Self::TabBackward)
    }
}

/// One actor of the results: a focusable result (`children` empty), or
/// a container of results in focus-chain order.
#[derive(Clone, Debug)]
pub struct Node<T> {
    pub rect: Rect,
    pub focusable: bool,
    pub children: Vec<Node<T>>,
    pub item: T,
}

impl<T> Node<T> {
    /// The node at `path` below this one.
    pub fn at(&self, path: &[usize]) -> Option<&Node<T>> {
        match path.split_first() {
            None => Some(self),
            Some((first, rest)) => self.children.get(*first)?.at(rest),
        }
    }

    /// The path of the first node, depth first, that `pred` accepts.
    pub fn find(&self, pred: &impl Fn(&T) -> bool) -> Option<Vec<usize>> {
        if pred(&self.item) {
            return Some(Vec::new());
        }
        self.children.iter().enumerate().find_map(|(i, child)| {
            child.find(pred).map(|mut path| {
                path.insert(0, i);
                path
            })
        })
    }
}

/// St's `filter_by_position`: is `c` entirely past `from` in `direction`
/// (overlapping it by no more than 0.1px)?
fn past(c: &Rect, from: &Rect, direction: Direction) -> bool {
    match direction {
        Direction::Up => c.y2 <= from.y1 + 0.1,
        Direction::Down => c.y1 >= from.y2 - 0.1,
        Direction::Left => c.x2 <= from.x1 + 0.1,
        Direction::Right => c.x1 >= from.x2 - 0.1,
        Direction::TabForward | Direction::TabBackward => true,
    }
}

/// St's `get_distance`: squared distance between midpoints.
fn distance(a: &Rect, b: &Rect) -> i64 {
    let ((ax, ay), (bx, by)) = (a.midpoint(), b.midpoint());
    (ax - bx).pow(2) + (ay - by).pow(2)
}

/// `st_widget_real_navigate_focus(node, from, direction)`: `from_path`
/// is where the focus is when it is inside `node`, `from` its box (also
/// when outside). The path of the node that takes the focus, if any.
fn navigate_in<T>(
    node: &Node<T>,
    from_path: Option<&[usize]>,
    from: Option<&Rect>,
    direction: Direction,
) -> Option<Vec<usize>> {
    if from_path.is_some_and(|path| path.is_empty()) {
        // `from == widget`.
        return None;
    }
    let focus_child = from_path.and_then(|path| path.first().copied());
    if node.focusable {
        // Accept focus from outside; yield it from within.
        return focus_child.is_none().then(Vec::new);
    }
    if let Some(child) = focus_child {
        let rest = from_path.map(|path| &path[1..]);
        if let Some(found) = node
            .children
            .get(child)
            .and_then(|c| navigate_in(c, rest, from, direction))
        {
            return Some(prefixed(child, found));
        }
    }
    let mut order: Vec<usize> = (0..node.children.len()).collect();
    if direction.is_tab() {
        if direction == Direction::TabBackward {
            order.reverse();
        }
        if let Some(child) = focus_child {
            match order.iter().position(|i| *i == child) {
                Some(at) => order.drain(..=at),
                None => order.drain(..),
            };
        }
    } else {
        let sort_box = match from {
            Some(from) => *from,
            None => {
                // The appropriate edge of the node.
                let mut edge = node.rect;
                match direction {
                    Direction::Up => edge.y1 = edge.y2,
                    Direction::Down => edge.y2 = edge.y1,
                    Direction::Left => edge.x1 = edge.x2,
                    Direction::Right => edge.x2 = edge.x1,
                    Direction::TabForward | Direction::TabBackward => {}
                }
                edge
            }
        };
        if from.is_some() {
            order.retain(|i| past(&node.children[*i].rect, &sort_box, direction));
        }
        // g_list_sort is stable.
        order.sort_by_key(|i| distance(&node.children[*i].rect, &sort_box));
    }
    order.into_iter().find_map(|i| {
        let rest = (focus_child == Some(i)).then(|| &from_path.unwrap_or(&[])[1..]);
        navigate_in(&node.children[i], rest, from, direction).map(|found| prefixed(i, found))
    })
}

fn prefixed(first: usize, mut rest: Vec<usize>) -> Vec<usize> {
    rest.insert(0, first);
    rest
}

/// `st_widget_navigate_focus(root, from, direction, wrap_around)`: the
/// path of the result that takes the focus from the one at `from`
/// (`None`: from outside the results).
pub fn navigate<T>(
    root: &Node<T>,
    from: Option<&[usize]>,
    direction: Direction,
    wrap_around: bool,
) -> Option<Vec<usize>> {
    let from_rect = from.and_then(|path| root.at(path)).map(|n| n.rect);
    let from = from.filter(|_| from_rect.is_some());
    navigate_in(root, from, from_rect.as_ref(), direction).or_else(|| {
        if wrap_around && from.is_some() {
            navigate_in(root, None, None, direction)
        } else {
            None
        }
    })
}

/// St's focus manager's direction for a key (arrows are geometric, also
/// right to left).
pub fn key_direction(key: gtk::gdk::Key) -> Option<Direction> {
    use gtk::gdk::Key;
    Some(match key {
        Key::Tab | Key::KP_Tab => Direction::TabForward,
        Key::ISO_Left_Tab => Direction::TabBackward,
        Key::Up | Key::KP_Up => Direction::Up,
        Key::Down | Key::KP_Down => Direction::Down,
        Key::Left | Key::KP_Left => Direction::Left,
        Key::Right | Key::KP_Right => Direction::Right,
        _ => return None,
    })
}

/// The reading direction's next arrow: Right, or Left right to left.
fn next_arrow(rtl: bool) -> Direction {
    if rtl {
        Direction::Left
    } else {
        Direction::Right
    }
}

/// Where `navigateFocus` starts from the entry: backward directions
/// (Shift+Tab, Up and the reading direction's previous arrow) come from
/// outside the results; the others from the default result.
pub fn from_default(direction: Direction, rtl: bool) -> bool {
    let previous = if rtl {
        Direction::Right
    } else {
        Direction::Left
    };
    !matches!(direction, Direction::TabBackward | Direction::Up) && direction != previous
}

/// Which keys `_onKeyPress` passes from the entry to the results while a
/// search runs: Tab, Shift+Tab, Down, and the next arrow only with the
/// cursor at the end of the text.
pub fn entry_passes(direction: Direction, cursor_at_end: bool, rtl: bool) -> bool {
    match direction {
        Direction::TabForward | Direction::TabBackward | Direction::Down => true,
        d if d == next_arrow(rtl) => cursor_at_end,
        _ => false,
    }
}

/// How long the default result waits before it is spoken: typing goes on
/// within it, and one announcement then follows the characters' echo.
const SPEECH_SETTLE: Duration = Duration::from_millis(500);

/// What a change does to the wait before the default result is spoken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    Keep,
    Restart,
    Cancel,
}

/// When the screen reader hears the default result. GNOME speaks it as
/// it is selected while the entry keeps the keys (a recorded GNOME 51
/// Orca session, `gnome-orca-reference` run 51472733960); here it is
/// spoken once per query, when the results have settled.
#[derive(Debug, Default)]
struct DefaultSpeech {
    /// The running search's query; empty when none runs.
    query: String,
    spoken: bool,
}

impl DefaultSpeech {
    /// The entry's text is searched for (blank: the search is over).
    fn search(&mut self, text: &str, has_default: bool, entry_focused: bool) -> Wait {
        let query = text.trim();
        if query == self.query {
            return Wait::Keep;
        }
        self.query = query.to_owned();
        self.spoken = false;
        self.wait(has_default, entry_focused)
    }

    /// The default result or the entry's focus changed.
    fn wait(&self, has_default: bool, entry_focused: bool) -> Wait {
        if has_default && entry_focused && !self.spoken && !self.query.is_empty() {
            Wait::Restart
        } else {
            Wait::Cancel
        }
    }

    /// The wait is over: the name to speak, if any. `text` is the
    /// entry's, which may be ahead of the query.
    fn settled(
        &mut self,
        text: &str,
        default: Option<&str>,
        entry_focused: bool,
    ) -> Option<String> {
        let name = default.filter(|name| !name.is_empty())?;
        if self.wait(true, entry_focused) == Wait::Cancel || text.trim() != self.query {
            return None;
        }
        self.spoken = true;
        Some(name.to_owned())
    }
}

/// A result's accessible name: its first label's text, which app tiles
/// and provider rows (`overview::app_button`, `overview::result_row`)
/// also set as their accessible label.
fn result_name(result: &gtk::Widget) -> Option<String> {
    if let Some(label) = result.downcast_ref::<gtk::Label>() {
        return Some(label.text().into());
    }
    let mut child = result.first_child();
    while let Some(widget) = child {
        if let Some(name) = result_name(&widget) {
            return Some(name);
        }
        child = widget.next_sibling();
    }
    None
}

/// The search results' selection: GNOME's default result and its
/// highlight while the entry holds the keys.
pub struct Selection {
    /// The containers of the results, in provider order: the app row,
    /// then the provider sections.
    roots: Vec<gtk::Widget>,
    /// The surface the boxes are measured in.
    surface: gtk::Widget,
    /// The search entry, which the screen reader hears the default from.
    entry: gtk::SearchEntry,
    default: RefCell<Option<gtk::Widget>>,
    highlight: Cell<bool>,
    /// The results are fading out: none of them is a result any more.
    suspended: Cell<bool>,
    speech: RefCell<DefaultSpeech>,
    speech_wait: RefCell<Option<glib::SourceId>>,
}

/// GNOME's `:selected` on a result: the style, and the accessible
/// SELECTED state St derives from it.
fn set_selected(result: &gtk::Widget, selected: bool) {
    if selected {
        result.add_css_class("selected");
        result.update_state(&[gtk::accessible::State::Selected(Some(true))]);
    } else {
        result.remove_css_class("selected");
        result.reset_state(gtk::AccessibleState::Selected);
    }
}

/// A result the keys can land on: a shown button.
fn is_result(widget: &gtk::Widget) -> bool {
    widget.is::<gtk::Button>()
        && widget.is_visible()
        && widget.is_sensitive()
        && widget.is_focusable()
}

/// The stability rule for the default result (#1759): the default
/// shown for a query stays while it is still a live result, so a provider
/// that answers later, even one earlier in provider order, never moves
/// the selection under the person typing (and Enter activates what they
/// saw as default). A new query drops the old results, so the first
/// answered result becomes the default again. `first` is the first result
/// of the first section showing any, in provider order.
fn keep_or_first<T>(
    current: Option<T>,
    live: impl Fn(&T) -> bool,
    first: impl FnOnce() -> Option<T>,
) -> Option<T> {
    current.filter(live).or_else(first)
}

impl Selection {
    pub fn new(roots: Vec<gtk::Widget>, surface: gtk::Widget, entry: gtk::SearchEntry) -> Self {
        Self {
            roots,
            surface,
            entry,
            default: RefCell::new(None),
            highlight: Cell::new(false),
            suspended: Cell::new(false),
            speech: RefCell::default(),
            speech_wait: RefCell::new(None),
        }
    }

    /// The results are now for `text`; blank when the search is cleared or
    /// the overview closes, and nothing more is spoken.
    pub fn search(self: &Rc<Self>, text: &str) {
        let has_default = self.default.borrow().is_some();
        let wait = self
            .speech
            .borrow_mut()
            .search(text, has_default, self.highlight.get());
        self.apply(wait);
    }

    /// The results still drawn are fading out: no default, so Enter
    /// reaches none of them, until [`Self::resume`].
    pub fn suspend(self: &Rc<Self>) {
        self.suspended.set(true);
        if let Some(old) = self.default.take() {
            set_selected(&old, false);
        }
        self.update_wait();
    }

    pub fn resume(&self) {
        self.suspended.set(false);
    }

    /// The default or the entry's focus changed: wait again, or stop.
    fn update_wait(self: &Rc<Self>) {
        let has_default = self.default.borrow().is_some();
        let wait = self.speech.borrow().wait(has_default, self.highlight.get());
        self.apply(wait);
    }

    fn apply(self: &Rc<Self>, wait: Wait) {
        if wait == Wait::Keep {
            return;
        }
        if let Some(source) = self.speech_wait.take() {
            source.remove();
        }
        if wait == Wait::Restart {
            let weak = Rc::downgrade(self);
            let source = glib::timeout_add_local_once(SPEECH_SETTLE, move || {
                if let Some(selection) = weak.upgrade() {
                    selection.speech_wait.take();
                    selection.speak_default();
                }
            });
            self.speech_wait.replace(Some(source));
        }
    }

    /// Speak the settled default result; the focus stays in the entry.
    fn speak_default(&self) {
        if !self.entry.is_mapped() {
            return;
        }
        let name = self.default.borrow().as_ref().and_then(result_name);
        let spoken = self.speech.borrow_mut().settled(
            &self.entry.text(),
            name.as_deref(),
            self.highlight.get(),
        );
        if let Some(name) = spoken {
            crate::accessibility::announce(&self.entry, &name);
        }
    }

    /// The default result, if any.
    pub fn default_result(&self) -> Option<gtk::Widget> {
        self.default.borrow().clone()
    }

    /// `_maybeSetInitialSelection`: the first result of the first
    /// section showing any becomes the default (search.js: a list
    /// section's first result is its first row, not its provider icon),
    /// and then stays the default until it goes (#1759).
    pub fn refresh(self: &Rc<Self>) {
        if self.suspended.get() {
            return;
        }
        let first = || {
            self.roots.iter().find_map(|root| {
                if !root.is_visible() {
                    return None;
                }
                if root.first_child().is_some_and(|c| is_result(&c)) {
                    // The app row: its first tile.
                    return root.first_child();
                }
                // Provider sections: each holds its provider button, then a
                // box of result rows.
                let mut section = root.first_child();
                while let Some(s) = section {
                    section = s.next_sibling();
                    if !s.is_visible() {
                        continue;
                    }
                    let rows = s.last_child();
                    if let Some(row) = rows.and_then(|r| r.first_child()).filter(is_result) {
                        return Some(row);
                    }
                }
                None
            })
        };
        let live = |result: &gtk::Widget| {
            is_result(result) && self.roots.iter().any(|root| result.is_ancestor(root))
        };
        let current = self.default.borrow().clone();
        let first = keep_or_first(current, live, first);
        let mut default = self.default.borrow_mut();
        if *default != first {
            if let Some(old) = default.as_ref() {
                set_selected(old, false);
            }
            if let Some(new) = first.as_ref() {
                set_selected(new, self.highlight.get());
            }
            *default = first;
            drop(default);
            self.update_wait();
        }
    }

    /// `highlightDefault`: the entry took (or lost) the keys.
    pub fn highlight(self: &Rc<Self>, on: bool) {
        self.highlight.set(on);
        if let Some(default) = self.default.borrow().as_ref() {
            set_selected(default, on);
        }
        self.update_wait();
    }

    /// The results as St sees them: the shown containers and buttons,
    /// with their boxes in the search surface.
    fn tree(&self) -> Node<Option<gtk::Widget>> {
        let mut children: Vec<_> = self
            .roots
            .iter()
            .filter_map(|root| self.node(root))
            .collect();
        children.retain(|c| c.focusable || !c.children.is_empty());
        let rect = children
            .iter()
            .map(|c| c.rect)
            .reduce(|a, b| Rect {
                x1: a.x1.min(b.x1),
                y1: a.y1.min(b.y1),
                x2: a.x2.max(b.x2),
                y2: a.y2.max(b.y2),
            })
            .unwrap_or(Rect {
                x1: 0.0,
                y1: 0.0,
                x2: 0.0,
                y2: 0.0,
            });
        Node {
            rect,
            focusable: false,
            children,
            item: None,
        }
    }

    fn node(&self, widget: &gtk::Widget) -> Option<Node<Option<gtk::Widget>>> {
        if !widget.is_visible() || !widget.is_mapped() {
            return None;
        }
        let bounds = widget.compute_bounds(&self.surface)?;
        let rect = Rect {
            x1: f64::from(bounds.x()),
            y1: f64::from(bounds.y()),
            x2: f64::from(bounds.x() + bounds.width()),
            y2: f64::from(bounds.y() + bounds.height()),
        };
        if widget.is::<gtk::Button>() {
            return is_result(widget).then(|| Node {
                rect,
                focusable: true,
                children: Vec::new(),
                item: Some(widget.clone()),
            });
        }
        let mut children = Vec::new();
        let mut child = widget.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            if let Some(node) = self.node(&c) {
                if node.focusable || !node.children.is_empty() {
                    children.push(node);
                }
            }
        }
        Some(Node {
            rect,
            focusable: false,
            children,
            item: Some(widget.clone()),
        })
    }

    /// Move the key focus through the results: from `from` (a result, or
    /// `None` for the entry's `navigateFocus`, which starts at the default
    /// result or outside the results), wrapping only `wrap_around`. The
    /// result that took the focus, if any.
    pub fn navigate(
        &self,
        from: Option<&gtk::Widget>,
        direction: Direction,
        wrap_around: bool,
    ) -> Option<gtk::Widget> {
        let tree = self.tree();
        let rtl = self.surface.direction() == gtk::TextDirection::Rtl;
        let from = match from {
            Some(widget) => Some(widget.clone()),
            None if from_default(direction, rtl) => self.default_result(),
            None => None,
        };
        let from_path = from
            .as_ref()
            .and_then(|from| tree.find(&|item| item.as_ref() == Some(from)));
        let path = navigate(&tree, from_path.as_deref(), direction, wrap_around)?;
        let target = tree.at(&path)?.item.clone()?;
        target.grab_focus().then_some(target)
    }

    /// The result holding the keys, if one does.
    pub fn focused_result(&self) -> Option<gtk::Widget> {
        let focus = self.surface.root()?.focus()?;
        let button = if focus.is::<gtk::Button>() {
            focus
        } else {
            focus.ancestor(gtk::Button::static_type())?
        };
        self.roots
            .iter()
            .any(|root| button.is_ancestor(root))
            .then_some(button)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect {
            x1: x,
            y1: y,
            x2: x + w,
            y2: y + h,
        }
    }

    fn item(name: &'static str, r: Rect) -> Node<&'static str> {
        Node {
            rect: r,
            focusable: true,
            children: Vec::new(),
            item: name,
        }
    }

    fn group(name: &'static str, r: Rect, children: Vec<Node<&'static str>>) -> Node<&'static str> {
        Node {
            rect: r,
            focusable: false,
            children,
            item: name,
        }
    }

    /// The proof's layout: three app tiles in a row, then a provider
    /// section with its provider button on the left and one result row.
    fn results() -> Node<&'static str> {
        group(
            "view",
            rect(0.0, 58.0, 576.0, 266.0),
            vec![
                group(
                    "apps",
                    rect(40.0, 58.0, 495.0, 145.0),
                    vec![
                        item("alpha", rect(40.0, 58.0, 145.0, 145.0)),
                        item("bravo", rect(215.0, 58.0, 145.0, 145.0)),
                        item("charlie", rect(390.0, 58.0, 145.0, 145.0)),
                    ],
                ),
                group(
                    "providers",
                    rect(0.0, 215.0, 576.0, 109.0),
                    vec![group(
                        "section",
                        rect(12.0, 227.0, 552.0, 85.0),
                        vec![
                            item("probe", rect(12.0, 227.0, 90.0, 85.0)),
                            group(
                                "rows",
                                rect(126.0, 227.0, 438.0, 46.0),
                                vec![item("report", rect(126.0, 227.0, 438.0, 46.0))],
                            ),
                        ],
                    )],
                ),
            ],
        )
    }

    fn step(
        tree: &Node<&'static str>,
        from: Option<&str>,
        d: Direction,
        wrap: bool,
    ) -> Option<&'static str> {
        let from = from.map(|name| tree.find(&|i| *i == name).expect("known result"));
        navigate(tree, from.as_deref(), d, wrap).map(|p| tree.at(&p).unwrap().item)
    }

    /// Replies in an order different from provider order: `beta`, `alpha`,
    /// `slow` in `sort-order`, answering alpha, beta, then nothing.
    #[test]
    fn the_default_does_not_move_when_an_earlier_provider_answers_later() {
        // Results shown so far, in provider order, each a first row.
        let first_of = |shown: &[&'static str]| shown.first().copied();
        let mut default: Option<&'static str> = None;
        let mut shown: Vec<&'static str> = Vec::new();
        // alpha answers first: it is the default.
        shown.push("alpha-1");
        default = keep_or_first(default, |d| shown.contains(d), || first_of(&shown));
        assert_eq!(default, Some("alpha-1"));
        // beta (earlier in provider order) answers later: no steal.
        shown.insert(0, "beta-1");
        default = keep_or_first(default, |d| shown.contains(d), || first_of(&shown));
        assert_eq!(default, Some("alpha-1"));
        // slow times out: still no move.
        default = keep_or_first(default, |d| shown.contains(d), || first_of(&shown));
        assert_eq!(default, Some("alpha-1"));
        // A new query drops the old results: the default is resolved
        // afresh, in provider order among what has answered.
        shown = vec!["beta-2"];
        default = keep_or_first(default, |d| shown.contains(d), || first_of(&shown));
        assert_eq!(default, Some("beta-2"));
        // And an empty result list leaves no default.
        shown.clear();
        default = keep_or_first(default, |d| shown.contains(d), || first_of(&shown));
        assert_eq!(default, None);
    }

    #[test]
    fn arrows_move_along_the_app_row_without_wrapping() {
        let t = results();
        assert_eq!(
            step(&t, Some("alpha"), Direction::Right, false),
            Some("bravo")
        );
        assert_eq!(
            step(&t, Some("bravo"), Direction::Right, false),
            Some("charlie")
        );
        assert_eq!(step(&t, Some("charlie"), Direction::Right, false), None);
        assert_eq!(
            step(&t, Some("bravo"), Direction::Left, false),
            Some("alpha")
        );
        assert_eq!(step(&t, Some("alpha"), Direction::Left, false), None);
        assert_eq!(step(&t, Some("alpha"), Direction::Up, false), None);
    }

    #[test]
    fn down_and_up_cross_between_provider_sections() {
        let t = results();
        // Into the section, then its nearest child by midpoint.
        assert_eq!(
            step(&t, Some("alpha"), Direction::Down, false),
            Some("probe")
        );
        assert_eq!(
            step(&t, Some("charlie"), Direction::Down, false),
            Some("report")
        );
        // Up from the wide row: the tile nearest its middle.
        assert_eq!(
            step(&t, Some("report"), Direction::Up, false),
            Some("bravo")
        );
        assert_eq!(step(&t, Some("probe"), Direction::Up, false), Some("alpha"));
        assert_eq!(
            step(&t, Some("probe"), Direction::Right, false),
            Some("report")
        );
        assert_eq!(step(&t, Some("report"), Direction::Down, false), None);
    }

    #[test]
    fn tab_runs_in_focus_chain_order_and_wraps() {
        let t = results();
        assert_eq!(
            step(&t, Some("alpha"), Direction::TabForward, true),
            Some("bravo")
        );
        assert_eq!(
            step(&t, Some("charlie"), Direction::TabForward, true),
            Some("probe")
        );
        assert_eq!(
            step(&t, Some("probe"), Direction::TabForward, true),
            Some("report")
        );
        // Past the end without wrapping: the entry's focus trap takes it.
        assert_eq!(step(&t, Some("report"), Direction::TabForward, false), None);
        assert_eq!(
            step(&t, Some("report"), Direction::TabForward, true),
            Some("alpha")
        );
        assert_eq!(
            step(&t, Some("bravo"), Direction::TabBackward, true),
            Some("alpha")
        );
        // From outside, backward: the last result.
        assert_eq!(
            step(&t, None, Direction::TabBackward, false),
            Some("report")
        );
    }

    #[test]
    fn from_outside_the_arrows_start_at_the_matching_edge() {
        let t = results();
        assert_eq!(step(&t, None, Direction::Up, false), Some("report"));
        assert_eq!(step(&t, None, Direction::Down, false), Some("bravo"));
        assert_eq!(step(&t, None, Direction::Left, false), Some("charlie"));
    }

    #[test]
    fn the_entry_passes_gnomes_keys_from_the_default() {
        use gtk::gdk::Key;
        assert_eq!(key_direction(Key::Right), Some(Direction::Right));
        assert_eq!(key_direction(Key::Left), Some(Direction::Left));
        assert_eq!(key_direction(Key::a), None);
        assert!(entry_passes(Direction::Right, true, false));
        assert!(!entry_passes(Direction::Right, false, false));
        assert!(!entry_passes(Direction::Left, true, false));
        assert!(!entry_passes(Direction::Up, true, false));
        assert!(entry_passes(Direction::Down, false, false));
        assert!(entry_passes(Direction::TabForward, false, false));
        // Right to left the next arrow is Left (St's LEFT).
        assert!(entry_passes(Direction::Left, true, true));
        assert!(!entry_passes(Direction::Right, true, true));
        assert!(from_default(Direction::Right, false));
        assert!(from_default(Direction::Down, false));
        assert!(from_default(Direction::TabForward, false));
        assert!(!from_default(Direction::TabBackward, false));
        assert!(!from_default(Direction::Left, false));
        assert!(from_default(Direction::Left, true));
        assert!(!from_default(Direction::Right, true));
        // From the default (alpha): the next result, not the default.
        let t = results();
        assert_eq!(
            step(&t, Some("alpha"), Direction::TabForward, false),
            Some("bravo")
        );
    }

    /// A search for `text` with a default result and the entry focused.
    fn searching(text: &str) -> DefaultSpeech {
        let mut speech = DefaultSpeech::default();
        assert_eq!(speech.search(text, true, true), Wait::Restart);
        speech
    }

    #[test]
    fn a_settled_query_speaks_its_default_once() {
        let mut speech = searching("probe");
        assert_eq!(
            speech.settled("probe", Some("Grid Probe"), true).as_deref(),
            Some("Grid Probe")
        );
        // The same query again, another default, the entry focused again.
        assert_eq!(speech.search("probe", true, true), Wait::Keep);
        assert_eq!(speech.search("probe ", true, true), Wait::Keep);
        assert_eq!(speech.wait(true, true), Wait::Cancel);
        assert_eq!(speech.settled("probe", Some("Speech Probe"), true), None);
        // Another query speaks again, also when the default is the same.
        assert_eq!(speech.search("prob", true, true), Wait::Restart);
        assert_eq!(
            speech.settled("prob", Some("Grid Probe"), true).as_deref(),
            Some("Grid Probe")
        );
    }

    #[test]
    fn a_changed_query_or_default_restarts_the_wait() {
        let mut speech = searching("p");
        assert_eq!(speech.search("pr", true, true), Wait::Restart);
        assert_eq!(speech.wait(true, true), Wait::Restart);
        // Typed on, not searched for yet: the old query stays silent and
        // the new one still speaks.
        assert_eq!(speech.settled("pro", Some("Grid Probe"), true), None);
        assert_eq!(speech.search("pro", true, true), Wait::Restart);
        assert!(speech.settled("pro", Some("Grid Probe"), true).is_some());
    }

    #[test]
    fn no_default_is_silent_until_a_provider_answers() {
        let mut speech = DefaultSpeech::default();
        assert_eq!(speech.search("probe", false, true), Wait::Cancel);
        assert_eq!(speech.settled("probe", None, true), None);
        assert_eq!(speech.settled("probe", Some(""), true), None);
        assert_eq!(speech.wait(true, true), Wait::Restart);
        assert!(speech.settled("probe", Some("Report"), true).is_some());
    }

    #[test]
    fn the_default_is_silent_while_the_entry_lacks_the_keys() {
        let mut speech = searching("probe");
        assert_eq!(speech.wait(true, false), Wait::Cancel);
        assert_eq!(speech.settled("probe", Some("Grid Probe"), false), None);
        assert_eq!(speech.search("prob", true, false), Wait::Cancel);
    }

    #[test]
    fn a_cleared_or_closed_search_cancels_the_wait() {
        // Closing the overview ends the search with its text still there.
        for text in ["", " ", "probe"] {
            let mut speech = searching("probe");
            assert_eq!(speech.search("", true, true), Wait::Cancel);
            assert_eq!(speech.wait(true, true), Wait::Cancel);
            assert_eq!(speech.settled(text, Some("Grid Probe"), true), None);
            // The same query in the next search speaks again.
            assert_eq!(speech.search("probe", true, true), Wait::Restart);
        }
    }
}
