//! What extensions show: their buttons in the top bar, their toggles, the menus of both and the
//! mark on the battery or the power button. See [`crate::ext`] for where it comes from.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use adw::shell;
use adw::style::standalone;
use rune::*;
use tuna_extension::broker::Contribution;
use tuna_extension::decoration::{Badge, Claim, Tone};
use tuna_extension::protocol::{IconTone, MenuItem, MenuItemKind};

use crate::ext::{Does, Item};
use crate::panel::{Menu, MenuState, Panel};
use crate::session::{Cmd, Session};

const PADDING: f32 = 6.0;
const NARROWEST: f32 = 210.0;
const WIDEST: f32 = 420.0;
const ICON: f32 = 16.0;
/// About as wide as the 24 letters the GTK shell's labels in the bar have.
const LABEL: f32 = 24.0 * 8.0;
/// How far the rows of a submenu are moved in.
const WITHIN: f32 = 18.0;
/// How wide a slider's track is at least.
const TRACK: f32 = 180.0;
const SEGMENT: (f32, f32) = (48.0, 34.0);
const RING: f32 = 48.0;
/// Between two rings.
const RINGS: f32 = 18.0;
const BAR: f32 = 8.0;
/// Around the text and the bar of a row that shows how far something is.
const BESIDE_BAR: f32 = 9.0 + 6.0 + BAR + 9.0;

/// The menu's rows are named so for [`Panel::unfold`].
const ROW: &str = "extension-row:";

/// The submenus that are open: their item and row.
pub type Open = BTreeSet<(u64, String)>;

/// What a menu knows of extensions.
#[derive(Default)]
pub struct Rows {
    /// The item in the top bar whose menu this is.
    pub of: Option<u64>,
    pub open: Open,
    /// Where the user has a slider that its extension hasn't heard of yet: the item's turn then,
    /// and the value.
    slid: BTreeMap<(u64, String), (u64, u8)>,
}

/// What the top bar knows of them.
#[derive(Default)]
pub struct Bar {
    /// Where their buttons are.
    at: BTreeMap<u64, [f32; 4]>,
    pub open: Open,
}

impl Bar {
    /// Forgets the items that are gone.
    pub fn keep(&mut self, s: &Session) {
        self.at.retain(|n, _| s.extensions.item(*n).is_some());
        self.open.retain(|(n, _)| s.extensions.item(*n).is_some());
    }

    /// Where the button of an item with a menu is.
    pub fn place(&self, s: &Session, n: u64) -> Option<[f32; 4]> {
        menu_items(s.extensions.item(n)?)?;
        self.at.get(&n).copied()
    }

    /// Opens a submenu, or closes it. False when `key` is no row of an extension.
    pub fn unfold(&mut self, key: &str) -> bool {
        let row = key.strip_prefix(ROW).and_then(|key| key.split_once(':'));
        let Some((n, row)) = row.and_then(|(n, row)| Some((n.parse().ok()?, row))) else {
            return false;
        };
        flip(&mut self.open, (n, row.to_owned()));
        true
    }
}

fn flip(open: &mut Open, row: (u64, String)) {
    if !open.remove(&row) {
        open.insert(row);
    }
}

/// The rows of an item's menu.
fn menu_items(item: &Item) -> Option<&[MenuItem]> {
    match &item.shows {
        Contribution::PanelMenu { items, .. } => Some(items),
        Contribution::Toggle { items, .. } if !items.is_empty() => Some(items),
        _ => None,
    }
}

pub fn has_menu(item: &Item) -> bool {
    menu_items(item).is_some()
}

// The top bar.

/// The button of an item in the top bar.
pub fn button(p: &Panel, n: u64) -> Option<El> {
    let item = p.session.extensions.item(n)?;
    let (icon, label, tooltip, tone) = match &item.shows {
        Contribution::Indicator {
            icon,
            label,
            tooltip,
            tone,
            ..
        }
        | Contribution::PanelMenu {
            icon,
            label,
            tooltip,
            tone,
            ..
        } => (icon, label, tooltip, *tone),
        _ => return None,
    };
    let name = [label, tooltip, &item.extension];
    let name = name.into_iter().find(|n| !n.is_empty())?;
    let open = p.is_open(Menu::Extension(n));
    let mut button = crate::panel::bar_button(&format!("extension-{n}"), name, 9.0, open)
        .on_layout(move |p: &mut Panel, at| _ = p.ext.at.insert(n, at))
        .child(match tint(tone, hex(p.session.accent)) {
            Some(tint) => shell::panel_tinted(icon, tint),
            None => shell::panel_icon(icon),
        });
    if let Some(tone) = tone.name() {
        // A tooltip that isn't its name already.
        let also = Some(tooltip).filter(|t| !label.is_empty() && !t.is_empty());
        button = button.description(match also {
            Some(also) => format!("{also}, {tone}"),
            None => tone.to_owned(),
        });
    }
    if !label.is_empty() {
        let label = shell::panel_text(label.clone()).max_w(LABEL);
        button = button.child(label);
    }
    if !tooltip.is_empty() && !open {
        button = button.help(tooltip.clone());
    }
    if !item.sensitive {
        return Some(button.disabled(true).opacity(0.5));
    }
    Some(match has_menu(item) {
        true => button
            .role("menu")
            .expanded(open)
            .on_press(move |p: &mut Panel, tx: &mut Tx| {
                p.toggle(Menu::Extension(n), false, tx);
            }),
        false => button.on_press(move |p: &mut Panel| {
            p.cmds.send(Cmd::Extension(Does::Press(n, false)));
        }),
    })
}

/// The colour of an icon that asks for attention: libadwaita's, on a dark ground.
pub fn tint(tone: IconTone, accent: Option<Color>) -> Option<Color> {
    let color = match tone {
        IconTone::Normal => return None,
        IconTone::Accent => accent.unwrap_or(Color::srgb(0x3584e4)),
        IconTone::Warning => Color::srgb(0xcd9309),
        IconTone::Error => Color::srgb(0xc01c28),
    };
    Some(standalone(color, true))
}

// Rows.

/// Which menu rows are in: they are a little lower in quick settings, as in the GTK shell.
#[derive(Clone, Copy, PartialEq)]
enum Within {
    Bar,
    Quick,
}

enum Line<'a> {
    Separator,
    Header(&'a MenuItem),
    /// Something to choose, or a submenu that is open or not.
    Row(&'a MenuItem, Option<bool>),
    Progress(&'a MenuItem),
    Slider(&'a MenuItem),
    Segments(Vec<&'a MenuItem>),
    Gauges(Vec<&'a MenuItem>),
}

/// The lines to draw, each with how many submenus it is in.
fn lines<'a>(items: &'a [MenuItem], open: &dyn Fn(&str) -> bool) -> Vec<(usize, Line<'a>)> {
    let mut all = Vec::new();
    add_lines(items, "", 0, open, &mut all);
    all
}

fn add_lines<'a>(
    items: &'a [MenuItem],
    parent: &str,
    depth: usize,
    open: &dyn Fn(&str) -> bool,
    all: &mut Vec<(usize, Line<'a>)>,
) {
    let mut rows = items.iter().filter(|i| i.parent == parent).peekable();
    while let Some(item) = rows.next() {
        let mut run = |kind| {
            let mut run = vec![item];
            while let Some(next) = rows.next_if(|i| i.kind == kind) {
                run.push(next);
            }
            run
        };
        let line = match item.kind {
            MenuItemKind::Separator => Line::Separator,
            MenuItemKind::Header => Line::Header(item),
            MenuItemKind::Progress => Line::Progress(item),
            MenuItemKind::Slider => Line::Slider(item),
            MenuItemKind::Segment => Line::Segments(run(MenuItemKind::Segment)),
            MenuItemKind::Gauge => Line::Gauges(run(MenuItemKind::Gauge)),
            MenuItemKind::Submenu => Line::Row(item, Some(open(&item.id))),
            MenuItemKind::Action
            | MenuItemKind::Check
            | MenuItemKind::Radio
            | MenuItemKind::Switch => Line::Row(item, None),
        };
        let unfolded = matches!(line, Line::Row(_, Some(true)));
        all.push((depth, line));
        if unfolded {
            add_lines(items, &item.id, depth + 1, open, all);
        }
    }
}

fn text_height(item: &MenuItem) -> f32 {
    let second = match item.subtitle.is_empty() {
        true => 0.0,
        false => shell::small(400.0).line_height,
    };
    shell::body().line_height + second
}

fn row_height(item: &MenuItem, within: Within) -> f32 {
    match within {
        Within::Bar => text_height(item) + 18.0,
        Within::Quick => text_height(item).max(shell::quick_row_height()),
    }
}

impl Line<'_> {
    fn height(&self, within: Within) -> f32 {
        match self {
            Self::Separator => shell::WINDOW_MENU_LINE,
            Self::Header(_) => shell::body().line_height + 6.0,
            Self::Row(item, _) => row_height(item, within),
            Self::Progress(item) => text_height(item) + BESIDE_BAR,
            Self::Slider(_) => shell::QUICK_SLIDER,
            Self::Segments(_) => SEGMENT.1,
            Self::Gauges(_) => 6.0 + RING + 4.0 + shell::body().line_height + 6.0,
        }
    }

    fn width(&self) -> f32 {
        let text = |item: &MenuItem| {
            let small = width(&item.subtitle) * 0.82;
            let icons = [&item.icon, &item.detail_icon].map(|i| match i.is_empty() {
                true => 0.0,
                false => ICON + 6.0,
            });
            let end = width(&item.detail) + icons.iter().sum::<f32>();
            // The paddings, and the mark or the arrow at the end.
            24.0 + width(&item.label).max(small) + end + 6.0 + ICON
        };
        match self {
            Self::Separator => 0.0,
            Self::Header(item) => 24.0 + width(&item.label),
            Self::Row(item, _) if item.kind == MenuItemKind::Switch => text(item) + 36.0,
            Self::Row(item, _) | Self::Progress(item) => text(item),
            Self::Slider(_) => 24.0 + ICON + 6.0 + TRACK,
            Self::Segments(all) => all.iter().map(|i| segment_width(i)).sum::<f32>() + 24.0,
            Self::Gauges(all) => all.len() as f32 * (RING + RINGS) + 24.0,
        }
    }
}

/// About how wide the words are: see `tray_view::width`.
fn width(words: &str) -> f32 {
    let wide = |c: char| if c.is_ascii() { 7.6 } else { 14.5 };
    words.chars().map(wide).sum::<f32>() * shell::look().text_scale
}

fn segment_width(item: &MenuItem) -> f32 {
    match item.icon.is_empty() {
        true => (width(&item.label) + 20.0).max(SEGMENT.0),
        false => SEGMENT.0,
    }
}

fn is_open(open: &Open, n: u64) -> impl Fn(&str) -> bool + '_ {
    move |row: &str| open.contains(&(n, row.to_owned()))
}

/// How big the menu of an item in the top bar is.
pub fn size(s: &Session, n: u64, open: &Open) -> (f32, f32) {
    let items = s.extensions.item(n).and_then(|i| menu_items(i));
    let (mut widest, mut height) = (NARROWEST, 0.0);
    for (depth, line) in lines(items.unwrap_or_default(), &is_open(open, n)) {
        height += line.height(Within::Bar);
        widest = (line.width() + depth as f32 * WITHIN).max(widest);
    }
    let (width, height) = shell::menu_size((widest.min(WIDEST), height), PADDING);
    (width, height.min(s.screen.1 - crate::panel::panel_height()))
}

/// How high a toggle's menu is in quick settings.
pub fn quick_height(item: &Item, open: &Open) -> f32 {
    let items = menu_items(item).unwrap_or_default();
    let lines = lines(items, &is_open(open, item.n));
    let rows = lines.iter().map(|(_, line)| line.height(Within::Quick));
    shell::quick_menu_height(0, 0, rows.sum())
}

/// The menu of an item in the top bar.
pub fn menu(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let item = m.ext.of.and_then(|n| m.session.extensions.item(n));
    let mut content = col().grow(1.0).min_h(0.0).directional_focus();
    if let Some(item) = item {
        content = content.children(rows(m, item, Within::Bar));
    }
    let content = shell::scrolling(content, "rows", 0.0);
    m.unfolding(shell::menu(20.0, PADDING, content))
}

// Quick settings.

/// A toggle, with the arrow that opens its menu when it has one.
pub fn toggle(m: &MenuState, item: &Arc<Item>, accent: Option<Color>) -> El {
    let Contribution::Toggle {
        title,
        subtitle,
        icon,
        active,
        tone,
        ..
    } = &item.shows
    else {
        return el();
    };
    let said = [Some(subtitle.as_str()), tone.name()];
    let said: Vec<&str> = said
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    // It has the accent colour behind its icon already when it is on.
    let tone = Some(*tone).filter(|t| !(*active && *t == IconTone::Accent));
    let look = shell::QuickToggle {
        key: &format!("extension-{}", item.n),
        title,
        subtitle: Some(subtitle.as_str()).filter(|s| !s.is_empty()),
        icon,
        on: *active,
        tint: tone.and_then(|tone| tint(tone, accent)),
    };
    let (n, on, sensitive) = (item.n, *active, item.sensitive);
    let press = |e: El| match sensitive {
        true => e
            .description(said.join(", "))
            .on_press(move |m: &mut MenuState| {
                m.cmds.send(Cmd::Extension(Does::Press(n, !on)));
            }),
        false => e.disabled(true),
    };
    let tile = match has_menu(item) {
        false => press(shell::quick_toggle(&look, accent)),
        true => {
            let key = item.tile();
            let open = m.unfolded.as_deref() == Some(&key);
            let (toggle, arrow) = shell::quick_halves(&look, open, accent);
            let arrow = match sensitive {
                true => m.unfolds(arrow, &key),
                false => arrow.disabled(true),
            };
            shell::quick_joined((press(toggle), arrow), on, accent)
        }
    };
    if sensitive { tile } else { tile.opacity(0.5) }
}

/// The menu of a toggle, below its row.
pub fn unfolded(m: &MenuState, item: &Item, accent: Option<Color>) -> El {
    let Contribution::Toggle {
        title,
        icon,
        menu_title,
        ..
    } = &item.shows
    else {
        return el();
    };
    let title = if menu_title.is_empty() {
        title
    } else {
        menu_title
    };
    let rows = col().children(rows(m, item, Within::Quick));
    shell::quick_menu(title, icon, false, accent, rows)
}

fn rows(m: &MenuState, item: &Item, within: Within) -> Vec<El> {
    let items = menu_items(item).unwrap_or_default();
    let mut first = m.keyboard && within == Within::Bar;
    let lines = lines(items, &is_open(&m.ext.open, item.n)).into_iter();
    let draw = |(depth, line): (usize, Line<'_>)| {
        let height = line.height(within);
        let drawn = match line {
            Line::Separator => shell::window_menu_line(),
            Line::Header(row) => header(row).h(height),
            Line::Row(row, open) => {
                let drawn = self::row(m, item, row, open, within).h(height);
                let focus = first && row.sensitive;
                first &= !focus;
                if focus { drawn.autofocus() } else { drawn }
            }
            Line::Progress(row) => {
                let accent = hex(m.session.accent).unwrap_or(shell::tint(0.9));
                progress(item, row, accent).h(height)
            }
            Line::Slider(row) => slider(m, item, row).h(height),
            Line::Segments(all) => segments(m, item, &all).h(height),
            Line::Gauges(all) => gauges(&all).h(height),
        };
        match depth {
            0 => drawn,
            depth => col().w_full().pl(depth as f32 * WITHIN).child(drawn),
        }
    };
    lines.map(draw).collect()
}

fn header(row: &MenuItem) -> El {
    shell::line(&row.label, shell::body())
        .color(shell::tint(0.55))
        .px(12.0)
        .pt(3.0)
        .role("heading")
}

/// The icon, the text and what is at the end of every row.
fn words(row: &MenuItem) -> Vec<El> {
    let shade: f32 = if row.sensitive { 1.0 } else { 0.5 };
    // A row that can't be chosen may be there for what it says, such as how much of a quota is left.
    let second = shade.min(0.55);
    let icon = |name: &str| adw::icon::symbolic(name, ICON, shell::tint(shade));
    let text = |words: &str, style, shade| {
        shell::line(words, style)
            .color(shell::tint(shade))
            .a11y_hidden()
    };
    let mut both = col().grow(1.0).min_w(0.0).justify_center();
    both = both.child(text(&row.label, shell::body(), shade));
    if !row.subtitle.is_empty() {
        both = both.child(text(&row.subtitle, shell::small(400.0), second));
    }
    let mut all = Vec::new();
    if !row.icon.is_empty() {
        all.push(icon(&row.icon));
    }
    all.push(both);
    if !row.detail_icon.is_empty() {
        all.push(icon(&row.detail_icon));
    }
    if !row.detail.is_empty() {
        all.push(text(&row.detail, shell::body(), second));
    }
    all
}

/// What screen readers say of a row.
fn name(row: &MenuItem) -> String {
    match row.detail.is_empty() {
        true => row.label.clone(),
        false => format!("{}, {}", row.label, row.detail),
    }
}

fn key(item: &Item, row: &MenuItem) -> String {
    format!("extension-{}-{}", item.n, row.id)
}

/// Makes `e` choose `row`.
fn chooses(e: El, n: u64, row: &MenuItem, closes: bool) -> El {
    let (cmd, copy) = (
        Cmd::Extension(Does::Row(n, row.id.clone())),
        row.copy.clone(),
    );
    e.on_press(move |m: &mut MenuState, tx: &mut Tx| {
        // The broker refused the row if its extension may not do this. It is done here, as the
        // compositor takes the clipboard only from the surface with the keyboard.
        if !copy.is_empty() {
            tx.copy_then(copy.clone(), |_: &mut MenuState, done, _| {
                if let Err(e) = done {
                    eprintln!("runa-tuna: an extension's text was not copied: {e:?}");
                }
            });
        }
        m.cmds.send(cmd.clone());
        if closes {
            m.close(tx);
        }
    })
}

fn row(m: &MenuState, item: &Item, row: &MenuItem, open: Option<bool>, within: Within) -> El {
    let mut line = shell::quick_row(&key(item, row), &name(row)).children(words(row));
    if !row.subtitle.is_empty() {
        line = line.description(row.subtitle.clone());
    }
    let can = item.sensitive && row.sensitive;
    if !can {
        line = line.disabled(true).hover_fill(shell::tint(0.0));
    }
    if let Some(open) = open {
        let arrow = match open {
            true => "pan-down-symbolic",
            false => "pan-end-symbolic",
        };
        let arrow = adw::icon::symbolic(arrow, ICON, shell::tint(1.0));
        let line = line.expanded(open).child(arrow);
        return match can {
            true => folds(m, line, item.n, &row.id),
            false => line,
        };
    }
    let mark = |line: El, icon| match row.checked {
        true => line.child(adw::icon::symbolic(icon, ICON, shell::tint(1.0))),
        false => line,
    };
    line = match row.kind {
        MenuItemKind::Check => mark(line, "object-select-symbolic")
            .role("menuitemcheckbox")
            .checked(row.checked),
        MenuItemKind::Radio => mark(line, "object-select-symbolic")
            .role("menuitemradio")
            .checked(row.checked),
        MenuItemKind::Switch => line
            .role("switch")
            .checked(row.checked)
            .child(switch(row.checked, hex(m.session.accent))),
        _ => line,
    };
    match can {
        // In quick settings what came of it shows.
        true => chooses(line, item.n, row, within == Within::Bar),
        false => line,
    }
}

/// Makes `e` open or close a submenu.
fn folds(m: &MenuState, e: El, n: u64, row: &str) -> El {
    if m.sender.is_some() {
        return m.unfolds(e, &format!("{ROW}{n}:{row}"));
    }
    let row = row.to_owned();
    e.on_press(move |m: &mut MenuState| flip(&mut m.ext.open, (n, row.clone())))
}

/// Shows a state; the whole row is the control.
fn switch(on: bool, accent: Option<Color>) -> El {
    let fill = match on {
        true => accent.unwrap_or(shell::tint(0.5)),
        false => shell::tint(0.2),
    };
    let knob = el().size(14.0, 14.0).radius(7.0).fill(Color::WHITE);
    let track = row_of().size(30.0, 18.0).padding(2.0).radius(9.0);
    let track = track.fill(fill).a11y_hidden();
    let shape = shell::switch_shape(on, 12.0);
    match on {
        true => track.child(shape).child(knob),
        false => track.child(knob).child(shape),
    }
}

fn row_of() -> El {
    rune::row().items_center()
}

/// The row's text over a bar. There is nothing in it to choose.
fn progress(item: &Item, row: &MenuItem, accent: Color) -> El {
    let trough = |inner: El| {
        el().w_full()
            .h(BAR)
            .radius(BAR / 2.0)
            .fill(shell::tint(0.15))
            .child(inner)
    };
    let filled = |share: f32| el().w_frac(share).h(BAR).radius(BAR / 2.0);
    let bar = match row.fraction {
        Some(done) => trough(filled(done as f32).fill(accent)),
        // It says that something goes on, and nothing of how far.
        None => trough(filled(1.0).fill(shell::tint(0.35))),
    };
    let e = col()
        .key(key(item, row))
        .role("progressbar")
        .label(name(row))
        .w_full()
        .px(12.0)
        .pt(9.0)
        .gap(6.0)
        .child(row_of().h(text_height(row)).gap(6.0).children(words(row)))
        .child(bar.a11y_hidden());
    let e = match row.fraction {
        Some(done) => e.range_value((done * 100.0).round(), 0.0, 100.0),
        None => e,
    };
    match row.subtitle.is_empty() {
        true => e,
        false => e.description(row.subtitle.clone()),
    }
}

fn slider(m: &MenuState, item: &Item, row: &MenuItem) -> El {
    let slot = (item.n, row.id.clone());
    let slid = m.ext.slid.get(&slot);
    let value = match slid {
        Some((turn, value)) if *turn == item.turn => *value,
        _ => row.value,
    };
    let accent = hex(m.session.accent);
    let (n, turn) = (item.n, item.turn);
    let id = row.id.clone();
    let change = move |m: &mut MenuState, v: f64, _: bool| {
        let v = v.round().clamp(0.0, 100.0) as u8;
        m.ext.slid.insert((n, id.clone()), (turn, v));
        m.cmds.send(Cmd::Extension(Does::Slide(n, id.clone(), v)));
    };
    let value = (f64::from(value), 100.0);
    let track = shell::quick_slider(&key(item, row), &row.label, value, accent, change);
    let track = el().grow(1.0).min_w(0.0).child(track);
    let track = match item.sensitive && row.sensitive {
        true => track,
        false => track.disabled(true).opacity(0.5),
    };
    let line = row_of().w_full().px(12.0).gap(6.0);
    match row.icon.is_empty() {
        true => line.child(track),
        false => line
            .child(adw::icon::symbolic(&row.icon, ICON, shell::tint(1.0)))
            .child(track),
    }
}

/// Buttons side by side, of which one is pressed in. They leave the menu open.
fn segments(m: &MenuState, item: &Item, all: &[&MenuItem]) -> El {
    let accent = hex(m.session.accent).unwrap_or(shell::tint(0.5));
    let buttons = all.iter().map(|row| {
        let fill = |off| {
            if row.checked {
                accent
            } else {
                shell::tint(off)
            }
        };
        let inside = match row.icon.is_empty() {
            true => shell::line(&row.label, shell::bold()).a11y_hidden(),
            false => adw::icon::symbolic(&row.icon, ICON, shell::tint(1.0)),
        };
        let mut button = rune::row()
            .key(key(item, row))
            .role("button")
            .label(row.label.clone())
            .checked(row.checked)
            .focusable(true)
            .size(segment_width(row), SEGMENT.1)
            .items_center()
            .justify_center()
            .fill(fill(0.1))
            .hover_fill(fill(0.17))
            .child(inside);
        if !row.icon.is_empty() {
            button = button.help(row.label.clone());
        }
        match item.sensitive && row.sensitive {
            true => chooses(button, item.n, row, false),
            false => button.disabled(true).opacity(0.5),
        }
    });
    let linked = rune::row().clip_rounded(9.0).children(buttons);
    rune::row().w_full().justify_center().child(linked)
}

/// Rings that show how full batteries are.
fn gauges(all: &[&MenuItem]) -> El {
    let ring = |row: &&MenuItem| {
        // Upstream BudsLink's colours: green, and amber from 20 % down.
        let full = Color::srgb(if row.value > 20 { 0x33d17a } else { 0xe6a60a });
        let mut ring = el()
            .size(RING, RING)
            .child(arc(100, shell::tint(0.25)))
            .child(arc(row.value, full));
        if !row.icon.is_empty() {
            let at = (RING - ICON) / 2.0;
            let icon = adw::icon::symbolic(&row.icon, ICON, shell::tint(1.0));
            ring = ring.child(icon.absolute(at, at));
        }
        col()
            .role("group")
            .label(name(row))
            .items_center()
            .gap(4.0)
            .child(ring)
            .child(shell::line(&row.detail, shell::body()).a11y_hidden())
    };
    rune::row()
        .w_full()
        .py(6.0)
        .gap(RINGS)
        .justify_center()
        .children(all.iter().map(ring))
}

/// The path of so many percent of a circle, from the top on.
fn arc_path(percent: u8) -> String {
    const MIDDLE: f64 = RING as f64 / 2.0;
    const RADIUS: f64 = MIDDLE - 3.0;
    // A whole circle ends where it starts, which an arc can't.
    let angle = (f64::from(percent) / 100.0).min(0.9999) * std::f64::consts::TAU;
    let (x, y) = (MIDDLE + RADIUS * angle.sin(), MIDDLE - RADIUS * angle.cos());
    let large = u8::from(percent > 50);
    format!("M{MIDDLE} 3A{RADIUS} {RADIUS} 0 {large} 1 {x:.3} {y:.3}")
}

fn arc(percent: u8, color: Color) -> El {
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {RING} {RING}"><path d="{}" fill="none" stroke="currentColor" stroke-width="4"/></svg>"#,
        arc_path(percent)
    );
    // Rune tells drawings apart by name.
    let ring = OwnedIcon::from_restricted_svg(format!("extension-ring-{percent}"), &svg);
    match ring {
        Ok(ring) if percent > 0 => icon(ring, RING)
            .icon_one_color()
            .color(color)
            .absolute(0.0, 0.0)
            .a11y_hidden(),
        _ => el(),
    }
}

// Decorations.

/// The mark that an extension puts on a control of the shell.
pub struct Mark<'a> {
    claim: &'a Claim,
    fill: Color,
    /// What is on that ground, the control's icon and text too.
    pub text: Color,
}

impl<'a> Mark<'a> {
    pub fn of(claim: &'a Claim, accent: Option<Color>) -> Self {
        // libadwaita's colours for warnings and errors on a dark ground.
        let (fill, text) = match claim.tone {
            Tone::Accent => (accent.unwrap_or(Color::srgb(0x3584e4)), Color::WHITE),
            Tone::Warning => (Color::srgb(0xcd9309), Color::srgb(0x000000).alpha(0.8)),
            Tone::Error => (Color::srgb(0xc01c28), Color::WHITE),
        };
        Self { claim, fill, text }
    }

    fn badge(&self) -> Option<El> {
        Some(match self.claim.badge? {
            Badge::Dot => el().size(8.0, 8.0).radius(4.0).fill(self.text),
            badge => {
                let (text, style) = (badge.text(), shell::small(700.0));
                rune::row()
                    .size(count_width(&text), 16.0_f32.max(style.line_height))
                    .items_center()
                    .justify_center()
                    .radius(999.0)
                    .fill(self.text.alpha(0.25))
                    .child(shell::line(text, style).color(self.text))
            }
        })
    }

    /// Always says whose it is.
    fn on(&self, control: El) -> El {
        control
            .fill(self.fill)
            .hover_fill(self.fill)
            .description(self.claim.description())
    }

    /// On the battery, whose badge comes after its text.
    pub fn on_pill(&self, pill: El) -> El {
        let badge = self.badge().map(El::a11y_hidden);
        self.on(pill).children(badge)
    }

    /// On a round button. A number has no room beside the icon, so it makes the button wider; a dot
    /// is at its edge.
    pub fn on_round(&self, button: El) -> El {
        const BESIDE: f32 = 5.0;
        let Some(badge) = self.badge().map(El::a11y_hidden) else {
            return self.on(button);
        };
        let button = self.on(button);
        match self.claim.badge {
            Some(count @ Badge::Count(_)) => button
                .w(shell::ROUND_BUTTON + BESIDE + count_width(&count.text()))
                .gap(BESIDE)
                .child(badge),
            _ => button.child(badge.pin(None, Some(0.0), Some(0.0), None)),
        }
    }
}

/// How wide the badge with this number is.
fn count_width(text: &str) -> f32 {
    8.0 + 8.0 * text.len() as f32 * shell::look().text_scale.max(1.0)
}

#[cfg(test)]
#[path = "ext_view_tests.rs"]
mod tests;
