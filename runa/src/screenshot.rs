//! The screenshot tool, as GNOME 51 has it: the frozen screen, dimmed around the chosen area, a
//! window selector, and the panel. Pictures come from and go to `capture.rs`.
//!
//! The primary monitor has the panel and the area. The others show their own picture
//! and are chosen by a press.

use std::sync::Arc;

use adw::icon::symbolic;
use adw::shell;
use gio::prelude::*;
use rune::edit::{Key, KeyEvent};
use rune::*;

use crate::capture::{CopyShot, Frozen, Shot, Sources};
use crate::color_picker::{self, Picks};
use crate::recording;
use crate::screenshot_rules::{Grab, HANDLE, drag, hit, initially_selected};
use crate::screenshot_screens::{layout, neighbour, selected_on_open, window_neighbour};
use crate::screenshot_selection::{Direction, Rect, SelectionKeys, initial_selection};
use crate::session::{Cmd, Cmds, Same, Session};
use crate::words::{tr, tr_or, trs};

const PANEL: (f32, f32) = (329.0, 168.0);
/// Wider in recording mode so three toggles fit beside the capture button without overlapping it.
const RECORD_PANEL_W: f32 = 348.0;
/// Under the panel.
const PANEL_BOTTOM: f32 = 59.0;
/// The big buttons for what to take.
const TYPE: (f32, f32) = (89.0, 76.0);
const CLOSE: f32 = 48.0;
/// Each row of the recording sources card, and its top/bottom padding and gap above the panel.
const SOURCES_ROW: f32 = 48.0;
const SOURCES_PAD_Y: f32 = 6.0;
const SOURCES_GAP: f32 = 26.0;
const SOURCE_CHOICE_H: f32 = 36.0;
const SOURCES_MENU_PAD: f32 = 6.0;
/// The most a source menu takes before it scrolls.
const SOURCES_MENU_H: f32 = 240.0;
/// How many monitors can show the tool.
pub const MONITORS: usize = 8;
/// What the big button is filled with when it records.
const RECORD: u32 = 0xc01c28;
/// Around a window in the selector.
const WINDOW_BORDER: f32 = 6.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    Area,
    Screen,
    Window,
}

impl Mode {
    fn all() -> [(Self, &'static str, &'static str, &'static str); 3] {
        [
            (
                Self::Area,
                "area",
                trs("Selection"),
                "screenshot-ui-area-symbolic",
            ),
            (
                Self::Screen,
                "screen",
                trs("Screen"),
                "screenshot-ui-display-symbolic",
            ),
            (
                Self::Window,
                "window",
                trs("Window"),
                "screenshot-ui-window-symbolic",
            ),
        ]
    }
}

/// What a key does. All that is held has to fit, so that Ctrl+C captures and C takes the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Binding {
    Close,
    Capture,
    Mode(Mode),
    Pointer,
    Microphone,
    Webcam,
    Reset,
    /// Between pictures and recordings.
    Record,
    Arrow(Direction, Mods),
    /// It is the tool's key, but does nothing.
    Nothing,
}

fn binding(key: &KeyEvent) -> Option<Binding> {
    let m = key.mods;
    let plain = !(m.shift || m.ctrl || m.alt || m.logo);
    let arrow = |d| match m.logo || (m.ctrl && m.shift) {
        true => Binding::Nothing,
        false => Binding::Arrow(d, m),
    };
    Some(match &key.key {
        Key::Escape => Binding::Close,
        Key::Left => arrow(Direction::Left),
        Key::Right => arrow(Direction::Right),
        Key::Up => arrow(Direction::Up),
        Key::Down => arrow(Direction::Down),
        Key::Command('c') if !(m.shift || m.alt || m.logo) => Binding::Capture,
        Key::Enter if plain => Binding::Capture,
        Key::Text(text) if plain => match text.as_str() {
            " " => Binding::Capture,
            "s" => Binding::Mode(Mode::Area),
            "c" => Binding::Mode(Mode::Screen),
            "w" => Binding::Mode(Mode::Window),
            "p" => Binding::Pointer,
            "m" => Binding::Microphone,
            "b" => Binding::Webcam,
            "r" => Binding::Reset,
            "v" => Binding::Record,
            _ => return None,
        },
        _ => return None,
    })
}

/// What the surfaces over the other monitors show.
#[derive(Clone, Default, PartialEq)]
struct Look {
    open: Option<Same<Frozen>>,
    mode: Mode,
    chosen: usize,
    hovered: Option<usize>,
    /// The window to take, on whichever monitor.
    window: Option<usize>,
    /// What it is marked with.
    accent: Option<Color>,
    /// It records, and shows the screen as it is now.
    record: bool,
    /// The pointer is in the picture or the recording. Stays from one time to the next, as in
    /// GNOME.
    pointer: bool,
    /// A recording has the microphone's sound. Stays, as in the GTK shell.
    microphone: bool,
    /// It is open for a colour instead: the size of the pointer.
    pick: Option<f32>,
    /// A recording shows the webcam bubble. Stays, as in the GTK shell.
    webcam: bool,
}

/// Which source picker dropdown is open in recording mode.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Camera,
    Microphone,
}

/// The tool on the primary monitor, which has the keyboard.
pub struct Tool {
    session: Arc<Session>,
    pub cmds: Cmds,
    look: Look,
    /// Stays from one time to the next, as in GNOME.
    area: Option<Rect>,
    keys: Option<SelectionKeys>,
    /// The monitors when one was chosen, and which.
    built: Vec<(String, Rect)>,
    name: Option<String>,
    grab: Option<(Grab, Rect)>,
    others: Vec<OverlayHandle<Other>>,
    /// The number of the picture or recording copied last, and one waiting for the keyboard.
    copied: u32,
    waiting: Option<CopyShot>,
    focused: bool,
    /// Where the pointer is, for the colour under it.
    pub under: Option<(f32, f32)>,
    picker: Option<Source>,
}

impl Tool {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            look: Look::default(),
            area: None,
            keys: None,
            built: Vec::new(),
            name: None,
            grab: None,
            others: Vec::new(),
            copied: 0,
            waiting: None,
            focused: false,
            under: None,
            picker: None,
        }
    }

    fn size(&self) -> (f64, f64) {
        let open = self.look.open.as_ref();
        open.and_then(|f| f.screens.get(f.primary()))
            .map_or((1.0, 1.0), |(o, _)| (o.rect.w, o.rect.h))
    }

    /// Takes what the session says. True when the tool has just been opened.
    pub fn set(&mut self, session: Arc<Session>, tx: &mut Tx) -> bool {
        let tool = &session.shot;
        // The keyboard never came: don't replace the clipboard when the tool is next opened.
        if !tool.busy && tool.open.is_none() && self.waiting.take().is_some() {
            eprintln!("runa-tuna: nothing was copied: the keyboard never came");
        }
        if tool.copy.0 != self.copied {
            self.copied = tool.copy.0;
            self.waiting = tool.copy.1.clone();
            self.copy(tx);
        }
        let before = std::mem::replace(&mut self.look.open, tool.open.clone());
        let opened = tool.open.is_some() && tool.open != before;
        let (open, record) = (tool.open.clone(), tool.record);
        self.look.pick = tool.pick;
        self.session = session;
        if let Some(frozen) = open.filter(|_| opened) {
            self.opened(&frozen);
            self.record(record);
        }
        // An app asked for a picture while the tool was open: the video switch goes.
        if self.look.record && !self.session.shot.records {
            self.record(false);
        }
        if opened || self.look.open != before {
            self.tell();
        }
        opened
    }

    /// The surface got the keyboard, or lost it.
    pub fn focus(&mut self, on: bool, tx: &mut Tx) {
        self.focused = on;
        self.copy(tx);
    }

    /// The compositor takes the clipboard only from who has the keyboard.
    fn copy(&mut self, tx: &mut Tx) {
        if !self.focused {
            return;
        }
        match self.waiting.take() {
            Some(CopyShot::Image(image)) => {
                let content = ClipboardContent::default().with_image((*image).clone());
                tx.copy_rich_then(content, |t: &mut Self, done, _| {
                    if let Err(e) = done {
                        eprintln!("runa-tuna: the screenshot was not copied: {e}");
                    }
                    t.ask(Shot::Copied);
                });
            }
            Some(CopyShot::File(path)) => {
                let gnome = format!("copy\n{}", gio::File::for_path(&path).uri()).into_bytes();
                let offer = ClipboardOffer::new()
                    .files([path])
                    .mime("x-special/gnome-copied-files", gnome);
                tx.copy_formats_then(offer, |t: &mut Self, done, _| {
                    // The compositor refuses without a word, so say that it was asked.
                    match done {
                        Ok(()) => {
                            eprintln!("runa-tuna: the recording was offered to the clipboard")
                        }
                        Err(e) => eprintln!("runa-tuna: the recording was not copied: {e}"),
                    }
                    t.ask(Shot::Copied);
                });
            }
            None => {}
        }
    }

    fn opened(&mut self, frozen: &Frozen) {
        let outputs: Vec<_> = frozen.screens.iter().map(|(o, _)| o.clone()).collect();
        let chosen = selected_on_open(&self.built, self.name.as_deref(), &outputs).unwrap_or(0);
        self.built = layout(&outputs);
        self.look.chosen = chosen;
        self.look.hovered = None;
        self.under = None;
        self.name = outputs.get(chosen).map(|o| o.name.clone());
        let focused: Vec<bool> = frozen.windows.iter().map(|(w, _)| w.focused).collect();
        self.look.window = initially_selected(&focused);
        self.look.accent = hex(self.session.accent);
        let (w, h) = self.size();
        let fits = |r: &Rect| r.x >= 0.0 && r.y >= 0.0 && r.x + r.w <= w && r.y + r.h <= h;
        self.area = self.area.filter(fits).or(Some(initial_selection(w, h)));
        self.keys = None;
        self.grab = None;
        self.picker = None;
    }

    /// Lets the other monitors follow.
    fn tell(&self) {
        for other in &self.others {
            let look = self.look.clone();
            other.update(move |o: &mut Other, _| o.look = look);
        }
    }

    fn ask(&self, shot: Shot) {
        self.cmds.send(Cmd::Shot(shot));
    }

    fn mode(&mut self, mode: Mode) {
        if self.look.record && mode == Mode::Window {
            return;
        }
        self.look.mode = mode;
        self.tell();
    }

    /// Switches between pictures and recordings. A window alone can't be recorded.
    fn record(&mut self, on: bool) {
        self.look.record = on && self.session.shot.records;
        if !self.look.record {
            self.picker = None;
        }
        if self.look.record && self.look.mode == Mode::Window {
            self.look.mode = Mode::Area;
        }
        self.tell();
    }

    fn pointer(&mut self) {
        self.look.pointer = !self.look.pointer;
        self.tell();
    }

    fn microphone(&mut self) {
        if self.look.record {
            self.look.microphone = !self.look.microphone;
            if !self.look.microphone && self.picker == Some(Source::Microphone) {
                self.picker = None;
            }
            self.tell();
        }
    }

    fn webcam(&mut self) {
        if self.look.record {
            self.look.webcam = !self.look.webcam;
            if !self.look.webcam && self.picker == Some(Source::Camera) {
                self.picker = None;
            }
            self.tell();
        }
    }

    fn toggle_picker(&mut self, source: Source) {
        self.picker = (self.picker != Some(source)).then_some(source);
    }

    fn pick_source(&mut self, source: Source, value: String) {
        self.picker = None;
        let sources = &mut Arc::make_mut(&mut self.session).shot.sources;
        match source {
            Source::Camera => {
                sources.camera = value.clone();
                self.ask(Shot::Camera(value));
            }
            Source::Microphone => {
                sources.microphone = value.clone();
                self.ask(Shot::Microphone(value));
            }
        }
    }

    #[cfg(test)]
    pub fn records(&self) -> bool {
        self.look.record
    }

    fn choose(&mut self, screen: usize) {
        let Some(open) = &self.look.open else {
            return;
        };
        if let Some((output, _)) = open.screens.get(screen) {
            self.name = Some(output.name.clone());
            self.look.chosen = screen;
            self.tell();
        }
    }

    fn choose_window(&mut self, window: usize) {
        self.look.window = Some(window);
        self.tell();
    }

    fn hover(&mut self, screen: usize, on: bool) {
        let gone = !on && self.look.hovered == Some(screen);
        if on || gone {
            self.look.hovered = on.then_some(screen);
            self.tell();
        }
    }

    fn capture(&mut self) {
        let Some(open) = &self.look.open else {
            return;
        };
        if self.look.record {
            let screen = |i: usize| open.screens.get(i).map(|(o, _)| o.rect);
            let Some(primary) = screen(open.primary()) else {
                return;
            };
            let area = self.area.filter(|_| self.look.mode == Mode::Area);
            let chosen =
                recording::chosen(area, primary, screen(self.look.chosen).unwrap_or(primary));
            if let Some(area) = chosen {
                self.ask(Shot::Record(
                    area,
                    self.look.pointer,
                    self.look.microphone,
                    self.look.webcam,
                ));
            }
            return;
        }
        let shot = match self.look.mode {
            Mode::Area => match self.area {
                Some(a) if a.w >= 1.0 && a.h >= 1.0 => {
                    Shot::Area(open.primary(), a, self.size(), self.look.pointer)
                }
                _ => return,
            },
            Mode::Screen => Shot::Screen(self.look.chosen, self.look.pointer),
            Mode::Window => match self.look.window {
                Some(window) => Shot::Window(window),
                None if open.windows.is_empty() => return,
                // None chosen: as GNOME, nothing is saved and the tool closes.
                None => Shot::Close,
            },
        };
        self.ask(shot);
    }

    fn dragged(&mut self, d: &Drag) {
        let press = (f64::from(d.start_x), f64::from(d.start_y));
        match (self.look.mode, d.phase) {
            (Mode::Screen, Phase::Down) => {
                self.picker = None;
                let primary = self.look.open.as_ref().map(|f| f.primary());
                return self.choose(primary.unwrap_or(0));
            }
            (Mode::Area, Phase::Down) => {
                self.picker = None;
                let (x, y) = press;
                let new = Rect {
                    x,
                    y,
                    w: 0.0,
                    h: 0.0,
                };
                let area = self.area.unwrap_or(new);
                self.grab = Some((hit(&area, x, y), area));
            }
            _ => {}
        }
        if let Some((grab, start)) = self.grab {
            let by = (f64::from(d.dx), f64::from(d.dy));
            if by != (0.0, 0.0) {
                self.area = Some(drag(grab, start, press, by, self.size()));
                self.keys = None;
            }
        }
        if d.phase == Phase::Up {
            self.grab = None;
        }
    }

    fn arrow(&mut self, to: Direction, mods: Mods) {
        let plain = !(mods.shift || mods.ctrl || mods.alt);
        match self.look.mode {
            Mode::Area => {
                let Some(area) = self.area else {
                    return;
                };
                let mut keys = self.keys.unwrap_or_else(|| SelectionKeys::new(area));
                let size = self.size();
                self.area = Some(keys.adjust(to, mods.alt, mods.ctrl, mods.shift, size));
                self.keys = Some(keys);
                let (x, y) = keys.cursor(mods.alt);
                self.ask(Shot::Pointer(x, y));
            }
            Mode::Screen if plain => {
                let rects: Vec<Rect> = self.built.iter().map(|(_, r)| *r).collect();
                if let Some(next) = neighbour(&rects, self.look.chosen, to) {
                    self.choose(next);
                }
            }
            Mode::Window if plain => {
                let Some(open) = &self.look.open else {
                    return;
                };
                let Some(from) = self.look.window else {
                    if !open.windows.is_empty() {
                        self.choose_window(0);
                    }
                    return;
                };
                let monitors: Vec<Rect> = open.screens.iter().map(|(o, _)| o.rect).collect();
                let slots: Vec<(usize, Rect)> = open
                    .windows
                    .iter()
                    .map(|(w, _)| (open.screen_of(w), w.slot))
                    .collect();
                if let Some(next) = window_neighbour(&monitors, &slots, from, to) {
                    self.choose_window(next);
                }
            }
            _ => {}
        }
    }

    fn key(&mut self, key: &KeyEvent) -> bool {
        let Some(binding) = binding(key) else {
            return false;
        };
        match binding {
            Binding::Close => {
                if self.picker.take().is_none() {
                    self.ask(Shot::Close);
                }
            }
            // There is nothing else to choose, and the keys are no program's.
            _ if self.look.pick.is_some() => {}
            Binding::Capture => self.capture(),
            Binding::Mode(mode) => self.mode(mode),
            Binding::Record => self.record(!self.look.record),
            Binding::Pointer => self.pointer(),
            Binding::Microphone => self.microphone(),
            Binding::Webcam => self.webcam(),
            Binding::Reset => {
                let (w, h) = self.size();
                let area = initial_selection(w, h);
                self.area = Some(area);
                self.keys = self.keys.map(|k| k.reset_area(area));
            }
            Binding::Arrow(to, mods) => self.arrow(to, mods),
            Binding::Nothing => {}
        }
        true
    }

    /// What a screen reader hears of the choice.
    fn choice(&self) -> String {
        let at = |what: &str, r: &Rect| {
            let Rect { x, y, w, h } = r;
            format!("{what} at x {x:.0}, y {y:.0}, width {w:.0}, height {h:.0}")
        };
        match (self.look.mode, &self.look.open, &self.area) {
            (Mode::Area, _, Some(area)) => at("Selected area", area),
            (Mode::Screen, Some(open), _) => match open.screens.get(self.look.chosen) {
                Some((o, _)) => at(&format!("Selected screen {}", o.name), &o.rect),
                None => String::new(),
            },
            _ => String::new(),
        }
    }
}

impl Picks for Tool {
    fn under(&mut self) -> &mut Option<(f32, f32)> {
        &mut self.under
    }

    fn picked(&mut self, color: color_picker::Rgb) {
        self.ask(Shot::Color(color));
    }
}

impl Picks for Other {
    fn under(&mut self) -> &mut Option<(f32, f32)> {
        &mut self.under
    }

    fn picked(&mut self, color: color_picker::Rgb) {
        self.tell(move |t| t.ask(Shot::Color(color)));
    }
}

/// The tool on a monitor that isn't the primary one.
pub struct Other {
    look: Look,
    screen: usize,
    under: Option<(f32, f32)>,
    tool: Option<OverlayHandle<Tool>>,
}

impl Other {
    pub fn new() -> Self {
        Self {
            look: Look::default(),
            screen: usize::MAX,
            under: None,
            tool: None,
        }
    }

    /// Which of the monitors it is on.
    pub fn put(&mut self, screen: usize) {
        self.screen = screen;
    }

    fn tell(&self, f: impl FnOnce(&mut Tool) + Send + 'static) {
        if let Some(tool) = &self.tool {
            tool.update(move |t: &mut Tool, _| f(t));
        }
    }
}

/// Lets the surfaces know each other.
pub fn join(tool: &OverlayHandle<Tool>, others: &[OverlayHandle<Other>]) {
    let list = others.to_vec();
    tool.update(move |t: &mut Tool, _| t.others = list);
    for other in others {
        let tool = tool.clone();
        other.update(move |o: &mut Other, _| o.tool = Some(tool));
    }
}

fn black(amount: f32) -> Color {
    Color::BLACK.alpha(amount)
}

/// The monitor as it was when the tool was opened, or as it is under the tool that records.
fn frozen(look: &Look, screen: usize, (w, h): (f32, f32)) -> El {
    let open = look.open.as_ref().filter(|_| !look.record);
    match open.and_then(|open| open.screens.get(screen)) {
        Some((_, screen)) => el()
            .absolute(0.0, 0.0)
            .size(w, h)
            .pixels(&screen.picture(look.pointer).pixels),
        None => el(),
    }
}

/// Behind the windows to choose from.
fn backdrop((w, h): (f32, f32)) -> El {
    el().absolute(0.0, 0.0)
        .size(w, h)
        .fill(Color::srgb(0x222226))
}

/// The frame of the chosen monitor, or the shade over one that isn't.
fn screen_choice(look: &Look, screen: usize, (w, h): (f32, f32)) -> El {
    let cover = el().absolute(0.0, 0.0).size(w, h);
    match look.chosen == screen {
        true => cover.border(2.0, Color::WHITE),
        false if look.hovered == Some(screen) => cover.fill(black(0.3)),
        false => cover.fill(black(0.5)),
    }
}

fn px(value: f64) -> f32 {
    value as f32
}

/// The shade around the area, its frame and its handles.
fn area(a: &Rect, (w, h): (f32, f32)) -> Vec<El> {
    let (x, y, aw, ah) = (px(a.x), px(a.y), px(a.w), px(a.h));
    let shade = |x: f32, y: f32, w: f32, h: f32| {
        el().absolute(x, y)
            .size(w.max(0.0), h.max(0.0))
            .fill(black(0.5))
    };
    let mut parts = vec![
        shade(0.0, 0.0, w, y),
        shade(0.0, y + ah, w, h - y - ah),
        shade(0.0, y, x, ah),
        shade(x + aw, y, w - x - aw, ah),
        el().absolute(x, y).size(aw, ah).border(2.0, Color::WHITE),
    ];
    let size = HANDLE as f32;
    for (cx, cy) in [(x, y), (x + aw, y), (x, y + ah), (x + aw, y + ah)] {
        let handle = el()
            .absolute(cx - size / 2.0, cy - size / 2.0)
            .size(size, size)
            .radius(size / 2.0)
            .fill(Color::WHITE)
            .box_shadow(Shadow {
                y: 1.0,
                blur: 4.0,
                color: black(0.2),
                ..Shadow::default()
            });
        parts.push(handle);
    }
    parts
}

fn button(key: &str, label: &str) -> El {
    col()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .items_center()
        .justify_center()
}

/// One of the buttons for what to take.
fn type_button(t: &Tool, (mode, key, label, icon): (Mode, &str, &str, &str)) -> El {
    let on = t.look.mode == mode;
    let (fill, hover) = match on {
        true => (0x414148, 0x414148),
        false => (shell::pick(0x2e2e33, 0x000000), 0x38383d),
    };
    let missing = t.look.record && mode == Mode::Window;
    let e = button(&format!("take-{key}"), label)
        .checked(on)
        .size(TYPE.0, TYPE.1)
        .gap(6.0)
        .radius(14.0)
        .fill(Color::srgb(fill))
        .hover_fill(Color::srgb(hover))
        .child(symbolic(icon, 32.0, Color::WHITE))
        .child(shell::line(label, shell::small(400.0)).a11y_hidden())
        .on_press(move |t: &mut Tool| t.mode(mode));
    let e = shell::outlined_if(on, e);
    match missing {
        true => e.opacity(0.5).disabled(true).preserve_focus_on_press(true),
        false => e,
    }
}

fn panel_width(recording: bool) -> f32 {
    if recording { RECORD_PANEL_W } else { PANEL.0 }
}

fn panel(t: &Tool) -> El {
    let types = Mode::all().map(|mode| type_button(t, mode));
    let small = |key: &str, label: &str, icon: &str, on: bool, can: bool| {
        let color = if on {
            Color::srgb(0x2e2e33)
        } else {
            Color::WHITE
        };
        let e = button(key, label)
            .checked(on)
            .size(40.0, 28.0)
            .radius(14.0)
            .fill(Color::WHITE.alpha(if on { 1.0 } else { 0.0 }))
            .child(symbolic(icon, 16.0, color));
        if can { shell::outlined(e) } else { e }
    };
    let dark = Color::srgb(shell::pick(0x2e2e33, 0x000000));
    let (records, recording) = (t.session.shot.records, t.look.record);
    let camera = small(
        "record",
        &tr("Record Screen"),
        "camera-web-symbolic",
        recording,
        records,
    );
    let camera = match records {
        true => camera.on_press(|t: &mut Tool| t.record(true)),
        false => camera
            .opacity(0.5)
            .disabled(true)
            .preserve_focus_on_press(true),
    };
    let kinds = row()
        .padding(3.0)
        .gap(3.0)
        .radius(17.0)
        .fill(shell::tint(0.1))
        .child(
            small(
                "photo",
                "Screenshot",
                "camera-photo-symbolic",
                !recording,
                true,
            )
            .on_press(|t: &mut Tool| t.record(false)),
        )
        .child(camera);
    let kinds = shell::outlined(kinds);
    let fill = if recording {
        Color::srgb(RECORD)
    } else {
        Color::WHITE
    };
    let capture = button("capture", &tr("Capture"))
        .size(48.0, 48.0)
        .radius(24.0)
        .border(4.0, Color::WHITE)
        .child(el().size(32.0, 32.0).radius(16.0).fill(fill))
        .on_press(|t: &mut Tool| t.capture());
    let round = |key: &str, label: &str, icon: &str, on: bool| {
        let e = button(key, label)
            .checked(on)
            .size(40.0, 40.0)
            .radius(20.0)
            .fill(match (on, shell::glass().screenshot) {
                (true, _) => Color::srgb(0x414148),
                (false, Some(_)) => Color::TRANSPARENT,
                (false, None) => dark,
            })
            .child(symbolic(icon, 16.0, Color::WHITE));
        shell::outlined_if(on, e)
    };
    let pointer = round(
        "show-pointer",
        &tr("Show Pointer"),
        "screenshot-ui-show-pointer-symbolic",
        t.look.pointer,
    )
    .on_press(|t: &mut Tool| t.pointer());
    let side = |part: El| row().grow(1.0).w(0.0).items_center().child(part);
    let mut end = row().grow(1.0).w(0.0).gap(6.0).items_center().justify_end();
    if recording {
        let webcam = round(
            "show-webcam",
            "Show Webcam",
            "camera-web-symbolic",
            t.look.webcam,
        )
        .on_press(|t: &mut Tool| t.webcam());
        let microphone = round(
            "record-microphone",
            "Record Microphone",
            "audio-input-microphone-symbolic",
            t.look.microphone,
        )
        .on_press(|t: &mut Tool| t.microphone());
        end = end.child(webcam).child(microphone);
    }
    let end = end.child(pointer);
    let bottom = row()
        .w_full()
        .grow(1.0)
        .items_center()
        .child(side(kinds))
        .child(capture)
        .child(end);
    let types_row = row().gap(12.0).children(types);
    let types_row = if recording {
        types_row.w_full().justify_center()
    } else {
        types_row
    };
    let panel = col()
        .key("screenshot-panel")
        .role("toolbar")
        .label(tr_or("Screen Capture", "Screenshot"))
        .hit()
        .size(panel_width(recording), PANEL.1)
        .px(18.0)
        .pt(18.0)
        .pb(12.0)
        .gap(12.0)
        .radius(32.0)
        .fill(dark)
        .border(shell::pick(1.0, 2.0), shell::tint(shell::pick(0.02, 0.4)))
        .child(types_row)
        .child(bottom);
    // Over the picture of the screen, which this window draws itself.
    match shell::glass().screenshot {
        Some((color, radius)) => panel.radius(radius).fill(color).backdrop_blur(24.0),
        None => panel,
    }
}

/// The windows to choose from on this monitor.
fn windows(look: &Look, screen: usize) -> Vec<(usize, El)> {
    let Some(open) = look.open.as_ref().filter(|_| look.mode == Mode::Window) else {
        return Vec::new();
    };
    let here = |i: &usize| open.screen_of(&open.windows[*i].0) == screen;
    let all = (0..open.windows.len()).filter(here);
    all.map(|i| (i, window(look, open, i))).collect()
}

/// A window to choose, where the compositor laid it out.
fn window(look: &Look, open: &Frozen, i: usize) -> El {
    let accent = look.accent.unwrap_or(Color::srgb(0x3584e4));
    let (shot, picture) = &open.windows[i];
    let on = look.window == Some(i);
    let (w, h) = (px(shot.slot.w).max(1.0), px(shot.slot.h).max(1.0));
    let title = match shot.title.as_str() {
        "" => &tr("Window"),
        title => title,
    };
    let border = match on {
        true => accent,
        false => shell::pick(accent.alpha(0.0), shell::tint(0.4)),
    };
    let mut frame = button(&format!("shot-window-{i}"), title)
        .a11y_selected(on)
        .absolute(
            px(shot.slot.x) - WINDOW_BORDER,
            px(shot.slot.y) - WINDOW_BORDER,
        )
        .size(w + 2.0 * WINDOW_BORDER, h + 2.0 * WINDOW_BORDER)
        .radius(12.0)
        .border(WINDOW_BORDER, border)
        .child(el().size(w, h).pixels(&picture.pixels));
    if on {
        let check = col()
            .size(48.0, 48.0)
            .items_center()
            .justify_center()
            .radius(24.0)
            .fill(accent)
            .child(symbolic("object-select-symbolic", 24.0, Color::WHITE));
        let middle = |all: f32, part: f32| WINDOW_BORDER + (all - part) / 2.0;
        frame = frame.child(check.absolute(middle(w, 48.0), middle(h, 48.0)));
    }
    frame
}

/// The keys where nothing has them.
pub fn key(t: &mut Tool, key: &KeyEvent, _: &mut Tx) -> bool {
    t.look.open.is_some() && t.key(key)
}

pub fn view(t: &Tool, cx: &mut Cx<Tool>) -> El {
    shell::focus_ring(cx);
    let Some(open) = &t.look.open else {
        return el();
    };
    let primary = open.primary();
    let (w, h) = t.size();
    let size = (px(w), px(h));
    if let Some(pointer) = t.look.pick {
        return color_picker::view::<Tool>(&open.screens[primary].1.plain, size, pointer, t.under)
            .key("screenshot")
            .focusable(true)
            .on_key_preview(|t: &mut Tool, key, _| t.key(key));
    }
    let mut canvas = el()
        .key("canvas")
        .role("img")
        .label(t.choice())
        .absolute(0.0, 0.0)
        .size(size.0, size.1)
        .on_drag(|t: &mut Tool, d, _| t.dragged(d))
        .on_hover_change(move |t: &mut Tool, on, _| t.hover(primary, on));
    canvas = match t.look.mode {
        Mode::Window => canvas.child(backdrop(size)),
        Mode::Screen => {
            let choice = screen_choice(&t.look, primary, size);
            canvas.child(frozen(&t.look, primary, size)).child(choice)
        }
        Mode::Area => {
            let parts = t.area.iter().flat_map(|a| area(a, size));
            canvas.child(frozen(&t.look, primary, size)).children(parts)
        }
    };
    let windows = windows(&t.look, primary)
        .into_iter()
        .map(|(i, w)| w.on_press(move |t: &mut Tool| t.choose_window(i)));
    let panel_w = panel_width(t.look.record);
    let at = (
        ((size.0 - panel_w) / 2.0).floor(),
        size.1 - PANEL_BOTTOM - PANEL.1,
    );
    let close = button("close-screenshot", &tr("Close"))
        .absolute(at.0 + panel_w - 30.0, at.1 - 18.0)
        .size(CLOSE, CLOSE)
        .radius(CLOSE / 2.0)
        .fill(Color::srgb(0x3f3f46).alpha(0.98))
        .box_shadow(Shadow {
            y: 2.0,
            blur: 4.0,
            color: black(0.2),
            ..Shadow::default()
        })
        .child(symbolic(
            "window-close-symbolic",
            24.0,
            Color::srgb(0xfafafb),
        ))
        .on_press(|t: &mut Tool| t.ask(Shot::Close));
    let close = match shell::look().high_contrast {
        true => close.border(2.0, shell::tint(0.4)),
        false => close,
    };
    let mut root = el()
        .key("screenshot")
        .role("dialog")
        .label(tr_or("Screen Capture", "Screenshot"))
        .size(size.0, size.1)
        .focusable(true)
        .on_key_preview(|t: &mut Tool, key, _| t.key(key))
        .child(canvas)
        .children(windows);
    if let Some((card, menu)) = sources_card(t, at, panel_w) {
        root = root.child(card);
        if let Some(menu) = menu {
            root = root.child(menu);
        }
    }
    root.child(panel(t).absolute(at.0, at.1)).child(close)
}

fn source_row(key: &str, label: &str, icon: &str, chosen: &str, open: bool, source: Source) -> El {
    let e = row()
        .key(key.to_owned())
        .role("button")
        .label(format!("{label}: {chosen}"))
        .focusable(true)
        .w_full()
        .h(SOURCES_ROW)
        .px(8.0)
        .gap(8.0)
        .radius(12.0)
        .items_center()
        .hover_fill(shell::tint(0.08))
        .child(symbolic(icon, 16.0, Color::WHITE))
        .child(
            shell::line(chosen, shell::body())
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden(),
        )
        .child(symbolic("pan-down-symbolic", 16.0, Color::WHITE))
        .on_press(move |t: &mut Tool| t.toggle_picker(source));
    shell::outlined_if(open, e)
}

fn sources_menu(
    source: Source,
    choices: &[(String, String)],
    saved: &str,
    card_at: (f32, f32),
    panel_w: f32,
) -> El {
    let (selected_key, _) = Sources::chosen(choices, saved);
    let prefix = match source {
        Source::Camera => "camera",
        Source::Microphone => "microphone",
    };
    let dark = Color::srgb(shell::pick(0x2e2e33, 0x000000));
    let items: Vec<El> = choices
        .iter()
        .enumerate()
        .map(|(i, (value, label))| {
            let active = value == selected_key;
            let value = value.clone();
            let check = if active {
                symbolic("object-select-symbolic", 16.0, Color::WHITE)
            } else {
                el().size(16.0, 16.0)
            };
            row()
                .key(format!("{prefix}-choice-{i}"))
                .role("menuitem")
                .label(label.clone())
                .focusable(true)
                .w_full()
                .h(SOURCE_CHOICE_H)
                .px(8.0)
                .gap(8.0)
                .radius(10.0)
                .items_center()
                .hover_fill(shell::tint(0.1))
                .child(check)
                .child(shell::line(label, shell::body()).grow(1.0).min_w(0.0))
                .on_press(move |t: &mut Tool| t.pick_source(source, value.clone()))
        })
        .collect();
    let pad = 2.0 * SOURCES_MENU_PAD;
    let menu_h = (choices.len() as f32 * SOURCE_CHOICE_H + pad).min(SOURCES_MENU_H);
    // Each menu keeps its own place in its list.
    let list_key = match source {
        Source::Camera => "camera-choices",
        Source::Microphone => "microphone-choices",
    };
    let list = col().w_full().max_h(SOURCES_MENU_H - pad).children(items);
    let menu_y = (card_at.1 - menu_h - 6.0).max(12.0);
    let menu_w = panel_w - 24.0;
    let menu = col()
        .key("sources-menu")
        .role("menu")
        .hit()
        .w(menu_w)
        .padding(SOURCES_MENU_PAD)
        .radius(16.0)
        .fill(dark)
        .border(shell::pick(1.0, 2.0), shell::tint(shell::pick(0.08, 0.4)))
        .box_shadow(Shadow {
            y: 4.0,
            blur: 16.0,
            color: black(0.3),
            ..Shadow::default()
        })
        .child(shell::scrolling(list, list_key, 0.0))
        .absolute(card_at.0 + 12.0, menu_y);
    match shell::glass().screenshot {
        Some((color, radius)) => menu
            .radius(radius.min(16.0))
            .fill(color)
            .backdrop_blur(24.0),
        None => menu,
    }
}

fn sources_card(t: &Tool, panel_at: (f32, f32), panel_w: f32) -> Option<(El, Option<El>)> {
    if !t.look.record {
        return None;
    }
    let sources = &t.session.shot.sources;
    let mut rows = Vec::new();
    if t.look.webcam {
        let choices = sources.camera_choices();
        let (_, shown) = Sources::chosen(&choices, &sources.camera);
        rows.push(source_row(
            "choose-camera",
            "Camera",
            "camera-web-symbolic",
            shown,
            t.picker == Some(Source::Camera),
            Source::Camera,
        ));
    }
    if t.look.microphone {
        let choices = sources.microphone_choices();
        let (_, shown) = Sources::chosen(&choices, &sources.microphone);
        rows.push(source_row(
            "choose-microphone",
            &tr("Microphone"),
            "audio-input-microphone-symbolic",
            shown,
            t.picker == Some(Source::Microphone),
            Source::Microphone,
        ));
    }
    if rows.is_empty() {
        return None;
    }
    let height = rows.len() as f32 * SOURCES_ROW + 2.0 * SOURCES_PAD_Y;
    let card_at = (panel_at.0, panel_at.1 - height - SOURCES_GAP);
    let dark = Color::srgb(shell::pick(0x2e2e33, 0x000000));
    let card = col()
        .key("sources-card")
        .role("group")
        .label("Recording Sources")
        .hit()
        .size(panel_w, height)
        .px(12.0)
        .py(SOURCES_PAD_Y)
        .radius(24.0)
        .fill(dark)
        .border(shell::pick(1.0, 2.0), shell::tint(shell::pick(0.02, 0.4)))
        .children(rows)
        .absolute(card_at.0, card_at.1);
    let card = match shell::glass().screenshot {
        Some((color, radius)) => card
            .radius(radius.min(24.0))
            .fill(color)
            .backdrop_blur(24.0),
        None => card,
    };
    let menu = t.picker.map(|source| match source {
        Source::Camera => sources_menu(
            source,
            &sources.camera_choices(),
            &sources.camera,
            card_at,
            panel_w,
        ),
        Source::Microphone => sources_menu(
            source,
            &sources.microphone_choices(),
            &sources.microphone,
            card_at,
            panel_w,
        ),
    });
    Some((card, menu))
}

pub fn other(o: &Other, _: &mut Cx<Other>) -> El {
    let shown = o.look.open.as_ref();
    let Some((output, screen)) = shown.and_then(|f| f.screens.get(o.screen)) else {
        return el();
    };
    let size = (px(output.rect.w), px(output.rect.h));
    if let Some(pointer) = o.look.pick {
        return color_picker::view::<Other>(&screen.plain, size, pointer, o.under);
    }
    let page = el()
        .key("canvas")
        .role("img")
        .label(format!("Screen {}", output.name))
        .size(size.0, size.1)
        .on_hover_change(|o: &mut Other, on, _| {
            let screen = o.screen;
            o.tell(move |t| t.hover(screen, on));
        })
        .on_press(|o: &mut Other| {
            let screen = o.screen;
            if o.look.mode == Mode::Screen {
                o.tell(move |t| t.choose(screen));
            }
        });
    match o.look.mode {
        Mode::Window => {
            let windows = windows(&o.look, o.screen)
                .into_iter()
                .map(|(i, w)| w.on_press(move |o: &mut Other| o.tell(move |t| t.choose_window(i))));
            page.child(backdrop(size)).children(windows)
        }
        Mode::Area => page.child(frozen(&o.look, o.screen, size)).child(
            el().absolute(0.0, 0.0)
                .size(size.0, size.1)
                .fill(black(0.5)),
        ),
        Mode::Screen => page
            .child(frozen(&o.look, o.screen, size))
            .child(screen_choice(&o.look, o.screen, size)),
    }
}
