//! What the buttons, rings and strips of a drawing tablet's pad do, over its picture, and the
//! choosing of something else for the one that is pressed (`org.gnome.Shell.Wacom.PadOsd`).
//!
//! The picture, its labels and the settings are the GTK shell's own ([`crate::pad_diagram`]). The
//! compositor opens this and sends what is pressed on the pad; [`Pads`] answers it.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError};

use adw::shell;
use gio::prelude::*;
use rune::edit::{Key, KeyEvent};
use rune::*;
use tuna_shell_control::{PadOsd, PadOsdEvent, PadOsdLabels};

use crate::keysyms;
use crate::pad_diagram::{
    self as diagram, ACTION_HELP, ACTION_KEYBINDING, ACTION_SWITCH_MONITOR, ACTIONS, Arrangement,
    Diagram, Item, action_text,
};
use crate::session::{Cmd, Cmds, Session};
use crate::words::tr;

pub use tuna_shell_control::PAD_OSD_NAMESPACE as NAMESPACE;

/// The pad that is shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Pad {
    pub info: PadOsd,
    labels: PadOsdLabels,
    /// Something else can be chosen for what is pressed.
    edition: bool,
    /// The settings for that are there.
    can_edit: bool,
    pressed: Vec<u32>,
    edited: Option<Edited>,
}

/// What something else is being chosen for.
#[derive(Clone, Debug, PartialEq)]
struct Edited {
    item: Item,
    mode: u32,
    action: i32,
    keys: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PadAsk {
    Edit,
    /// Leaves the choice that goes on, or else everything.
    Leave,
    Action(i32),
    Keys(String),
    Done,
    /// Another pad of the same tablet.
    Other(u32),
}

/// What the compositor has to be told.
#[derive(Clone, Debug, PartialEq)]
pub enum Tell {
    Closed(u32),
    Request { pad: u32, edition: bool },
}

/// Where the choices are kept.
pub trait Store {
    fn writable(&self) -> bool;
    fn read(&self, path: &str) -> (i32, String);
    fn write(&self, path: &str, action: i32, keys: Option<&str>);
}

pub struct Settings;

impl Store for Settings {
    fn writable(&self) -> bool {
        diagram::edition_available()
    }

    fn read(&self, path: &str) -> (i32, String) {
        let s = gio::Settings::with_path(diagram::PAD_BUTTON_SCHEMA, path);
        (s.enum_("action"), s.string("keybinding").into())
    }

    fn write(&self, path: &str, action: i32, keys: Option<&str>) {
        let s = gio::Settings::with_path(diagram::PAD_BUTTON_SCHEMA, path);
        let written = s.set_enum("action", action);
        let written = written.and_then(|()| match keys {
            Some(keys) => s.set_string("keybinding", keys),
            None => {
                s.reset("keybinding");
                Ok(())
            }
        });
        if let Err(e) = written {
            eprintln!("runa-tuna: pad: {e}");
        }
    }
}

/// One pad at a time, on the session thread.
pub struct Pads<S = Settings> {
    store: S,
    shown: RefCell<Option<Pad>>,
}

impl Default for Pads {
    fn default() -> Self {
        Self::new(Settings)
    }
}

impl<S: Store> Pads<S> {
    pub fn new(store: S) -> Self {
        Self {
            store,
            shown: RefCell::default(),
        }
    }

    pub fn shown(&self) -> Option<Pad> {
        self.shown.borrow().clone()
    }

    /// Shows the pad the compositor has opened. A `locked` session shows none.
    pub fn show(&self, info: PadOsd, locked: bool) -> Option<Tell> {
        if locked {
            return Some(Tell::Closed(info.pad));
        }
        let pad = info.pad;
        let old = self.shown.replace(Some(Pad {
            labels: info.labels.clone(),
            edition: info.edition_mode,
            can_edit: self.store.writable(),
            pressed: Vec::new(),
            edited: None,
            info,
        }));
        let old = old.filter(|old| old.info.pad != pad);
        old.map(|old| Tell::Closed(old.info.pad))
    }

    pub fn labels(&self, pad: u32, labels: PadOsdLabels) {
        if let Some(shown) = self.shown.borrow_mut().as_mut()
            && shown.info.pad == pad
        {
            shown.labels = labels;
        }
    }

    /// Something was pressed on a pad.
    pub fn input(&self, pad: u32, event: PadOsdEvent) -> Vec<Tell> {
        let mut shown = self.shown.borrow_mut();
        let Some(p) = shown.as_mut() else {
            return Vec::new();
        };
        if pad != p.info.pad {
            drop(shown);
            return self.other(pad);
        }
        match event {
            PadOsdEvent::Button {
                button,
                pressed: true,
            } => {
                p.pressed.push(button);
                // What changes the mode can't do anything else.
                if p.edition && !diagram::is_mode_switch(&p.labels, button) {
                    self.edit(p, Item::Button(button), 0);
                }
            }
            PadOsdEvent::Button { button, .. } => {
                p.pressed.retain(|b| *b != button);
                if diagram::is_mode_switch(&p.labels, button) {
                    self.end_edit(p);
                }
            }
            PadOsdEvent::Strip { strip, mode } if p.edition => {
                self.edit(p, Item::Strip { strip, down: false }, mode);
            }
            PadOsdEvent::Ring { ring, mode } if p.edition => {
                self.edit(p, Item::Ring { ring, ccw: true }, mode);
            }
            _ => {}
        }
        Vec::new()
    }

    fn edit(&self, p: &mut Pad, item: Item, mode: u32) {
        if !p.can_edit || p.edited.as_ref().is_some_and(|e| e.item == item) {
            return;
        }
        let path = diagram::edition_settings_path(&p.info.settings_path, item, mode);
        let (action, keys) = self.store.read(&path);
        p.edited = Some(Edited {
            item,
            mode,
            action,
            keys,
        });
    }

    /// The other direction of a ring or strip comes after the first one.
    fn end_edit(&self, p: &mut Pad) {
        if let Some(edited) = p.edited.take()
            && let Some(next) = edited.item.next_direction()
        {
            self.edit(p, next, edited.mode);
        }
    }

    fn other(&self, pad: u32) -> Vec<Tell> {
        let mut shown = self.shown.borrow_mut();
        let is_other =
            |p: &Pad| pad != p.info.pad && p.info.group_pads.iter().any(|g| g.pad == pad);
        let Some(p) = shown.take_if(|p| is_other(p)) else {
            return Vec::new();
        };
        let edition = p.edition;
        vec![Tell::Closed(p.info.pad), Tell::Request { pad, edition }]
    }

    pub fn ask(&self, ask: PadAsk) -> Vec<Tell> {
        if let PadAsk::Other(pad) = ask {
            return self.other(pad);
        }
        let mut shown = self.shown.borrow_mut();
        let Some(p) = shown.as_mut() else {
            return Vec::new();
        };
        match ask {
            PadAsk::Edit => p.edition = p.can_edit,
            PadAsk::Leave if p.edited.is_some() => self.end_edit(p),
            PadAsk::Leave => {
                drop(shown);
                return self.close().into_iter().collect();
            }
            PadAsk::Action(action) => {
                if let Some(e) = &mut p.edited {
                    e.action = action;
                }
            }
            PadAsk::Keys(keys) => {
                if let Some(e) = &mut p.edited {
                    e.keys = keys;
                }
            }
            PadAsk::Done => {
                if let Some(e) = &p.edited {
                    let base = &p.info.settings_path;
                    let path = diagram::edition_settings_path(base, e.item, e.mode);
                    let keys = Some(e.keys.as_str());
                    let keys = keys.filter(|k| e.action == ACTION_KEYBINDING && !k.is_empty());
                    self.store.write(&path, e.action, keys);
                }
                self.end_edit(p);
            }
            PadAsk::Other(_) => {}
        }
        Vec::new()
    }

    /// Takes it off the screen, whichever it is.
    pub fn close(&self) -> Option<Tell> {
        let old = self.shown.borrow_mut().take()?;
        Some(Tell::Closed(old.info.pad))
    }

    /// The pad is gone.
    pub fn close_pad(&self, pad: u32) -> Option<Tell> {
        let is_shown = self.shown.borrow().as_ref()?.info.pad == pad;
        is_shown.then(|| self.close()).flatten()
    }
}

/// A key as GTK names it in a shortcut, such as `<Control><Shift>a`.
fn accelerator(key: &KeyEvent) -> Option<String> {
    let sym = |c: char| {
        let c = c.to_lowercase().next().unwrap_or(c);
        xkbcommon::xkb::keysym_get_name(keysyms::of(c).into())
    };
    let name = match &key.key {
        Key::Text(text) => sym(text.chars().next()?),
        Key::Command(c) => sym(*c),
        Key::Enter => "Return".into(),
        Key::Backspace => "BackSpace".into(),
        Key::PageUp => "Page_Up".into(),
        Key::PageDown => "Page_Down".into(),
        Key::PrintScreen => "Print".into(),
        Key::ContextMenu => "Menu".into(),
        Key::Function(n) => format!("F{n}"),
        Key::Delete => "Delete".into(),
        Key::Left => "Left".into(),
        Key::Right => "Right".into(),
        Key::Up => "Up".into(),
        Key::Down => "Down".into(),
        Key::Home => "Home".into(),
        Key::End => "End".into(),
        Key::Insert => "Insert".into(),
        Key::Pause => "Pause".into(),
        Key::Tab => "Tab".into(),
        _ => return None,
    };
    let mods = [
        (key.mods.shift, "<Shift>"),
        (key.mods.ctrl, "<Control>"),
        (key.mods.alt, "<Alt>"),
        (key.mods.logo, "<Super>"),
    ];
    let mods = mods.iter().filter(|(on, _)| *on).map(|(_, m)| *m);
    Some(mods.chain([name.as_str()]).collect())
}

/// A picture of the pad, and what it was drawn from.
type Drawn = ((u32, u32), Vec<u32>, Pixels);

/// What the surface draws from.
pub struct PadUi {
    session: Arc<Session>,
    cmds: Cmds,
    diagram: Option<Diagram>,
    drawn: Mutex<Option<Drawn>>,
    /// The list of actions, or that of pads, is open.
    actions: bool,
    pads: bool,
}

impl PadUi {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            diagram: None,
            drawn: Mutex::default(),
            actions: false,
            pads: false,
        }
    }

    pub fn set(&mut self, session: Arc<Session>, tx: &mut Tx) {
        let layout = |s: &Session| {
            let info = s.pad.as_ref().map(|p| &p.info)?;
            Some((info.layout_path.clone(), info.left_handed))
        };
        let edited = |s: &Session| {
            let edited = s.pad.as_ref()?.edited.as_ref()?;
            Some((edited.item, edited.action))
        };
        let old = std::mem::replace(&mut self.session, session);
        let now = layout(&self.session);
        if layout(&old) != now {
            (self.actions, self.pads) = (false, false);
            *self.drawn.lock().unwrap_or_else(PoisonError::into_inner) = None;
            self.diagram = now.and_then(|(path, left)| {
                let read = std::fs::read_to_string(&path);
                let read = read.ok().and_then(|source| Diagram::parse(source, left));
                if read.is_none() {
                    eprintln!("runa-tuna: pad: no picture in {path}");
                }
                read
            });
        }
        let now = edited(&self.session);
        if edited(&old) == now {
            return;
        }
        self.actions = false;
        match now {
            Some((_, ACTION_KEYBINDING)) => tx.focus_when_shown("pad-keys", true),
            Some(_) => tx.focus_when_shown("pad-action", true),
            None => tx.focus_when_shown("pad-osd", false),
        }
    }

    /// The size of the primary monitor.
    pub fn screen(&self) -> (f32, f32) {
        self.session.screen
    }

    fn ask(&self, ask: PadAsk) {
        self.cmds.send(Cmd::Pad(ask));
    }

    /// The pad in this many pixels.
    fn picture(&self, size: (u32, u32), pad: &Pad) -> Option<Pixels> {
        let diagram = self.diagram.as_ref()?;
        let mut drawn = self.drawn.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((s, pressed, pixels)) = &*drawn
            && *s == size
            && *pressed == pad.pressed
        {
            return Some(pixels.clone());
        }

        let accent = diagram::active_color(self.session.accent);
        let tree = diagram.styled_tree(&diagram::diagram_css(&pad.pressed, &accent))?;
        let map = diagram::render(&tree, size, pad.info.left_handed)?;
        // Its colours are multiplied by their opacity, which Rune doesn't expect.
        let pixels = map.pixels().iter().map(|p| p.demultiply());
        let rgba = pixels.flat_map(|p| [p.red(), p.green(), p.blue(), p.alpha()]);
        let pixels = Pixels::from_rgba(size.0, size.1, rgba.collect::<Vec<_>>());
        *drawn = Some((size, pad.pressed.clone(), pixels.clone()));
        Some(pixels)
    }
}

/// Any key closes it. While something can be chosen only Escape does, and leaves the choice first.
pub fn key(p: &mut PadUi, key: &KeyEvent, _: &mut Tx) -> bool {
    let Some(pad) = &p.session.pad else {
        return false;
    };
    if pad.edition && key.key != Key::Escape {
        return false;
    }
    p.ask(PadAsk::Leave);
    true
}

const PADDING: f32 = 32.0;
const GAP: f32 = 12.0;
/// How wide a label may be at the usual size of text, and the parts of the choice.
const LABEL: f32 = 320.0;
const ACTION: f32 = 230.0;
const KEYS: f32 = 160.0;
const DONE: f32 = 130.0;

/// A width that is for the usual size of text, at the size it is now.
fn wide(usual: f32) -> f32 {
    (usual * shell::look().text_scale.max(1.0)).round()
}
const CONTROL: f32 = 34.0;

fn control(key: &str, label: &str, width: f32, enabled: bool) -> El {
    shell::text_button(key, label, enabled).size(width, CONTROL)
}

/// A list that opens under a button.
fn list(key: &str, label: &str, rows: impl IntoIterator<Item = El>) -> El {
    shell::window_menu(label).key(key.to_owned()).children(rows)
}

fn editor(p: &PadUi, edited: &Edited) -> (El, f32) {
    let action = ACTIONS.iter().find(|(a, _)| *a == edited.action);
    let name = tr(action.map_or(ACTIONS[0].1, |(_, name)| *name));
    let choose = control("pad-action", &name, wide(ACTION), true)
        .expanded(p.actions)
        .on_press(|p: &mut PadUi| p.actions = !p.actions);
    let done = control("pad-done", &tr("Done"), wide(DONE), true)
        .on_press(|p: &mut PadUi| p.ask(PadAsk::Done));
    let mut line = row().h(CONTROL).gap(GAP).items_center().child(choose);
    let mut width = wide(ACTION) + GAP + wide(DONE);
    if edited.action == ACTION_KEYBINDING {
        let hint = tr("New shortcut…");
        let (words, color) = match edited.keys.is_empty() {
            true => (hint.clone(), shell::tint(0.5)),
            false => (edited.keys.clone(), Color::WHITE),
        };
        let keys = shell::outlined(shell::field())
            .key("pad-keys")
            .role("textbox")
            .label(hint)
            .a11y_value(edited.keys.clone())
            .focusable(true)
            .size(wide(KEYS), CONTROL)
            .child(shell::line(words, shell::body()).color(color).a11y_hidden())
            .on_key(|p: &mut PadUi, key, _| {
                if let Some(name) = accelerator(key) {
                    p.ask(PadAsk::Keys(name));
                }
                true
            });
        line = line.child(keys);
        width += wide(KEYS) + GAP;
    }
    (line.child(done), width)
}

/// The rows of actions; a ring or strip can't do all of them.
fn actions(edited: &Edited) -> El {
    let button = matches!(edited.item, Item::Button(_));
    let rows = ACTIONS.map(|(action, name)| {
        let can = button || !matches!(action, ACTION_HELP | ACTION_SWITCH_MONITOR);
        let key = format!("pad-action-{action}");
        shell::window_menu_row(&key, &tr(name), can, action == edited.action).on_press(
            move |p: &mut PadUi| {
                p.actions = false;
                p.ask(PadAsk::Action(action));
            },
        )
    });
    list("pad-actions", "Action", rows)
}

pub fn view(p: &PadUi, cx: &mut Cx<PadUi>) -> El {
    shell::focus_ring(cx);
    let Some(pad) = &p.session.pad else {
        return el();
    };
    let (width, height) = cx.window_size();
    let line = shell::body().line_height;
    let (title, tip) = match pad.edition {
        true => (tr("Press a button to configure"), tr("Press Esc to exit")),
        false => (pad.info.name.clone(), tr("Press any key to exit")),
    };
    let words = col()
        .gap(6.0)
        .items_center()
        .child(shell::line(title, shell::bold()))
        .child(shell::line(tip, shell::body()));
    let head = 2.0 * line + 6.0;
    let mut top = row()
        .absolute(0.0, PADDING)
        .w(width)
        .h(head)
        .gap(GAP)
        .items_center()
        .justify_center()
        .child(words);
    let others = || pad.info.group_pads.iter().filter(|g| g.pad != pad.info.pad);
    let mut lists = Vec::new();
    if others().next().is_some() {
        let button = shell::round_button("pad-others", "Pads", "pan-down-symbolic")
            .expanded(p.pads)
            .on_press(|p: &mut PadUi| p.pads = !p.pads);
        top = top.child(button);
        if p.pads {
            let rows = others().map(|g| {
                let pad = g.pad;
                shell::window_menu_row(&format!("pad-{pad}"), &g.name, true, false)
                    .on_press(move |p: &mut PadUi| p.ask(PadAsk::Other(pad)))
            });
            let all = list("pad-list", "Pads", rows);
            let all = row().w(width).justify_center().child(all);
            lists.push(all.absolute(0.0, PADDING + head + 6.0));
        }
    }
    let mut page = el()
        .key("pad-osd")
        .role("dialog")
        .label(pad.info.name.clone())
        .size(width, height)
        .fill(Color::BLACK.alpha(0.8))
        .focusable(true)
        .no_focus_ring()
        .on_key_preview(key)
        .child(top);

    let edit_at = height - PADDING - CONTROL;
    let area = (
        (width - 2.0 * PADDING).max(1.0),
        (edit_at - PADDING - head).max(1.0),
    );
    if let Some(d) = &p.diagram {
        let scale = f64::from(area.0) / d.width;
        let scale = scale.min(f64::from(area.1) / d.height) as f32;
        let (w, h) = (d.width as f32 * scale, d.height as f32 * scale);
        let at = (
            PADDING + (area.0 - w) / 2.0,
            PADDING + head + (area.1 - h) / 2.0,
        );
        // Twice as fine, for monitors that are.
        let size = ((w * 2.0).ceil() as u32, (h * 2.0).ceil() as u32);
        if let Some(pixels) = p.picture(size, pad) {
            let picture = el().size(w, h).pixels(&pixels).a11y_hidden();
            page = page.child(picture.absolute(at.0, at.1));
        }
        for spot in &d.spots {
            let x = at.0 + spot.x as f32 * scale;
            let y = at.1 + spot.y as f32 * scale;
            // To the right of the spot, or up to it.
            let beside = |w: f32| match spot.arrangement {
                Arrangement::Ltr => x,
                Arrangement::Rtl => x - w,
            };
            if let Some(edited) = pad.edited.as_ref().filter(|e| e.item == spot.item) {
                let (editor, w) = editor(p, edited);
                // It may not leave the screen.
                let x = beside(w).clamp(PADDING, (width - PADDING - w).max(PADDING));
                page = page.child(editor.absolute(x, y - CONTROL / 2.0));
                if p.actions {
                    lists.push(actions(edited).absolute(x, y + CONTROL / 2.0 + 6.0));
                }
                continue;
            }
            let label = shell::line(action_text(&pad.labels, spot.item), shell::body());
            let room = wide(LABEL);
            let label = row().w(room).h(line).items_center().child(label);
            let label = match spot.arrangement {
                Arrangement::Ltr => label,
                Arrangement::Rtl => label.justify_end(),
            };
            page = page.child(label.absolute(beside(room), y - line / 2.0));
        }
    }
    let can = pad.can_edit && !pad.edition;
    let edit = control("pad-edit", &tr("Edit…"), wide(DONE), can)
        .opacity(if pad.edition { 0.5 } else { 1.0 })
        .on_press(|p: &mut PadUi| p.ask(PadAsk::Edit));
    let edit = edit.absolute((width - wide(DONE)) / 2.0, edit_at);
    page.child(edit).children(lists)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use tuna_shell_control::{PadOsdButton, PadOsdPad};

    /// What was written, by its path.
    #[derive(Default)]
    pub struct Kept(RefCell<Vec<(String, i32, Option<String>)>>);

    impl Store for Kept {
        fn writable(&self) -> bool {
            true
        }

        fn read(&self, _: &str) -> (i32, String) {
            (0, String::new())
        }

        fn write(&self, path: &str, action: i32, keys: Option<&str>) {
            let kept = (path.to_owned(), action, keys.map(str::to_owned));
            self.0.borrow_mut().push(kept);
        }
    }

    pub fn pad(edition_mode: bool, layout: &str) -> PadOsd {
        let button = |label: &str, group| PadOsdButton {
            label: Some(label.into()),
            mode_switch_group: group,
        };
        let other = |pad, name: &str| PadOsdPad {
            pad,
            name: name.into(),
        };
        PadOsd {
            pad: 3,
            name: "Intuos Pad".into(),
            layout_path: layout.into(),
            settings_path: "/tablet/".into(),
            left_handed: false,
            edition_mode,
            connector: None,
            group_pads: vec![other(3, "Intuos Pad"), other(4, "Remote")],
            labels: PadOsdLabels {
                buttons: vec![button("Undo", None), button("Mode", Some(0))],
                rings: vec![[Some("Zoom in".into()), Some("Zoom out".into())]],
                ..Default::default()
            },
        }
    }

    fn press(button: u32, pressed: bool) -> PadOsdEvent {
        PadOsdEvent::Button { button, pressed }
    }

    #[test]
    fn a_locked_session_shows_no_pad() {
        let pads = Pads::new(Kept::default());
        assert_eq!(pads.show(pad(false, ""), true), Some(Tell::Closed(3)));
        assert_eq!(pads.shown(), None);
        assert_eq!(pads.show(pad(false, ""), false), None);
        assert_eq!(pads.close(), Some(Tell::Closed(3)));
        assert_eq!(pads.close(), None, "it is told once");
    }

    #[test]
    fn a_choice_is_kept_for_what_was_pressed() {
        let pads = Pads::new(Kept::default());
        pads.show(pad(false, ""), false);
        pads.input(3, press(0, true));
        assert_eq!(pads.shown().unwrap().edited, None, "nothing is chosen yet");
        pads.input(3, press(0, false));
        pads.ask(PadAsk::Edit);
        pads.input(3, press(1, true));
        assert_eq!(pads.shown().unwrap().edited, None, "that one has a purpose");
        pads.input(3, press(1, false));
        pads.input(3, press(0, true));
        pads.ask(PadAsk::Action(ACTION_KEYBINDING));
        pads.ask(PadAsk::Keys("<Control>z".into()));
        pads.ask(PadAsk::Done);
        let kept = ("/tablet/buttonA/".to_owned(), 3, Some("<Control>z".into()));
        assert_eq!(pads.store.0.take(), [kept]);
        assert_eq!(pads.shown().unwrap().edited, None);
        assert_eq!(pads.ask(PadAsk::Leave), [Tell::Closed(3)]);
    }

    #[test]
    fn a_ring_has_two_directions_to_choose_for() {
        let pads = Pads::new(Kept::default());
        pads.show(pad(true, ""), false);
        pads.input(3, PadOsdEvent::Ring { ring: 0, mode: 1 });
        let item = || pads.shown().unwrap().edited.map(|e| e.item);
        assert_eq!(item(), Some(Item::Ring { ring: 0, ccw: true }));
        pads.ask(PadAsk::Done);
        assert_eq!(
            item(),
            Some(Item::Ring {
                ring: 0,
                ccw: false
            })
        );
        assert_eq!(pads.ask(PadAsk::Leave), []);
        assert_eq!(item(), None);
        let paths = pads.store.0.take();
        assert_eq!(paths, [("/tablet/ringA-ccw-mode-1/".into(), 0, None)]);
    }

    #[test]
    fn another_pad_of_the_tablet_takes_its_place() {
        let pads = Pads::new(Kept::default());
        pads.show(pad(true, ""), false);
        assert_eq!(pads.input(9, press(0, true)), [], "another tablet's");
        let edition = true;
        let told = [Tell::Closed(3), Tell::Request { pad: 4, edition }];
        assert_eq!(pads.input(4, press(0, true)), told);
        assert_eq!(pads.shown(), None);
        pads.show(pad(false, ""), false);
        assert_eq!(pads.close_pad(4), None);
        assert_eq!(pads.close_pad(3), Some(Tell::Closed(3)));
    }

    #[test]
    fn shortcuts_have_gtks_names() {
        let name = |key, mods| accelerator(&KeyEvent { key, mods });
        let mods = Mods {
            shift: true,
            ctrl: true,
            cmd: true,
            ..Default::default()
        };
        let none = Mods::default();
        assert_eq!(name(Key::Command('z'), mods).unwrap(), "<Shift><Control>z");
        assert_eq!(name(Key::Text(",".into()), none).unwrap(), "comma");
        assert_eq!(name(Key::Function(5), none).unwrap(), "F5");
        assert_eq!(name(Key::PageUp, none).unwrap(), "Page_Up");
    }
}
