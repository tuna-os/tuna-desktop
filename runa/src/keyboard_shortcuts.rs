//! The list of all keyboard shortcuts. What is in it comes from the GTK shell's
//! [`shortcuts_overlay`], so both list the same.

use std::sync::Arc;

use adw::icon::symbolic;
use adw::shell;
use rune::*;
use tuna_shell_control::{MOD_ALT, MOD_CTRL, MOD_LOGO, MOD_SHIFT};

use crate::dialogs::over;
use crate::keysyms;
use crate::session::{Cmd, Cmds, Session};
use crate::shell_dbus;
use crate::shortcuts_overlay::{
    self, Category, Entry, TITLE, TOURS, empty_state, key_caps, visible,
};
use crate::words::tr;

pub use crate::shortcuts_overlay::NAMESPACE;

/// The card, where the screen has room for it, and what stays free around it.
const SIZE: (f32, f32) = (860.0, 580.0);
const MARGIN: f32 = 24.0;
const SIDEBAR: f32 = 230.0;

const MODIFIERS: [(u32, &str); 4] = [
    (MOD_LOGO, "Super"),
    (MOD_CTRL, "Ctrl"),
    (MOD_ALT, "Alt"),
    (MOD_SHIFT, "Shift"),
];

fn bits(mods: Mods) -> u32 {
    let all = [
        (mods.logo, MOD_LOGO),
        (mods.ctrl, MOD_CTRL),
        (mods.alt, MOD_ALT),
        (mods.shift, MOD_SHIFT),
    ];
    all.iter().filter(|(on, _)| *on).map(|(_, b)| b).sum()
}

const NOTE: &str = "Super+Shift+T switches the session between its layout and scroll mode's strip \
                    of columns; the marked shortcuts work only in scroll mode, or only in the \
                    Mosaic layout.";

pub struct KeyboardShortcuts {
    session: Arc<Session>,
    cmds: Cmds,
    pub shown: bool,
    pub edit: TextEdit,
    category: Category,
    /// The modifiers that are held, and those that were clicked.
    held: u32,
    chosen: u32,
}

impl KeyboardShortcuts {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            shown: false,
            edit: TextEdit::default(),
            category: Category::Popular,
            held: 0,
            chosen: 0,
        }
    }

    /// The last list stays while the surface goes away.
    pub fn set(&mut self, session: Arc<Session>) {
        if session.shortcuts.is_some() {
            self.session = session;
        }
    }

    pub fn open(&mut self, tx: &mut Tx) {
        self.edit = TextEdit::default();
        self.category = Category::Popular;
        (self.held, self.chosen) = (0, 0);
        tx.focus_when_shown("find", false);
    }

    pub fn hold(&mut self, mods: Mods, _: &mut Tx) {
        self.held = bits(mods);
    }

    /// Whether this is the key that opened the list. The compositor leaves it to whoever has the
    /// keyboard for itself. Shift is left out, as `<Super>question` is typed with it.
    fn is_own(&self, key: &KeyEvent) -> bool {
        let typed = match &key.key {
            Key::Text(text) => text.chars().next(),
            Key::Command(c) => Some(*c),
            _ => None,
        };
        let Some(typed) = typed.map(keysyms::of) else {
            return false;
        };
        let entries = self.session.shortcuts.iter().flat_map(|all| all.iter());
        entries
            .filter(|e| e.title == shortcuts_overlay::OWN_TITLE)
            .flat_map(|e| &e.accels)
            .filter_map(|a| shell_dbus::parse_accelerator(a))
            .any(|(sym, mods)| {
                mods != 0 && sym == typed && (mods ^ bits(key.mods)) & !MOD_SHIFT == 0
            })
    }

    /// Goes to the category above or below, as the arrows do in a list.
    fn step(&mut self, down: bool) {
        let all = Category::ALL;
        let at = all.iter().position(|c| *c == self.category).unwrap_or(0);
        let next = match down {
            true => (at + 1).min(all.len() - 1),
            false => at.saturating_sub(1),
        };
        self.category = all[next];
    }
}

pub fn key(k: &mut KeyboardShortcuts, key: &KeyEvent, _: &mut Tx) -> bool {
    match key.key {
        Key::Escape => k.cmds.send(Cmd::CloseShortcuts),
        _ if k.is_own(key) => k.cmds.send(Cmd::CloseShortcuts),
        _ => return false,
    }
    true
}

fn find_key(k: &mut KeyboardShortcuts, pressed: &KeyEvent, tx: &mut Tx) -> bool {
    match pressed.key {
        Key::Down | Key::Up if k.edit.text.trim().is_empty() => k.step(pressed.key == Key::Down),
        _ => return key(k, pressed, tx),
    }
    true
}

fn chord(accelerator: &str, lit: bool) -> Option<El> {
    let caps = key_caps(accelerator)?;
    let caps = caps.iter().map(|cap| shell::keycap(cap, lit));
    Some(row().gap(4.0).items_center().children(caps))
}

fn entry(e: &Entry, mods: u32, room: f32) -> El {
    let lit = e.uses(mods);
    let mut keys = row().gap(6.0).items_center().justify_end().flex_wrap();
    let tags = [(e.scroll_mode, "Scroll mode"), (e.mosaic, "Mosaic")];
    for (_, tag) in tags.iter().filter(|(only, _)| *only) {
        keys = keys.child(shell::chip(None, tag));
    }
    for gesture in &e.gestures {
        keys = keys.child(shell::chip(Some("input-touchpad-symbolic"), gesture));
    }
    for (i, chord) in e.accels.iter().filter_map(|a| chord(a, lit)).enumerate() {
        keys = keys.child(match i {
            0 => chord,
            // It stays with its keys when they go on another line.
            _ => row()
                .gap(6.0)
                .items_center()
                .child(shell::line("or", shell::body()).color(shell::tint(0.55)))
                .child(chord),
        });
    }
    let title = text(e.title.clone())
        .font(shell::body())
        .color(shell::tint(1.0))
        .wrap()
        .min_w(120.0)
        .grow(1.0);
    row()
        .key(format!("shortcut-{:?}-{}", e.category, e.title))
        .role("listitem")
        .label(e.title.clone())
        .description(e.spoken())
        .w_full()
        .px(12.0)
        .py(8.0)
        .min_h(50.0)
        .gap(6.0)
        .items_center()
        .opacity(if mods != 0 && !lit { 0.45 } else { 1.0 })
        .child(title.a11y_hidden())
        .child(keys.max_w(room * 0.72).a11y_hidden())
}

fn list(title: &str, first: bool, note: bool, rows: impl Iterator<Item = El>) -> El {
    let mut part = col()
        .w_full()
        .gap(12.0)
        .mt(if first { 0.0 } else { 12.0 })
        .child(shell::line(title, shell::bold()));
    if note {
        let note = text(NOTE).font(shell::body()).color(shell::tint(0.55));
        part = part.child(note.w_full().wrap());
    }
    part.child(shell::boxed_list(&format!("list-{title}"), title, rows))
}

fn results(k: &KeyboardShortcuts, all: &[Entry], room: f32) -> El {
    let shown = visible(all, k.category, &k.edit.text);
    let mods = k.held | k.chosen;
    let page = col()
        .key("results")
        .w_full()
        .gap(12.0)
        .px(18.0)
        .pt(12.0)
        .pb(18.0);
    if shown.is_empty() {
        let (title, hint) = empty_state(&k.edit.text, k.session.tours);
        let words = text(hint.clone()).font(shell::body()).wrap();
        let none = shell::placeholder("edit-find-symbolic", title)
            .child(words.color(shell::tint(0.45)).mt(6.0))
            .role("status")
            .label(title)
            .description(hint);
        return page.child(none);
    }
    if k.edit.text.trim().is_empty() {
        let rows = shown.iter().map(|e| entry(e, mods, room));
        let note = k.category == Category::Tiling;
        return page.child(list(k.category.title(), true, note, rows));
    }
    // What a search finds goes under the categories it is from.
    let mut first = true;
    let parts = Category::ALL.into_iter().filter_map(|category| {
        let mut of = shown.iter().filter(|e| e.category == category).peekable();
        of.peek()?;
        let rows = of.map(|e| entry(e, mods, room));
        let note = category == Category::Tiling;
        Some(list(
            category.title(),
            std::mem::take(&mut first),
            note,
            rows,
        ))
    });
    page.children(parts.collect::<Vec<_>>())
}

pub fn view(k: &KeyboardShortcuts, cx: &mut Cx<KeyboardShortcuts>) -> El {
    shell::focus_ring(cx);
    let Some(all) = k.session.shortcuts.as_ref().filter(|_| k.shown) else {
        return el();
    };
    let screen = k.session.screen;
    let width = SIZE.0.min(screen.0 - 2.0 * MARGIN);
    let height = SIZE.1.min(screen.1 - 2.0 * MARGIN);

    let field = text_input(&k.edit, shell::body())
        .key("find")
        .label("Search shortcuts")
        .single_line()
        .grow(1.0)
        .color(shell::tint(0.98))
        .placeholder("Search shortcuts", shell::tint(0.5))
        .on_edit(|k: &mut KeyboardShortcuts| &mut k.edit)
        .on_key_preview(find_key);
    let close = shell::message_button("close", &tr("Close"), "window-close-symbolic")
        .on_press(|k: &mut KeyboardShortcuts| k.cmds.send(Cmd::CloseShortcuts));
    let header = row()
        .w_full()
        .px(18.0)
        .py(12.0)
        .gap(12.0)
        .items_center()
        .child(shell::line(TITLE, shell::large(800.0)).grow(1.0))
        .child(
            shell::field()
                .w(260.0)
                .child(symbolic("edit-find-symbolic", 16.0, shell::tint(0.7)))
                .child(field),
        )
        .child(close);

    let hint = text("Hold or select a modifier to see its shortcuts")
        .font(shell::body())
        .color(shell::tint(0.55))
        .wrap()
        .grow(1.0);
    let caps = MODIFIERS.iter().map(|(bit, name)| {
        let bit = *bit;
        let label = format!("Show shortcuts using {name}");
        shell::keycap_toggle(
            &format!("modifier-{name}"),
            &label,
            name,
            k.chosen & bit != 0,
            (k.chosen | k.held) & bit != 0,
        )
        .on_press(move |k: &mut KeyboardShortcuts| k.chosen ^= bit)
    });
    let modifiers = row()
        .w_full()
        .px(18.0)
        .pb(12.0)
        .gap(6.0)
        .items_center()
        .child(hint)
        .children(caps);

    let categories = Category::ALL.into_iter().map(|category| {
        let key = format!("category-{category:?}");
        let on = category == k.category;
        shell::sidebar_row(&key, category.title(), category.icon(), on)
            .on_press(move |k: &mut KeyboardShortcuts| k.category = category)
    });
    let sidebar = col()
        .key("categories")
        .role("tablist")
        .label("Categories")
        .w(SIDEBAR)
        .h_full()
        .padding(6.0)
        .gap(2.0)
        .children(categories)
        .scroll(ScrollSpec::default());
    let room = width - SIDEBAR - 1.0 - 36.0;
    let found = col()
        .key("found")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(results(k, all, room))
        .scroll(ScrollSpec::default());
    let body = row()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(sidebar)
        .child(shell::rule(true))
        .child(found);
    // Scrolling's tour is the last, where Shift+Tab from the search goes.
    let tours = TOURS.map(|(layout, title, _)| {
        shell::tour_button(&format!("tour-{layout:?}"), title, title)
            .on_press(move |k: &mut KeyboardShortcuts| k.cmds.send(Cmd::TourFromShortcuts(layout)))
    });
    let footer = row()
        .key("tours")
        .w_full()
        .px(18.0)
        .py(9.0)
        .gap(6.0)
        .justify_end()
        .flex_wrap()
        .children(tours);
    let footer = k.session.tours.then_some([shell::rule(false), footer]);
    let card = crate::direction::read(shell::window_card(TITLE))
        .size(width, height)
        .child(header)
        .child(modifiers)
        .child(shell::rule(false))
        .child(body)
        .children(footer.into_iter().flatten())
        .modal(true, |k: &mut KeyboardShortcuts| {
            k.cmds.send(Cmd::CloseShortcuts);
        });
    over(screen, shell::modal_shade(screen.0, screen.1), card)
}
