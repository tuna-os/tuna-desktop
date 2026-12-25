//! The menu of the clipboard: a search entry, what is on the clipboard, what was copied before,
//! and a page to change a text on.

use std::collections::HashMap;

use adw::icon::symbolic;
use adw::shell;
use rune::edit::Key;
use rune::*;
use tuna_shell_control::{ClipItem, ClipKind, ClipboardHistoryAction as Action, Secret};
use zeroize::Zeroizing;

use crate::clipboard::{Clip, Copy, Request};
use crate::clipboard_rules::{self as rules, ICON, accessible_label, copied, filter, title};
use crate::logic::ClockFormat;
use crate::panel::{Menu, MenuState, Panel};
use crate::session::{Cmd, Session};
use crate::words::tr;

/// The search or the page has changed, on which the size of the menu depends.
pub const SHAPE: &str = "clipboard-shape";
/// Something was put on the clipboard.
pub const COPIED: &str = "clipboard-copied";
/// What is said then.
pub const COPIED_WORDS: &str = "Copied to clipboard";

const FIND: &str = "find-copy";
const EDIT: &str = "edit-copy";

const WIDTH: f32 = 368.0;
/// Around everything in the menu.
const MARGIN: f32 = 12.0;
const PADDING: f32 = 6.0;
const BUTTON: f32 = 34.0;
const GAP: f32 = 6.0;
const ENTRY: f32 = 34.0;
/// The most the history takes before it scrolls.
const LIST: f32 = 420.0;
const EDITOR: f32 = 220.0;
const WELL: f32 = 36.0;
/// The letters of a title that fit on a line, about.
const LINE: usize = 32;

/// What the size of the menu depends on besides the session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape {
    editing: bool,
    query: String,
}

impl Shape {
    pub fn read(payload: &str) -> Self {
        match payload.strip_prefix("find ") {
            Some(query) => Self {
                editing: false,
                query: query.into(),
            },
            None => Self {
                editing: true,
                query: String::new(),
            },
        }
    }
}

/// A text that is being changed. It is empty and can't be typed in until the compositor has sent
/// all of it.
struct Edited {
    id: u64,
    text: Option<TextEdit>,
}

/// What the open menu has of its own. It goes with the menu, and secrets with it.
#[derive(Default)]
pub struct Local {
    find: TextEdit,
    revealed: HashMap<u64, Zeroizing<String>>,
    edited: Option<Edited>,
}

impl Local {
    /// Forgets what isn't there any more, and takes the texts that were asked for.
    pub fn follow(&mut self, clip: &Clip) {
        self.revealed.retain(|id, _| clip.has(*id));
        let gone = self.edited.as_ref().is_some_and(|e| !clip.has(e.id));
        if gone {
            self.edited = None;
        }
        for (id, text) in clip.shown.take() {
            let text = text.into_text();
            match &mut self.edited {
                Some(e) if e.id == id => {
                    let mut edit = TextEdit::new(text).with_return_inserts_newline(true);
                    edit.set_caret(edit.text.len());
                    e.text = Some(edit);
                }
                _ if clip.has(id) => _ = self.revealed.insert(id, Zeroizing::new(text)),
                _ => {}
            }
        }
    }

    pub fn shape(&self) -> Shape {
        Shape {
            editing: self.edited.is_some(),
            query: self.find.text.clone(),
        }
    }
}

fn clock(s: &Session) -> ClockFormat {
    match s.twelve_hour {
        true => ClockFormat::TwelveHour,
        false => ClockFormat::TwentyFourHour,
    }
}

fn found<'a>(clip: &'a Clip, query: &str) -> Vec<&'a Copy> {
    // The rules want the items side by side.
    let items: Vec<ClipItem> = clip.history.iter().map(|c| c.item.clone()).collect();
    let ids: Vec<u64> = filter(&items, query).iter().map(|i| i.id).collect();
    let all = clip.history.iter().map(|c| &**c);
    all.filter(|c| ids.contains(&c.item.id)).collect()
}

/// How many lines the title of a copy gets.
fn lines(item: &ClipItem) -> usize {
    let title = title(item);
    let long = title.lines().any(|l| l.chars().count() > LINE);
    1 + usize::from(long || title.contains('\n'))
}

fn row_height(item: &ClipItem) -> f32 {
    let words = lines(item) as f32 * shell::body().line_height;
    let words = words + 6.0 + shell::small(400.0).line_height;
    (words.max(WELL) + 2.0 * PADDING).ceil()
}

fn heading_height() -> f32 {
    (shell::bold().line_height + 6.0).ceil()
}

fn entry_height() -> f32 {
    (ENTRY - 19.0 + shell::body().line_height).ceil()
}

/// The buttons beside a heading are higher than it.
fn header_height() -> f32 {
    (shell::bold().line_height + 11.0).max(30.0).ceil()
}

fn list_height(clip: &Clip, query: &str) -> f32 {
    let rows = found(clip, query);
    match rows.is_empty() {
        true => heading_height() + PADDING,
        false => rows
            .iter()
            .map(|c| row_height(&c.item))
            .sum::<f32>()
            .min(LIST),
    }
}

/// How big the menu's surface is.
pub fn size(s: &Session, shape: &Shape) -> (f32, f32) {
    let clip = &s.clipboard;
    let height = match shape.editing {
        true => header_height() + GAP + EDITOR,
        false => {
            let now = clip.now.as_ref();
            let now = now.map_or(heading_height(), |c| row_height(&c.item));
            let parts = [entry_height(), heading_height(), now, header_height()];
            parts.iter().sum::<f32>() + 4.0 * GAP + list_height(clip, &shape.query)
        }
    };
    let width = WIDTH * s.look.text_scale.max(1.0);
    let (width, height) = shell::menu_size((width, height), MARGIN);
    (width, height.min(s.screen.1 - crate::panel::panel_height()))
}

/// The button in the top bar, while there is something on the clipboard or the menu is open.
pub fn button(p: &Panel) -> Option<El> {
    let clip = &p.session.clipboard;
    let open = p.is_open(Menu::Clipboard);
    if !clip.enabled || (clip.now.is_none() && !open) {
        return None;
    }
    let lit = clip.lit;
    let icon = el()
        .child(shell::panel_icon(ICON))
        .child(shell::panel_badge(lit));
    let button = crate::panel::bar_button("clipboard", "Clipboard", 9.0, open || lit)
        .role("menu")
        .expanded(open)
        .on_layout(|p: &mut Panel, at| p.clipboard_moved(at))
        .on_press(|p: &mut Panel, tx: &mut Tx| p.clipboard_pressed(tx))
        .child(icon);
    Some(button)
}

impl MenuState {
    fn clip(&self, action: Action) {
        self.cmds.send(Cmd::Clip(Request::Do(action)));
    }

    /// Tells the bar how big the menu has to be.
    fn reshaped(&self) {
        if let Some(sender) = &self.sender {
            let shape = self.clip.shape();
            sender.emit_with(
                SHAPE,
                match shape.editing {
                    true => "edit".to_owned(),
                    false => format!("find {}", shape.query),
                },
            );
        }
    }

    fn pick(&mut self, id: u64, tx: &mut Tx) {
        self.clip(Action::Activate { id });
        if let Some(sender) = &self.sender {
            sender.emit_and_dismiss(COPIED, tx);
        }
    }

    fn change(&mut self, id: u64, tx: &mut Tx) {
        self.clip.edited = Some(Edited { id, text: None });
        tx.focus_when_shown(EDIT, false);
        self.clip(Action::PrepareEdit { id });
        self.reshaped();
    }

    fn changed(&mut self) {
        if let Some(Edited { id, text: Some(e) }) = &self.clip.edited {
            let text = Secret(e.text.clone());
            self.cmds.send(Cmd::Clip(Request::Type(*id, text)));
        }
    }

    fn back(&mut self, tx: &mut Tx) {
        self.clip.edited = None;
        tx.focus_when_shown(FIND, false);
        self.cmds.send(Cmd::Clip(Request::Leave));
        self.reshaped();
    }
}

/// What the keys do in the search entry before it has them.
fn find_key(m: &mut MenuState, key: &KeyEvent, tx: &mut Tx) -> bool {
    let first = || {
        let found = found(&m.session.clipboard, &m.clip.find.text);
        found.first().map(|c| c.item.id)
    };
    match key.key {
        // It clears the search, and then closes the menu.
        Key::Escape if !m.clip.find.text.is_empty() => {
            m.clip.find = TextEdit::default();
            m.reshaped();
        }
        Key::Escape => m.close(tx),
        Key::Down => match first() {
            Some(id) => tx.focus(row_key(id), true),
            None => return false,
        },
        _ => return false,
    }
    true
}

fn row_key(id: u64) -> String {
    format!("clip-{id}")
}

fn heading(words: &str) -> El {
    shell::line(words, shell::bold())
        .role("heading")
        .px(6.0)
        // It is further from what is above it.
        .pt(6.0)
        .grow(1.0)
}

fn small_button(key: String, label: &str, icon: &str) -> El {
    shell::message_button(&key, label, icon)
        .size(BUTTON, BUTTON)
        .radius(BUTTON / 2.0)
        .fill(Color::TRANSPARENT)
}

/// The picture or the kind of a copy, its text, and `buttons`.
fn entry(m: &MenuState, copy: &Copy, buttons: Vec<El>) -> El {
    let item = &copy.item;
    let shown = rules::Shown::of(item);
    let well = el().size(WELL, WELL).a11y_hidden();
    let well = match &copy.picture {
        Some(picture) => well
            .radius(6.0)
            .fill(shell::tint(0.1))
            .child(el().size(WELL, WELL).radius(6.0).pixels(picture)),
        None => well
            .radius(WELL / 2.0)
            .fill(shell::tint(0.1))
            .items_center()
            .justify_center()
            .child(symbolic(shown.icon(), 16.0, shell::tint(1.0))),
    };
    let revealed = m.clip.revealed.get(&item.id);
    let title = revealed.map_or_else(|| title(item), |t| t.to_string());
    let when = format!(
        "{} · {}",
        shown.name(),
        copied(item.copied_at, clock(&m.session))
    );
    let words = col()
        .grow(1.0)
        .w(0.0)
        .gap(6.0)
        .a11y_hidden()
        .child(shell::message_text(title, Vec::new(), lines(item)))
        .child(shell::line(when, shell::small(400.0)).color(shell::secondary()));
    row()
        .w_full()
        .h(row_height(item))
        .px(PADDING)
        .gap(12.0)
        .items_center()
        .radius(12.0)
        .child(well)
        .child(words)
        .children(buttons)
}

fn label(m: &MenuState, item: &ClipItem) -> String {
    let revealed = m.clip.revealed.get(&item.id);
    accessible_label(item, clock(&m.session), revealed.map(|t| t.as_str()))
}

/// Shows a secret, or hides it again.
fn eye(m: &MenuState, item: &ClipItem, place: &str) -> Option<El> {
    if item.kind != ClipKind::Sensitive || item.id == 0 {
        return None;
    }
    let id = item.id;
    let on = m.clip.revealed.contains_key(&id);
    let icon = match on {
        true => "view-conceal-symbolic",
        false => "view-reveal-symbolic",
    };
    let eye = small_button(format!("{place}-show-{id}"), "Show password", icon);
    Some(eye.a11y_selected(on).on_press(move |m: &mut MenuState| {
        if m.clip.revealed.remove(&id).is_none() {
            m.clip(Action::Reveal { id });
        }
    }))
}

fn current(m: &MenuState) -> El {
    let Some(copy) = &m.session.clipboard.now else {
        let words = shell::line("The clipboard is empty", shell::body());
        return words.px(6.0).h(heading_height()).color(shell::tint(0.55));
    };
    let item = &copy.item;
    let id = item.id;
    let edit = (item.kind == ClipKind::Text && id != 0).then(|| {
        small_button("edit-current".into(), "Edit", "document-edit-symbolic")
            .on_press(move |m: &mut MenuState, tx: &mut Tx| m.change(id, tx))
    });
    let clear = small_button(
        "clear-current".into(),
        "Clear clipboard",
        "edit-clear-symbolic",
    )
    .on_press(|m: &mut MenuState| m.clip(Action::ClearCurrent));
    let buttons = eye(m, item, "current").into_iter().chain(edit);
    entry(m, copy, buttons.chain([clear]).collect())
        .key("clipboard-current")
        .role("group")
        .label(label(m, item))
}

fn past(m: &MenuState, copy: &Copy) -> El {
    let item = &copy.item;
    let id = item.id;
    let again = small_button(format!("copy-{id}"), &tr("Copy"), "edit-copy-symbolic")
        .on_press(move |m: &mut MenuState, tx: &mut Tx| m.pick(id, tx));
    let buttons = eye(m, item, "past").into_iter().chain([again]).collect();
    entry(m, copy, buttons)
        .key(row_key(id))
        .role("button")
        .label(label(m, item))
        .focusable(true)
        .hover_fill(shell::tint(0.07))
        .on_press(move |m: &mut MenuState, tx: &mut Tx| m.pick(id, tx))
        .on_key(move |m: &mut MenuState, key, _| {
            let delete = key.key == Key::Delete;
            if delete {
                m.clip(Action::Remove { id });
            }
            delete
        })
}

fn list(m: &MenuState) -> El {
    let clip = &m.session.clipboard;
    let query = &m.clip.find.text;
    let field = text_input(&m.clip.find, shell::body())
        .key(FIND)
        .label("Search clipboard history")
        .single_line()
        .grow(1.0)
        .color(shell::tint(1.0))
        .placeholder("Search clipboard history…", shell::tint(0.55))
        .autofocus()
        .on_edit(|m: &mut MenuState| &mut m.clip.find)
        .on_input_change(|m: &mut MenuState, _| m.reshaped())
        .on_submit(|m: &mut MenuState, tx| {
            let first = found(&m.session.clipboard, &m.clip.find.text);
            if let Some(id) = first.first().map(|c| c.item.id) {
                m.pick(id, tx);
            }
        })
        .on_key_preview(find_key);
    let find = row()
        .w_full()
        .h(entry_height())
        .px(9.0)
        .gap(6.0)
        .items_center()
        .radius(8.0)
        .fill(shell::tint(0.1))
        .focus_within_ring(2.0, -2.0, Color::srgb(0x617c9c))
        .child(symbolic("edit-find-symbolic", 16.0, shell::tint(0.7)))
        .child(field);
    let rows = found(clip, query);
    let past_rows = match rows.is_empty() {
        true => {
            let words = match clip.history.is_empty() {
                true => "Nothing copied yet",
                false => "No matches",
            };
            let words = shell::line(words, shell::body()).color(shell::tint(0.55));
            col().w_full().items_center().child(words.role("status"))
        }
        false => col()
            .key("clipboard-history")
            .role("group")
            .label("Clipboard history")
            .w_full()
            .directional_focus()
            .children(rows.into_iter().map(|c| past(m, c))),
    };
    let clear = shell::text_button("clear-history", "Clear All", !clip.history.is_empty())
        .h(header_height())
        .px(12.0)
        .radius(header_height() / 2.0)
        .on_press(|m: &mut MenuState| m.clip(Action::Clear));
    let header = row()
        .w_full()
        .h(header_height())
        .items_center()
        .child(heading("History"))
        .child(clear);
    col()
        .w_full()
        .h_full()
        .gap(GAP)
        .child(find)
        .child(
            row()
                .w_full()
                .h(heading_height())
                .items_center()
                .child(heading("Current Clipboard")),
        )
        .child(current(m))
        .child(header)
        .child(past_rows.grow(1.0).min_h(0.0).scroll(ScrollSpec::default()))
}

fn editor(edited: &Edited) -> El {
    let back = small_button("back".into(), &tr("Back"), "go-previous-symbolic")
        .on_press(|m: &mut MenuState, tx: &mut Tx| m.back(tx));
    let words = shell::line("Edit Clipboard", shell::bold()).role("heading");
    let header = row()
        .w_full()
        .h(header_height())
        .items_center()
        .child(back)
        .child(row().grow(1.0).justify_center().child(words))
        // The title stays in the middle.
        .child(el().w(BUTTON));
    let page = col().w_full().h_full().gap(GAP).child(header);
    let Some(text) = &edited.text else {
        return page;
    };
    let field = text_input(text, shell::type_scale(1.2, 400.0))
        .key(EDIT)
        .label("Edit clipboard")
        .w_full()
        .min_h(EDITOR)
        .px(12.0)
        .py(6.0)
        .color(shell::tint(1.0))
        .on_key_preview(|m: &mut MenuState, key, tx| {
            let escape = key.key == Key::Escape;
            if escape {
                m.close(tx);
            }
            escape
        })
        .on_edit_opt(|m: &mut MenuState| m.clip.edited.as_mut()?.text.as_mut())
        .on_input_change(|m: &mut MenuState, _| m.changed());
    page.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(field),
    )
}

pub fn view(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let content = match &m.clip.edited {
        Some(edited) => editor(edited),
        None => list(m),
    };
    m.unfolding(shell::menu(20.0, MARGIN, content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::Clipboard;
    use crate::clipboard::tests::item;
    use crate::tests::{Surface, menu, session};

    const SECRET: &str = "hunter2";

    fn copies() -> Clipboard {
        let mut c = Clipboard::default();
        c.view.enabled = true;
        let all = vec![
            item(3, ClipKind::Text, "gamma"),
            item(2, ClipKind::Sensitive, ""),
            item(1, ClipKind::Text, "alpha"),
        ];
        c.update(Some(all[0].clone()), all, true);
        c
    }

    fn open(c: &Clipboard) -> Surface<MenuState> {
        let s = Session {
            clipboard: c.view.clone(),
            ..session()
        };
        menu(view, s)
    }

    fn asks(action: Action) -> [Cmd; 1] {
        [Cmd::Clip(Request::Do(action))]
    }

    fn follow(menu: &mut Surface<MenuState>, c: &Clipboard) {
        let clip = c.view.clone();
        menu.runtime.update(move |m, _| m.clip.follow(&clip));
        menu.settle();
    }

    #[test]
    fn it_lists_the_copies_with_their_names() {
        let mut menu = open(&copies());
        let read = menu.read();
        for part in ["Current Clipboard", "Clipboard history", "alpha", "gamma"] {
            assert!(read.contains(part), "{part} is missing from {read}");
        }
        assert_eq!(menu.click("clip-1"), asks(Action::Activate { id: 1 }));
        assert_eq!(menu.click("copy-3"), asks(Action::Activate { id: 3 }));
        assert_eq!(menu.click("clear-current"), asks(Action::ClearCurrent));
        assert_eq!(menu.click("clear-history"), asks(Action::Clear));
    }

    #[test]
    fn a_search_leaves_what_it_finds_and_enter_takes_the_first() {
        let mut menu = open(&copies());
        menu.runtime
            .update(|m, _| m.clip.find = TextEdit::new("alp"));
        menu.settle();
        assert!(menu.runtime.find("clip-1").is_some() && menu.runtime.find("clip-3").is_none());
        menu.runtime.update(|_, tx| tx.focus("find-copy", true));
        menu.settle();
        assert_eq!(menu.press(Key::Enter), asks(Action::Activate { id: 1 }));
        menu.press(Key::Escape);
        assert!(menu.runtime.find("clip-3").is_some(), "the search is over");
        menu.press(Key::Down);
        assert_eq!(menu.press(Key::Delete), asks(Action::Remove { id: 3 }));
    }

    #[test]
    fn a_secret_shows_only_after_it_was_asked_for() {
        let mut c = copies();
        let mut menu = open(&c);
        assert!(!menu.read().contains(SECRET));
        assert!(
            menu.runtime.find("past-show-1").is_none(),
            "it is no secret"
        );
        assert_eq!(menu.click("past-show-2"), asks(Action::Reveal { id: 2 }));
        c.reveal(2, Secret(SECRET.into()));
        follow(&mut menu, &c);
        assert!(menu.read().contains(SECRET));
        assert_eq!(menu.click("past-show-2"), []);
        assert!(!menu.read().contains(SECRET), "it is hidden again");
        c.reveal(2, Secret(SECRET.into()));
        follow(&mut menu, &c);
        c.update(None, Vec::new(), true);
        follow(&mut menu, &c);
        assert!(menu.runtime.state.clip.revealed.is_empty(), "it is gone");
    }

    #[test]
    fn a_text_can_be_changed_with_new_lines() {
        let mut c = copies();
        let mut menu = open(&c);
        assert_eq!(
            menu.click("edit-current"),
            asks(Action::PrepareEdit { id: 3 })
        );
        assert!(menu.runtime.find("edit-copy").is_none(), "not all is there");
        c.reveal(3, Secret("gamma".into()));
        follow(&mut menu, &c);
        let typed = Cmd::Clip(Request::Type(3, Secret("gamma\n".into())));
        assert_eq!(menu.press(Key::Enter), [typed]);
        assert_eq!(menu.click("back"), [Cmd::Clip(Request::Leave)]);
        assert!(menu.runtime.find(FIND).is_some());
    }

    #[test]
    fn the_menu_grows_with_the_copies_up_to_a_limit() {
        let mut c = copies();
        let height = |c: &Clipboard, query: &str| {
            let s = Session {
                clipboard: c.view.clone(),
                ..session()
            };
            size(&s, &Shape::read(&format!("find {query}"))).1
        };
        let three = height(&c, "");
        assert!(height(&c, "alpha") < three);
        let many = |n| (1..=n).map(|i| item(i, ClipKind::Text, "text")).collect();
        c.update(None, many(20), true);
        let most = height(&c, "");
        c.update(None, many(40), true);
        assert!(three < most && most == height(&c, ""));
    }
}
