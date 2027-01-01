//! What there is to see of input sources and input methods besides the menu in the bar: the
//! switcher of Super+Space and the candidates of an input method.

use std::sync::Arc;

use adw::icon::symbolic;
use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;
use tuna_shell_control::{
    IBUS_CANDIDATES_NAMESPACE, MOD_ALT, MOD_CTRL, MOD_LOGO, MOD_SHIFT, OSK_NAMESPACE,
};

use crate::ibus::Candidates;
use crate::ibus_lookup::{Page, place};
use crate::input::{Request, Switcher};
use crate::keyboard::{self, Osk};
use crate::session::{Cmd, Cmds, Session};
use crate::surfaces::{Moving, Shown, layer, regions};
use crate::words::trs_or;

/// The namespace the GTK shell gives it too.
const SWITCHER: &str = "tuna-input-source-switcher";
/// A source's short name is this big, in a square this wide.
const SYMBOL_POINTS: f32 = 34.0;
const SYMBOL: f32 = 96.0;
/// Around the switcher's card, for its shadow.
const AROUND: f32 = 16.0;
/// Around the candidates, for theirs.
const SHADOW: f32 = 6.0;

/// The surfaces of input, which follow the session.
pub struct Surfaces {
    switcher: Shown<Chooser>,
    candidates: Shown<Picker>,
    keyboard: Moving<Osk>,
}

impl Surfaces {
    pub fn new(app: &mut App<()>, cmds: &Cmds) -> Self {
        let switcher = app.overlay(
            layer(
                SWITCHER,
                (1280.0, switcher_height()),
                ScreenEdge::Top,
                switcher,
            )
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore)
            .options(OverlayOptions {
                keys: KeyPolicy::Exclusive,
                ..regions()
            })
            .on_key(switcher_key)
            .on_focus(|c: &mut Chooser, on, tx| c.focus(on, held(tx.mods())))
            .poll(|c: &mut Chooser, _, tx| {
                c.hold(held(tx.mods()));
                false
            }),
            Chooser::new(cmds.clone()),
        );
        let candidates = app.overlay(
            layer(
                IBUS_CANDIDATES_NAMESPACE,
                (1.0, 1.0),
                ScreenEdge::Top,
                candidates,
            )
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore)
            .sizing(ContentSizing::Fit)
            // The text field keeps the keyboard while a candidate is clicked.
            .options(OverlayOptions {
                keys: KeyPolicy::None,
                ..Default::default()
            }),
            Picker::new(cmds.clone()),
        );
        let own = candidates.clone();
        candidates.update(move |p: &mut Picker, _| p.surface = Some(own));
        let board = app.overlay(
            layer(
                OSK_NAMESPACE,
                (1280.0, 266.0),
                ScreenEdge::Bottom,
                keyboard::view,
            )
            .wayland_layer(WaylandLayer::Overlay)
            .span_edge(true)
            .options(OverlayOptions {
                keys: KeyPolicy::None,
                ..regions()
            })
            .poll(keyboard::poll),
            Osk::new(cmds.clone()),
        );
        let parent = board.clone();
        board.update(move |k: &mut Osk, _| k.host.bind_overlay(&parent));
        crate::a11y::name(&switcher, "Input Sources");
        crate::a11y::name(&candidates, "Input Method");
        crate::a11y::name(&board, trs_or("Screen Keyboard", "On-Screen Keyboard"));
        Self {
            switcher: Shown::new(switcher),
            candidates: Shown::new(candidates),
            keyboard: Moving::new(board, keyboard::SLIDE),
        }
    }

    pub fn set(&self, s: &Arc<Session>) {
        let input = &s.input;
        let on = !s.locked && input.switcher.is_some();
        if on {
            let next = s.clone();
            let handle = &self.switcher.handle;
            handle.update(move |c: &mut Chooser, tx| c.set(next, held(tx.mods())));
            let height = switcher_height();
            handle.set_placement(Some(OverlayPlacement::Rect {
                x: 0.0,
                y: ((s.screen.1 - height) / 2.0).floor(),
                width: s.screen.0,
                height,
            }));
            handle.resize((s.screen.0, height));
        }
        if self.switcher.set(on) {
            self.switcher.handle.request_keys();
        }

        let on = !s.locked && input.candidates.is_some();
        if on {
            let next = s.clone();
            let handle = &self.candidates.handle;
            handle.update(move |p: &mut Picker, _| p.set(next));
        }
        self.candidates.set(on);

        // It has to hear that it goes away, to let go of what is held.
        let next = s.clone();
        let handle = &self.keyboard.handle;
        handle.update(move |k: &mut Osk, _| k.set(next));
        handle.resize((s.screen.0, keyboard::height(s.screen)));
        self.keyboard
            .set(!s.locked && (input.keyboard.visible || input.keyboard.pulled.is_some()));
        if s.locked {
            self.keyboard.drop_now();
        }
    }
}

// The switcher.

pub struct Chooser {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    /// The modifiers last told of.
    held: u32,
    focused: bool,
    /// What it asks is for this one of the switchers, whose number that is.
    wrap: fn(Request) -> Cmd,
    number: fn(&Session) -> Option<u32>,
}

impl Chooser {
    pub fn new(cmds: Cmds) -> Self {
        let number = |s: &Session| s.input.switcher.as_ref().map(|s| s.number);
        Self::of(cmds, Cmd::Input, number)
    }

    pub fn of(cmds: Cmds, wrap: fn(Request) -> Cmd, number: fn(&Session) -> Option<u32>) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            held: 0,
            focused: false,
            wrap,
            number,
        }
    }

    pub fn ask(&self, request: Request) {
        self.cmds.send((self.wrap)(request));
    }

    pub fn focus(&mut self, on: bool, mods: u32) {
        self.focused = on;
        if on {
            self.held = mods;
            self.ask(Request::Focused(mods));
        }
    }

    /// Two switchers in quick succession may share the keyboard's one arrival, and the second
    /// has to hear of it too.
    pub fn set(&mut self, session: Arc<Session>, mods: u32) {
        let another = (self.number)(&self.session) != (self.number)(&session);
        self.session = session;
        if another && self.focused {
            self.focus(true, mods);
        }
    }

    /// Letting go of the modifier picks, so the session has to know when that is.
    pub fn hold(&mut self, mods: u32) {
        if self.held != mods {
            self.held = mods;
            self.ask(Request::Held(mods));
        }
    }
}

/// As the compositor's keys have them.
pub fn held(mods: Mods) -> u32 {
    [
        (mods.shift, MOD_SHIFT),
        (mods.ctrl, MOD_CTRL),
        (mods.alt, MOD_ALT),
        (mods.logo, MOD_LOGO),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, bit)| bit)
    .sum()
}

pub fn switcher_key(c: &mut Chooser, key: &KeyEvent, _: &mut Tx) -> bool {
    let request = match &key.key {
        Key::Left => Request::Step(true),
        Key::Right => Request::Step(false),
        Key::Escape | Key::Tab => Request::Cancel,
        Key::Enter => Request::Pick,
        Key::Text(text) if text == " " => Request::Pick,
        // It is modal: nothing else gets the key either.
        _ => return true,
    };
    c.ask(request);
    true
}

/// How high an [`item`] with a picture of this size is.
pub fn item_height(picture: f32) -> f32 {
    6.0 + picture + 6.0 + shell::body().line_height + 6.0
}

/// One of the things to choose from: a picture over its name.
pub fn item(key: &str, name: &str, picture: El, on: bool) -> El {
    col()
        .key(key.to_owned())
        .role("option")
        .label(name.to_owned())
        .a11y_selected(on)
        .padding(6.0)
        .gap(6.0)
        .items_center()
        .radius(16.0)
        .fill(shell::tint(if on { 0.2 } else { 0.0 }))
        .child(picture)
        .child(shell::line(name, shell::body()).a11y_hidden())
}

pub(crate) fn switcher_height() -> f32 {
    // The card's border and padding.
    item_height(SYMBOL) + 2.0 * (13.0 + AROUND)
}

pub fn switcher(c: &Chooser, cx: &mut Cx<Chooser>) -> El {
    shell::focus_ring(cx);
    let shown = c.session.input.switcher.as_ref().filter(|s| s.shown);
    let Some(Switcher { items, chosen, .. }) = shown else {
        return el();
    };
    let symbol = shell::type_scale(SYMBOL_POINTS / 11.0, 400.0);
    let cells = items.iter().enumerate().map(|(i, (name, short))| {
        let square = row()
            .size(SYMBOL, SYMBOL)
            .items_center()
            .justify_center()
            .child(shell::line(short, symbol).a11y_hidden());
        item(&format!("source-{i}"), name, square, i == *chosen)
    });
    let card = shell::switcher()
        .key("sources")
        .role("listbox")
        .label("Switch Input Source")
        .hit()
        .child(row().gap(shell::SWITCHER_GAP).children(cells));
    row()
        .w_full()
        .h_full()
        .padding(AROUND)
        .justify_center()
        .child(card)
}

// Candidates.

pub struct Picker {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    /// `None` in tests.
    surface: Option<OverlayHandle<Picker>>,
    /// Of the card.
    size: (f32, f32),
    at: Option<(Option<DisplayId>, i32, i32)>,
    /// How far a touchpad has gone towards the next candidate.
    scrolled: f32,
}

impl Picker {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            surface: None,
            size: (0.0, 0.0),
            at: None,
            scrolled: 0.0,
        }
    }

    fn set(&mut self, session: Arc<Session>) {
        self.session = session;
        self.follow();
    }

    /// Puts the card under the text cursor, or over it where there is no room.
    fn follow(&mut self) {
        let (Some(surface), Some(c)) = (&self.surface, &self.session.input.candidates) else {
            return;
        };
        let (x, y, ..) = c.cursor;
        let Some((monitor, id)) = monitor_of((x, y)) else {
            return;
        };
        let size = (self.size.0.ceil() as i32, self.size.1.ceil() as i32);
        let (x, y) = place(c.cursor, monitor, size);
        let at = Some((id.clone(), x, y));
        if self.at == at {
            return;
        }
        let target = id.clone().map_or(DisplayTarget::Primary, DisplayTarget::Id);
        surface.set_display(target);
        surface.set_placement(Some(OverlayPlacement::Rect {
            x: (x as f32 - SHADOW).max(0.0),
            y: (y as f32 - SHADOW).max(0.0),
            width: self.size.0 + 2.0 * SHADOW,
            height: self.size.1 + 2.0 * SHADOW,
        }));
        self.at = at;
    }

    fn ask(&self, request: Request) {
        self.cmds.send(Cmd::Input(request));
    }

    fn scroll(&mut self, e: &WheelEvent) {
        // A notch of a wheel is one candidate.
        const STEP: f32 = 40.0;
        self.scrolled = match e.precise {
            true => self.scrolled + e.dy,
            false => STEP.copysign(e.dy),
        };
        if e.dy != 0.0 && self.scrolled.abs() >= STEP {
            self.ask(Request::Cursor(self.scrolled > 0.0));
            self.scrolled = 0.0;
        }
    }
}

/// Where a monitor is among all of them, as the compositor counts.
fn bounds(d: &Display) -> Bounds {
    let [x, y, width, height] = d.native_bounds().map(|n| n.round() as i32);
    (x, y, width, height)
}

/// Where a monitor is among all: x, y, width and height.
type Bounds = (i32, i32, i32, i32);

/// The monitor with this point on it, or the first one.
fn monitor_of((x, y): (i32, i32)) -> Option<(Bounds, Option<DisplayId>)> {
    let mut all: Vec<_> = displays().into_iter().map(|d| (bounds(&d), d.id)).collect();
    let inside =
        |(m, _): &(Bounds, _)| (m.0..m.0 + m.2).contains(&x) && (m.1..m.1 + m.3).contains(&y);
    let found = all.iter().position(inside).unwrap_or(0);
    (found < all.len()).then(|| all.swap_remove(found))
}

/// The monitor with this point on it, and where the point is there. On the thread that knows the
/// displays.
pub fn on_monitor(at: (i32, i32)) -> (DisplayTarget, i32, i32) {
    let Some((monitor, id)) = monitor_of(at) else {
        return (DisplayTarget::Primary, at.0, at.1);
    };
    let target = id.map_or(DisplayTarget::Primary, DisplayTarget::Id);
    (target, at.0 - monitor.0, at.1 - monitor.1)
}

pub fn candidates(p: &Picker, _: &mut Cx<Picker>) -> El {
    let Some(c) = &p.session.input.candidates else {
        return el();
    };
    let Candidates {
        preedit,
        hint,
        page,
        ..
    } = c;
    let mut card = col()
        .key("candidates")
        .role("group")
        .label("Input Method Candidates")
        .padding(7.0)
        .gap(6.0)
        .radius(12.0)
        .fill(Color::srgb(0x36363a))
        .border(1.0, Color::srgb(0x424247))
        .shadow(2.0, 4.0, Color::BLACK.alpha(0.2))
        .on_layout(|p: &mut Picker, [_, _, width, height]| {
            p.size = (width, height);
            p.follow();
        });
    card = shell::behind(card, shell::glass().candidates);
    for text in [preedit, hint].into_iter().flatten() {
        card = card.child(shell::line(text, shell::body()));
    }
    if let Some(page) = page {
        card = card.child(area(p, page));
    }
    col().padding(SHADOW).child(card)
}

fn area(p: &Picker, page: &Page) -> El {
    let accent = hex(p.session.accent);
    let cells = page.candidates.iter().zip(&page.indexes).enumerate();
    let cells = cells.map(|(i, (text, index))| {
        let on = page.cursor == Some(i);
        let click = move |button| {
            move |p: &mut Picker, tx: &mut Tx| {
                let mods = held(tx.mods());
                p.ask(Request::Candidate(i as u32, button, mods));
            }
        };
        let right = click(3);
        let cell = row()
            .key(format!("candidate-{i}"))
            .role("option")
            .label(text.clone())
            .a11y_selected(on)
            .px(12.0)
            .py(6.0)
            .gap(6.0)
            .radius(8.0)
            .on_press(click(1))
            .on_secondary_press(move |p: &mut Picker, _, tx| right(p, tx))
            .child(
                shell::line(index, shell::body())
                    .color(Color::srgb(0x9b9b9d))
                    .a11y_hidden(),
            )
            .child(shell::line(text, shell::body()).a11y_hidden());
        match on {
            true => cell.fill(accent.unwrap_or(Color::srgb(0x3584e4))),
            false => cell.hover_fill(Color::srgb(0x4f4f54)),
        }
    });
    let (area, icons) = match page.vertical {
        true => (col(), ["go-up-symbolic", "go-down-symbolic"]),
        false => (row(), ["go-previous-symbolic", "go-next-symbolic"]),
    };
    let area = area
        .key("page")
        .role("listbox")
        .label("Candidates")
        .on_wheel(|p: &mut Picker, e: WheelEvent, _| {
            p.scroll(&e);
            true
        })
        .children(cells);
    let Some((back, on)) = page.buttons else {
        return area;
    };
    let button =
        |key: &str, label: &str, icon: &str, enabled: bool, back: bool, radii: [f32; 4]| {
            row()
                .key(key.to_owned())
                .role("button")
                .label(label.to_owned())
                .disabled(!enabled)
                .grow(1.0)
                .h(29.0)
                .px(6.0)
                .items_center()
                .justify_center()
                .corners(radii)
                .fill(Color::srgb(0x48484c))
                .hover_fill(Color::srgb(0x525256))
                .on_press(move |p: &mut Picker| p.ask(Request::Page(back)))
                .child(symbolic(
                    icon,
                    16.0,
                    shell::tint(if enabled { 1.0 } else { 0.5 }),
                ))
        };
    let (first, last) = ([8.0, 0.0, 0.0, 8.0], [0.0, 8.0, 8.0, 0.0]);
    let buttons = row()
        .child(button("back", "Previous Page", icons[0], back, true, first))
        .child(button("on", "Next Page", icons[1], on, false, last));
    area.child(match page.vertical {
        true => buttons.w_full().pt(12.0),
        false => buttons.pl(12.0),
    })
}
