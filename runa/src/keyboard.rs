//! The on-screen keyboard. Its layouts and what its keys do are the GTK shell's (`tuna_osk`), which
//! has them from GNOME; it types through the compositor and never takes the keyboard itself.

use std::sync::Arc;

use adw::icon::symbolic;
use adw::shell::{self, pick};
use rune::*;
use tuna_osk::layout::{Action, EmojiSection, Key, Purpose, emoji_sections, place};
use tuna_osk::model::{Effect, KeyRef, Keyboard};
use tuna_osk::rules::{
    EmojiPage, KEY_SIZE, KEYBOARD_ANIMATION_TIME_MS, cell, cells, compositor_input, emoji_pages,
    gesture_fraction, is_shift_key, key_name, keyboard_height,
};

use tuna_shell_control::{SUBKEYS_OFFSET, SUBKEYS_RISE};

use crate::input::{Request, Typed};
use crate::services::Ask;
use crate::session::{Cmd, Cmds, Session};
use crate::suggestions;
use crate::surfaces::Content;
use crate::words::{tr, tr_or};

/// How long it takes to come and go, in seconds.
pub const SLIDE: f32 = KEYBOARD_ANIMATION_TIME_MS as f32 / 1000.0;
/// Around each key.
const GAP: f32 = 4.0;
const ICON: f32 = 24.0;
/// What the popups say was picked.
const KEY: &str = "key";
const SOURCE: &str = "source";
const SETTINGS: &str = "settings";
/// Around the popups, for their shadow.
const SHADOW: f32 = 12.0;
/// What points from a popup at its key, as GNOME's: how wide and how high it is.
const ARROW: (f32, f32) = (20.0, 10.0);
/// How far the list of languages comes up, and goes down again.
const RISE: f32 = 6.0;
/// How round the corners of the popups are.
const CORNER: f32 = 18.0;
const LANGUAGE_ROW: f32 = 37.0;
const LANGUAGE_WIDTH: f32 = 300.0;
/// The dots under the emoji of a section.
const DOTS: f32 = 20.0;

/// How high it is on this screen.
pub fn height(screen: (f32, f32)) -> f32 {
    // Room for the text of five rows.
    keyboard_height(screen.0 as i32, screen.1 as i32, 5 * 34) as f32
}

pub struct Osk {
    session: Arc<Session>,
    pub cmds: Cmds,
    pub host: PopupHost,
    keys: Option<Keyboard>,
    /// What the keys were last drawn for.
    drawn: Option<Drawn>,
    /// Whether it was on screen.
    up: bool,
    /// False before it comes in and once it goes away.
    shown: bool,
    /// The key that is held on, to be let go when the finger lifts.
    held: Option<KeyRef>,
    popup: Option<PopupId>,
    emoji: Vec<EmojiSection>,
    page: usize,
    swiped: f32,
}

/// The layout, level, latch, modifiers and whether there is a key for emoji.
type Drawn = (String, String, bool, Vec<u32>, bool);

impl Content for Osk {
    fn shown(&mut self) -> &mut bool {
        &mut self.shown
    }
}

impl Osk {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            host: PopupHost::default(),
            keys: None,
            drawn: None,
            up: false,
            shown: false,
            held: None,
            popup: None,
            emoji: Vec::new(),
            page: 0,
            swiped: 0.0,
        }
    }

    pub fn set(&mut self, session: Arc<Session>) {
        let old = std::mem::replace(&mut self.session, session);
        let (old, new) = (&old.input.keyboard, &self.session.input.keyboard);
        let (visible, pulled) = (new.visible, new.pulled.is_some());
        if self.keys.is_none() && (visible || pulled) {
            tuna_osk::register_layouts();
            let (purpose, hints, _) = new.field;
            self.keys = Keyboard::new(&new.group, Purpose::from_wire(purpose), hints);
            if self.keys.is_none() {
                eprintln!("runa-tuna: no layout for an on-screen keyboard");
            }
        }
        let Some(keys) = &mut self.keys else { return };
        if new.group != old.group {
            keys.set_group(&new.group);
        }
        if new.field != old.field {
            let (purpose, hints, _) = new.field;
            keys.set_content(Purpose::from_wire(purpose), hints);
        }
        if new.shift != old.shift {
            keys.set_auto_shift(new.shift.1);
        }
        if visible && !self.up {
            keys.opened();
        }
        if !visible && self.up {
            let effects = keys.closed();
            self.held = None;
            self.close();
            self.apply(effects, None);
        }
        self.up = visible;
        self.redraw();
    }

    /// Forgets what belonged to keys that are no longer there.
    fn redraw(&mut self) {
        let Some(keys) = &mut self.keys else { return };
        let drawn = (
            keys.layout().name.clone(),
            keys.level_name().to_owned(),
            keys.latched(),
            keys.modifiers().to_vec(),
            keys.emoji_visible(),
        );
        if self.drawn.as_ref() != Some(&drawn) {
            self.drawn = Some(drawn);
            keys.keys_rebuilt();
            self.close();
        }
    }

    fn close(&mut self) {
        if let Some(id) = self.popup.take() {
            self.host.dismiss(id, PopupDismissReason::Programmatic);
        }
    }

    /// `at` is the key these come from.
    fn apply(&mut self, effects: Vec<Effect>, at: Option<Rect4>) {
        let mut typed = Vec::new();
        for effect in effects {
            match effect {
                Effect::Hide => self.cmds.send(Cmd::Input(Request::HideKeyboard)),
                Effect::LanguageMenu => at.into_iter().for_each(|at| self.languages(at)),
                Effect::ToggleEmoji => {
                    self.page = 0;
                    if self.emoji.is_empty() {
                        self.emoji = emoji_sections();
                    }
                }
                effect => typed.extend(compositor_input(effect).into_iter().map(Typed)),
            }
        }
        if !typed.is_empty() {
            self.cmds.send(Cmd::Input(Request::Type(typed)));
        }
    }

    fn release(&mut self, key: KeyRef, at: Rect4) {
        self.held = None;
        self.close();
        let effects = self.keys.as_mut().map(|k| k.release(key));
        self.apply(effects.unwrap_or_default(), Some(at));
        self.redraw();
    }

    fn hold(&mut self, key: KeyRef, at: Rect4) {
        let Some(keys) = &mut self.keys else { return };
        let more = keys
            .level()
            .rows
            .get(key.row)
            .and_then(|r| r.get(key.index));
        let more = more.map(|k| k.extended().to_vec()).unwrap_or_default();
        let effects = keys.long_press(key);
        if !effects.is_empty() {
            self.held = Some(key);
        }
        self.apply(effects, Some(at));
        match more.is_empty() {
            true => self.redraw(),
            false => self.more(more, at),
        }
    }

    /// Lifting the finger doesn't press a key that was held for long.
    fn lift(&mut self, at: Rect4) {
        if let Some(key) = self.held {
            self.release(key, at);
        }
    }

    /// Types what was picked in a popup or on a page of emoji.
    fn pick(&mut self, text: &str) {
        self.close();
        let effects = self.keys.as_mut().map(|k| match k.emoji_active() {
            true => k.emoji(text),
            false => k.extended(text),
        });
        self.apply(effects.unwrap_or_default(), None);
        self.redraw();
    }

    /// Shows the other characters of a key over it.
    fn more(&mut self, keys: Vec<String>, at: Rect4) {
        let count = keys.len() as f32;
        let size = (
            count * (at[2] + 8.0) + (count - 1.0) * 8.0 + 2.0 * (13.0 + SHADOW),
            at[3] + 2.0 * (13.0 + SHADOW),
        );
        let what = More::Keys(keys, (at[2], at[3]));
        self.open("More Characters", at, size, what);
    }

    fn languages(&mut self, at: Rect4) {
        let input = &self.session.input;
        let rows: Vec<_> = input
            .sources
            .iter()
            .map(|s| (s.name.clone(), s.current))
            .collect();
        let height = (rows.len() + 1) as f32 * LANGUAGE_ROW + shell::WINDOW_MENU_LINE;
        let around = 2.0 * (7.0 + SHADOW);
        let size = (LANGUAGE_WIDTH + around, height + around);
        self.open("Languages", at, size, More::Languages(rows));
    }

    fn open(&mut self, label: &'static str, at: Rect4, size: (f32, f32), what: More) {
        self.close();
        let at = [at[0], at[1] + self.words(), at[2], at[3]];
        let size = (size.0, size.1 + ARROW.1);
        let arrow = points_at(at, size.0, self.session.screen.0);
        let place = match what {
            More::Keys(..) => over_marked(at, size),
            More::Languages(_) => over(at, size),
        };
        let spec = PopupSpec::new(place)
            .label(label)
            // The text field keeps the keyboard.
            .grab(PopupGrabPolicy::None)
            .dismiss_on_outside_click(false)
            .dismiss_on_parent_deactivate(false);
        let make = |sender| MoreState {
            what,
            arrow,
            sender,
            shown: false,
        };
        match self.host.open_stateful(&spec, make, more_view) {
            PopupOutcome::Native(handle) => self.popup = Some(handle.id()),
            PopupOutcome::FallbackInWindow(why) => eprintln!("runa-tuna: no popup: {why:?}"),
        }
    }

    /// How much of the surface the words over the keys take.
    fn words(&self) -> f32 {
        let words = &self.session.input.keyboard.words;
        words.as_ref().map_or(0.0, |_| suggestions::height())
    }

    // Emoji.

    /// How many columns and rows of emoji there are, over the row of sections.
    fn emoji_grid(&self) -> (usize, usize) {
        let ratio = self
            .keys
            .as_ref()
            .map(|k| place(k.level(), k.emoji_visible()).1);
        let (columns, rows) = ratio.unwrap_or((10.0, 4.0));
        let rows = (rows as usize).saturating_sub(1);
        ((columns as usize).max(1), rows.max(1))
    }

    fn pages(&self) -> Vec<EmojiPage> {
        let (columns, rows) = self.emoji_grid();
        emoji_pages(&self.emoji, columns * rows)
    }

    fn turn(&mut self, on: bool) {
        let count = self.pages().len();
        if count > 0 {
            self.page = (self.page + if on { 1 } else { count - 1 }) % count;
        }
    }

    fn section(&mut self, section: usize) {
        let first = |p: &EmojiPage| p.section == section && p.page == 0;
        self.page = self.pages().iter().position(first).unwrap_or(0);
    }

    fn letters(&mut self) {
        self.close();
        if let Some(keys) = &mut self.keys {
            keys.set_emoji_active(false);
        }
    }
}

/// Runs every turn of the loop: what is picked in the popups, and their closings.
pub fn poll(k: &mut Osk, _: f64, tx: &mut Tx) -> bool {
    let notes = k.host.poll_events();
    let actions = k.host.drain_actions();
    let _ = k.host.schedule_retry_wake(tx);
    let mut changed = false;
    for action in actions {
        let payload = action.payload().unwrap_or_default().to_owned();
        changed = true;
        match action.id() {
            KEY => k.pick(&payload),
            SOURCE => {
                k.close();
                if let Ok(index) = payload.parse() {
                    k.cmds.send(Cmd::Input(Request::Choose(index)));
                }
            }
            SETTINGS => {
                k.close();
                k.cmds.send(Cmd::Ask(Ask::Settings("keyboard")));
            }
            _ => {}
        }
    }
    for note in notes {
        if let PopupNotification::Placed { id, .. } = note {
            // The first frame has nothing in it: what is in that doesn't move.
            let shown = |m: &mut MoreState| m.shown = true;
            changed |= k.host.update_popup_state(id, shown);
        }
        if let PopupNotification::Dismissed { id, .. } = note
            && k.popup == Some(id)
        {
            k.popup = None;
            changed = true;
        }
    }
    changed
}

/// Where a popup of this width has its arrow, for it doesn't leave the screen with its key.
fn points_at(at: Rect4, width: f32, screen: f32) -> f32 {
    let middle = at[0] + at[2] / 2.0;
    let left = (middle - width / 2.0).clamp(0.0, (screen - width).max(0.0));
    let edge = SHADOW + CORNER + ARROW.0 / 2.0;
    (middle - left).clamp(edge, (width - edge).max(edge))
}

/// Over the middle of a key, with the popup's shadow on the key.
pub fn over(at: Rect4, size: (f32, f32)) -> PopupPlacement {
    PopupPlacement::new(PopupAnchorRect::from_array(at), size)
        .anchor(PopupAnchorEdge::Top)
        .gravity(PopupGravity::Top)
        .offset(0.0, SHADOW)
        .slide_x(true)
        .flip_y(false)
}

/// The same for other characters. The compositor, which draws popups on their way out, knows them by
/// their offset, and has them go as far as GNOME's.
fn over_marked(at: Rect4, size: (f32, f32)) -> PopupPlacement {
    let (x, y) = (SUBKEYS_OFFSET.0 as f32, SUBKEYS_OFFSET.1 as f32);
    let [left, top, width, height] = at;
    over([left, top + SHADOW - y, width, height], size).offset(x, y)
}

/// x, y, width and height on the surface.
pub type Rect4 = [f32; 4];

/// A key as it looks, over nothing: plain, for something else than a character, or on.
pub fn cap(key: String, name: &str, special: bool, on: bool, accent: Color) -> El {
    let (rest, hover, press) = match (on, special) {
        (true, _) => (accent, accent, accent),
        (_, true) => pick(
            (0x333333, 0x3e3e3e, 0x494949),
            (0x4d4d4d, 0x575757, 0x616161),
        )
        .srgb(),
        (_, false) => pick(
            (0x4d4d4d, 0x585858, 0x636363),
            (0x646464, 0x6e6e6e, 0x777777),
        )
        .srgb(),
    };
    let cap = row()
        .key(key)
        .role("button")
        .label(name.to_owned())
        .items_center()
        .justify_center()
        .radius(8.0)
        .fill(rest)
        .hover_fill(hover)
        .press_fill(press);
    // The line of high contrast takes the place of the shadow.
    match shell::look().high_contrast {
        true => shell::outlined(cap),
        false => cap.box_shadow(Shadow {
            y: 1.0,
            color: Color::BLACK.alpha(0.2),
            ..Shadow::default()
        }),
    }
}

trait Three {
    fn srgb(self) -> (Color, Color, Color);
}

impl Three for (u32, u32, u32) {
    fn srgb(self) -> (Color, Color, Color) {
        (
            Color::srgb(self.0),
            Color::srgb(self.1),
            Color::srgb(self.2),
        )
    }
}

pub fn letter(text: &str) -> El {
    shell::line(text, shell::type_scale(1.455, 700.0)).a11y_hidden()
}

pub fn accent(s: &Session) -> Color {
    hex(s.accent).unwrap_or(Color::srgb(0x3584e4))
}

/// Where keys of `ratio` columns to rows go on a surface: in its middle, as big as they fit.
fn fit(ratio: (f64, f64), size: (f32, f32)) -> Rect4 {
    let ratio = (ratio.0 / ratio.1.max(1.0)).max(0.1) as f32;
    let width = size.0.min((size.1 * ratio).ceil());
    let height = size.1.min((width / ratio).ceil());
    let left = ((size.0 - width) / 2.0).floor();
    [left, ((size.1 - height) / 2.0).floor(), width, height]
}

/// Where line `n` of `count` equal cells is in `size` pixels: like GTK's grid, the first cells get
/// the pixels that are left over.
fn line(n: i32, count: i32, size: f32) -> f32 {
    let (size, count) = (size as i32, count.max(1));
    (n * (size / count) + n.min(size % count)) as f32
}

/// The keys of a level with their places: `KeyContainer`'s grid.
pub fn level(keys: &Keyboard, size: (f32, f32)) -> Vec<(KeyRef, Rect4)> {
    let (placed, ratio) = place(keys.level(), keys.emoji_visible());
    let [x, y, width, height] = fit(ratio, size);
    let end = |at: f64, size: f64| cell(at) + cells(size);
    let columns = placed.iter().map(|p| end(p.left, p.width)).max();
    let rows = placed.iter().map(|p| end(p.top, p.height)).max();
    let (columns, rows) = (columns.unwrap_or(1), rows.unwrap_or(1));
    placed
        .iter()
        .map(|p| {
            let left = line(cell(p.left), columns, width);
            let right = line(end(p.left, p.width), columns, width);
            let top = line(cell(p.top), rows, height);
            let bottom = line(end(p.top, p.height), rows, height);
            let at = [
                x + left + GAP,
                y + top + GAP,
                right - left - 2.0 * GAP,
                bottom - top - 2.0 * GAP,
            ];
            let key = KeyRef {
                row: p.row,
                index: p.index,
            };
            (key, at)
        })
        .collect()
}

pub fn view(k: &Osk, cx: &mut Cx<Osk>) -> El {
    let size = cx.window_size();
    let board = &k.session.input.keyboard;
    let Some(keys) = k.keys.as_ref().filter(|_| k.shown) else {
        return el();
    };
    let over = k.words();
    let room = (size.0, size.1 - over);
    let content = match keys.emoji_active() {
        true => emoji(k, room),
        false => letters(k, keys, room),
    };
    let words = board.words.as_ref();
    let words = words.map(|words| suggestions::view(words, size.0));
    let card = el()
        .key("keyboard")
        .role("group")
        .label(tr_or("Screen Keyboard", "On-Screen Keyboard"))
        .size(size.0, size.1)
        .fill(Color::srgb(pick(0x2e2e33, 0x000000)))
        .hit()
        .child(el().w_full().h(1.0).fill(shell::tint(pick(0.02, 0.2))))
        .children(words)
        .child(el().absolute(0.0, over).child(content));
    let card = shell::behind(card, shell::glass().keyboard);
    match board.pulled.filter(|_| !board.visible) {
        Some(distance) => {
            let part = gesture_fraction(distance, size.1 as i32) as f32;
            el().size(size.0, size.1).child(
                card.absolute(0.0, size.1 * (1.0 - part))
                    .opacity(part.max(0.01)),
            )
        }
        None if shell::look().still || shell::look().fades_only => shell::fading(card),
        None => {
            let curve = shell::tween(SLIDE, shell::EASE_OUT_QUAD);
            card.transition(Transition::move_edge(Edge::Bottom))
                .transition_motion(curve, curve)
        }
    }
}

fn letters(k: &Osk, keys: &Keyboard, size: (f32, f32)) -> El {
    let accent = accent(&k.session);
    let name = keys.level_name();
    let caps = level(keys, size).into_iter().map(|(key, at)| {
        let what = &keys.level().rows[key.row][key.index];
        let cap = one(
            keys,
            what,
            format!("{name}-{}-{}", key.row, key.index),
            accent,
        );
        cap.size(at[2], at[3])
            .absolute(at[0], at[1])
            .on_press(move |k: &mut Osk| k.release(key, at))
            // Its end comes however the finger leaves, which a held key must not miss.
            .on_long_press_drag(
                move |k: &mut Osk, drag: &mut Drag, _: &mut Tx| match drag.phase {
                    Phase::Down => k.hold(key, at),
                    Phase::Up => k.lift(at),
                    Phase::Move => {}
                },
            )
    });
    el().size(size.0, size.1).absolute(0.0, 0.0).children(caps)
}

/// The face of a key.
pub fn one(keys: &Keyboard, key: &Key, id: String, accent: Color) -> El {
    let latched = is_shift_key(key) && keys.latched();
    let modifier =
        key.action == Some(Action::Modifier) && key.keyval.is_some_and(|k| keys.modifier_active(k));
    let special = key.action.is_some() || key.keyval.is_some();
    let on = latched || modifier;
    let cap = cap(id, &key_name(key, latched), special, on, accent);
    let icon = match latched {
        true => Some("osk-caps-lock-symbolic"),
        false => key.icon_name.as_deref(),
    };
    match (icon, key.label.as_deref().or(key.commit_string())) {
        (Some(icon), _) => cap.child(symbolic(icon, ICON, shell::tint(1.0))),
        (None, Some(text)) => cap.child(letter(text)),
        (None, None) => cap,
    }
}

/// GNOME's emoji: pages of them, and a row with a key for each section.
fn emoji(k: &Osk, size: (f32, f32)) -> El {
    let accent = accent(&k.session);
    let (columns, rows) = k.emoji_grid();
    let ratio = k.keys.as_ref().map(|k| place(k.level(), true).1);
    let [left, top, width, height] = fit(ratio.unwrap_or((11.5, 4.0)), size);
    // The sections get a third, the emoji share what the dots leave.
    let below = height / 3.0;
    let down = (height - below - DOTS) / rows as f32;
    let pages = k.pages();
    let Some(page) = pages.get(k.page.min(pages.len().saturating_sub(1))) else {
        return el();
    };
    let across = width / columns as f32;
    let shown = &k.emoji[page.section].keys[page.start..page.end];
    let faces = shown.iter().enumerate().map(|(i, face)| {
        let at = [
            left + (i % columns) as f32 * across + GAP,
            top + (i / columns) as f32 * down + GAP,
            across - 2.0 * GAP,
            down - 2.0 * GAP,
        ];
        let (text, more) = (face.label.clone(), face.variants.clone());
        let cap = row()
            .key(format!("emoji-{}", page.start + i))
            .role("button")
            .label(face.label.clone())
            .size(at[2], at[3])
            .absolute(at[0], at[1])
            .items_center()
            .justify_center()
            .radius(8.0)
            .hover_fill(Color::srgb(pick(0x585858, 0x6e6e6e)))
            .press_fill(Color::srgb(pick(0x636363, 0x777777)))
            .on_press(move |k: &mut Osk| k.pick(&text))
            .child(letter(&face.label));
        let cap = shell::outlined(cap);
        match more.is_empty() {
            true => cap,
            false => cap.on_long_press(move |k: &mut Osk, _, _| k.more(more.clone(), at)),
        }
    });
    let dots = (0..page.pages).filter(|_| page.pages > 1).map(|i| {
        let on = i == page.page;
        let size = if on { 8.0 } else { 5.0 };
        el().size(size, size)
            .mx((8.0 - size) / 2.0)
            .radius(size / 2.0)
            .fill(shell::tint(if on { 1.0 } else { 0.5 }))
    });
    let dots = row()
        .size(width, DOTS)
        .absolute(left, top + rows as f32 * down)
        .items_center()
        .justify_center()
        .gap(12.0)
        .a11y_hidden()
        .children(dots);
    // The first key is one and a half as wide.
    let part = width / ((k.emoji.len() + 1) as f32 * KEY_SIZE as f32 + 3.0);
    let place = |e: El, from: usize, cells: usize| {
        e.size(cells as f32 * part - 2.0 * GAP, below - 2.0 * GAP)
            .absolute(left + from as f32 * part + GAP, top + height - below + GAP)
    };
    let back = cap("letters".into(), "ABC", true, false, accent)
        .on_press(Osk::letters)
        .child(letter("ABC"));
    let sections = k.emoji.iter().enumerate().map(|(i, section)| {
        let on = i == page.section;
        let key = cap(format!("section-{i}"), &section.label, false, on, accent)
            .on_press(move |k: &mut Osk| k.section(i))
            .child(letter(&section.label));
        place(key, 3 + 2 * i, 2)
    });
    let hide = cap("hide".into(), "Hide Keyboard", true, false, accent)
        .on_press(|k: &mut Osk| k.cmds.send(Cmd::Input(Request::HideKeyboard)))
        .child(symbolic("osk-hide-symbolic", ICON, shell::tint(1.0)));
    el().size(size.0, size.1)
        .absolute(0.0, 0.0)
        .on_wheel(|k: &mut Osk, e: WheelEvent, _| {
            let way = if e.dx == 0.0 { e.dy } else { e.dx };
            k.swiped = if e.precise {
                k.swiped + way
            } else {
                way.signum() * 60.0
            };
            if k.swiped.abs() >= 60.0 {
                k.turn(k.swiped < 0.0);
                k.swiped = 0.0;
            }
            true
        })
        .children(faces)
        .child(dots)
        .child(place(back, 0, 3))
        .children(sections)
        .child(place(hide, 3 + 2 * k.emoji.len(), 2))
}

/// What a popup over a key offers.
enum More {
    /// Characters, each on a key of this size.
    Keys(Vec<String>, (f32, f32)),
    /// The input sources, and which is in use.
    Languages(Vec<(String, bool)>),
}

struct MoreState {
    what: More,
    /// Where the middle of its key is.
    arrow: f32,
    sender: PopupActionSender,
    /// False before its first frame.
    shown: bool,
}

fn more_view(m: &MoreState, _: &mut Cx<MoreState>) -> El {
    if !m.shown {
        return el();
    }
    let (ground, line) = match m.what {
        More::Keys(..) => pick((0x2e2e33, 0x44444a), (0x000000, 0x171717)),
        More::Languages(_) => pick((0x2e2e33, 0x44444a), (0x1a1a1a, 0x8c8c8c)),
    };
    let (ground, line) = (Color::srgb(ground), Color::srgb(line));
    let card = |padding: f32| {
        col()
            .role("group")
            .padding(padding)
            .radius(CORNER)
            .fill(ground)
            .border(1.0, line)
            .shadow(0.0, 12.0, Color::BLACK.alpha(0.1))
    };
    let card = match &m.what {
        More::Keys(keys, size) => {
            let none = Color::srgb(0);
            let keys = keys.iter().enumerate().map(|(i, text)| {
                cap(format!("more-{i}"), text, false, false, none)
                    .size(size.0, size.1)
                    .mx(4.0)
                    .on_press(m.sender.on_press_with(KEY, text.clone()))
                    .child(letter(text))
            });
            card(13.0).child(row().gap(8.0).children(keys))
        }
        More::Languages(sources) => {
            let rows = sources.iter().enumerate().map(|(i, (name, current))| {
                source_row(&format!("language-{i}"), name, None, *current)
                    .on_press(m.sender.on_press_with(SOURCE, i.to_string()))
            });
            let settings = plain_row("keyboard-settings", &tr("Keyboard Settings"))
                .on_press(m.sender.on_press_with(SETTINGS, ""));
            card(7.0)
                .w_full()
                .children(rows)
                .child(shell::window_menu_line())
                .child(settings)
        }
    };
    // It covers the card's line where it begins.
    let (left, right, tip) = (1.0, 1.0 + ARROW.0, (1.0 + ARROW.0 / 2.0, 1.0 + ARROW.1));
    let sides = vec![[left, 0.0], [tip.0, tip.1], [right, 0.0]];
    let arrow = Shape::new().fill(sides.clone(), ground).stroke_with(
        sides,
        false,
        1.0,
        LineCap::Butt,
        line,
    );
    let arrow = canvas(arrow)
        .key("arrow")
        .size(ARROW.0 + 2.0, ARROW.1 + 2.0)
        .ml(m.arrow - SHADOW - right / 2.0 - 0.5)
        .mt(-1.0)
        .a11y_hidden();
    let rise = match m.what {
        More::Keys(..) => SUBKEYS_RISE as f32,
        More::Languages(_) => RISE,
    };
    let popup = col()
        .w_full()
        .h_full()
        .padding(SHADOW)
        .child(card)
        .child(arrow);
    el().w_full()
        .h_full()
        .child(shell::rising(popup, rise).enter_in_instant())
}

/// A row for an input source, with a dot when it is the one in use.
pub fn source_row(key: &str, name: &str, short: Option<&str>, current: bool) -> El {
    let dot = match current {
        true => symbolic("ornament-dot-checked-symbolic", 16.0, shell::tint(1.0)),
        false => el().size(16.0, 16.0),
    };
    let row = menu_row(key, name)
        .role("menuitemradio")
        .checked(current)
        .child(dot)
        .child(
            shell::line(name, shell::body())
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden(),
        );
    match short {
        Some(short) => {
            let short = shell::line(short, shell::body()).color(shell::tint(0.55));
            row.child(short.a11y_hidden())
        }
        None => row,
    }
}

pub fn plain_row(key: &str, name: &str) -> El {
    menu_row(key, name)
        .role("menuitem")
        .pl(28.0)
        .child(shell::line(name, shell::body()).a11y_hidden())
}

pub fn menu_row(key: &str, name: &str) -> El {
    row()
        .key(key.to_owned())
        .label(name.to_owned())
        .focusable(true)
        .w_full()
        .h(shell::window_menu_row_height())
        .pl(6.0)
        .pr(12.0)
        .gap(6.0)
        .items_center()
        .radius(12.0)
        .hover_fill(Color::srgb(0x535359))
        .focus_fill(Color::srgb(0x535359))
}

#[cfg(test)]
impl Osk {
    /// The names of the keys, in order.
    pub fn names(&self) -> Vec<String> {
        let keys = self.keys.as_ref().expect("there is a layout");
        let rows = keys.level().rows.iter().flatten();
        rows.map(|k| key_name(k, false)).collect()
    }

    /// The element of the key with this name.
    pub fn find(&self, name: &str) -> Option<String> {
        let keys = self.keys.as_ref()?;
        let level = level(keys, (1280.0, 266.0));
        let found = level.iter().find(|(key, _)| {
            let key = &keys.level().rows[key.row][key.index];
            key_name(key, false) == name
        });
        found.map(|(key, _)| format!("{}-{}-{}", keys.level_name(), key.row, key.index))
    }
}

#[cfg(test)]
mod arrow_tests {
    use super::points_at;

    #[test]
    fn the_arrow_is_over_its_key_at_the_edges_too() {
        let key = |x| [x, 0.0, 60.0, 50.0];
        // In the middle of the screen, in the middle of the popup.
        assert_eq!(points_at(key(600.0), 300.0, 1280.0), 150.0);
        // The popup stops at the edge, and its arrow goes on.
        assert_eq!(points_at(key(40.0), 300.0, 1280.0), 70.0);
        assert_eq!(points_at(key(1180.0), 300.0, 1280.0), 230.0);
        // It doesn't leave the straight part of the popup.
        assert_eq!(points_at(key(0.0), 300.0, 1280.0), 40.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The compositor tells the popups apart by this offset alone.
    #[test]
    fn more_characters_are_where_the_languages_would_be() {
        let (at, size) = ([400.0, 60.0, 60.0, 56.0], (300.0, 90.0));
        let (marked, usual) = (over_marked(at, size), over(at, size));
        assert_eq!(marked.get_offset(), (0.0, -1.0));
        assert_ne!(usual.get_offset(), (0.0, -1.0));
        let top = |p: PopupPlacement| p.anchor_rect().y() + p.get_offset().1;
        assert_eq!(top(marked), top(usual));
        assert_eq!(marked.anchor_rect().x(), usual.anchor_rect().x());
    }

    #[test]
    fn keys_are_lighter_and_have_a_line_with_high_contrast() {
        let drawn = |high_contrast| {
            shell::set_look(shell::Look {
                high_contrast,
                ..shell::Look::default()
            });
            let view = |_: &(), _: &mut Cx<()>| cap("a".into(), "a", false, false, Color::WHITE);
            let env = rune::Env::new(true, 1.0);
            let mut rt = rune::Runtime::new((), view, (60.0, 60.0), env);
            rt.frame(0.0);
            shell::set_look(shell::Look::default());
            let mut all = rt.elements().into_iter();
            let key = all.find(|e| e.key.as_deref() == Some("a")).expect("a key");
            (key.fill, key.border_color.filter(|line| line.a > 0.0))
        };
        assert_eq!(drawn(false), (Color::srgb(0x4d4d4d), None));
        let line = Some(shell::tint(0.4));
        assert_eq!(drawn(true), (Color::srgb(0x646464), line));
    }
}
