//! The icons other programs put in the top bar (StatusNotifier items), and their menus.
//!
//! A thread of its own talks to those programs, so that one that hangs delays only its own
//! answers. What they say isn't trusted: words are cut to a length and to one line, menus to a
//! number of rows, and pictures are made small there, before the surfaces get them.
//!
//! The thread owns `org.kde.StatusNotifierWatcher` only while the tray is on: programs hide in a
//! tray that says it is there. When it is off they fall back to what they do without one.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rune::Pixels;
use rune::image::{ImageLimits, raster_rgba_contain, svg_rgba};
use tuna_extension::tray::TrayIdentity;
use tuna_shell_host::watcher::{
    Change, ItemInfo, ItemMethods, MenuNode, Toggle, WatcherBus, split_service,
};

use crate::session::Same;
use crate::tray_identity::read_identity;

/// More programs than this in the tray are left out.
const MOST_ITEMS: usize = 32;
/// Rows of a whole menu, and how deep its submenus go.
const MOST_ROWS: usize = 400;
const MOST_LEVELS: usize = 8;
/// Letters of a name, a tooltip or a row, and of the words beside an icon.
const LONGEST: usize = 200;
const LONGEST_LABEL: usize = 40;
/// Bytes of a picture's file, and pixels along the side of a picture.
const BIGGEST_FILE: u64 = 1 << 20;
const BIGGEST_SIDE: i32 = 1024;
/// Icons are 16 points; this is enough for twice the density.
const ICON_PIXELS: u32 = 32;
/// Folders and files looked at in a program's own icon folder.
const MOST_FILES: usize = 4000;
/// How often the name is asked for again while another program has it.
const RETRY: Duration = Duration::from_secs(2);
/// The least time between two readings of all items, however often they say they changed.
const SETTLE: Duration = Duration::from_millis(50);

type Picture = Same<Option<Pixels>>;

/// An icon in the top bar.
#[derive(Clone, Debug, PartialEq)]
pub struct TrayItem {
    /// Stands for the program in what the surfaces ask.
    pub id: u64,
    pub name: String,
    /// Words beside the icon.
    pub label: String,
    pub tooltip: String,
    pub icon: Picture,
    pub menu: Vec<TrayRow>,
    /// A double click does something.
    pub activates: bool,
    /// For the extensions that stand for a program in the tray.
    pub identity: TrayIdentity,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    Check(bool),
    Radio(bool),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrayRow {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    pub mark: Mark,
    pub icon: Picture,
    /// `Some` opens below the row.
    pub rows: Option<Vec<TrayRow>>,
}

/// What the surfaces ask of a tray item, by [`TrayItem::id`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayAsk {
    Activate(u64),
    /// What a middle click does.
    Second(u64),
    /// So many steps of the wheel, down or (true) to the right.
    Scroll(u64, i32, bool),
    /// A row was picked.
    Pick(u64, i32),
    /// The menu (0) or one of its submenus was opened or closed.
    Opened(u64, i32, bool),
}

impl TrayAsk {
    /// The program may answer with a window, which the compositor brings to the front only for a
    /// token. True when the program takes one.
    fn wants_token(&self, methods: ItemMethods) -> bool {
        let opens = matches!(self, Self::Activate(_) | Self::Second(_) | Self::Pick(..));
        opens && methods.activation_token
    }
}

enum Message {
    Ask(TrayAsk),
    Changed(Change),
    Stop,
}

/// The tray while it is on. Dropping it gives the watcher's name back.
pub struct Tray(mpsc::Sender<Message>);

impl Tray {
    /// `changed` gets every new list of items, on the thread that calls this.
    pub fn start(changed: impl Fn(Vec<TrayItem>) + 'static) -> Option<Self> {
        let (send, requests) = mpsc::channel();
        let (items, lists) = async_channel::unbounded();
        let wake = send.clone();
        std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || work(&requests, &wake, &items))
            .inspect_err(|e| eprintln!("runa-tuna: no tray: {e}"))
            .ok()?;
        glib::spawn_future_local(async move {
            while let Ok(list) = lists.recv().await {
                changed(list);
            }
        });
        Some(Self(send))
    }

    pub fn ask(&self, ask: TrayAsk) {
        let _ = self.0.send(Message::Ask(ask));
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let _ = self.0.send(Message::Stop);
    }
}

/// What is known of a program from before.
struct Known {
    id: u64,
    methods: ItemMethods,
    menu_path: Option<String>,
    menu: Vec<MenuNode>,
    /// The menu has to be read again.
    stale: bool,
    rows: Vec<TrayRow>,
    /// What the picture was made of.
    look: Look,
    icon: Picture,
    /// What it calls itself, and its processes.
    owner: (String, Vec<String>),
}

#[derive(Clone, Default, PartialEq)]
struct Look {
    name: String,
    folder: String,
    pixels: Option<(i32, i32, Vec<u8>)>,
}

#[derive(Default)]
struct Items {
    known: HashMap<String, Known>,
    last: Vec<TrayItem>,
    next: u64,
    /// To ask who an item belongs to.
    session: Option<gio::DBusConnection>,
}

impl Items {
    fn service(&self, id: u64) -> Option<(&str, &Known)> {
        let found = self.known.iter().find(|(_, k)| k.id == id);
        found.map(|(service, known)| (service.as_str(), known))
    }

    /// Does what was asked. True when everything has to be read again.
    fn serve(&mut self, bus: &WatcherBus, message: Message) -> bool {
        match message {
            Message::Stop => false,
            Message::Changed(Change::Items) => true,
            Message::Changed(Change::Menu(sender)) => {
                for (service, known) in &mut self.known {
                    let (name, _) = split_service(service);
                    // Who owns a well-known name isn't known here.
                    known.stale |= name == sender || !name.starts_with(':');
                }
                true
            }
            Message::Ask(ask) => self.ask(bus, &ask),
        }
    }

    fn ask(&mut self, bus: &WatcherBus, ask: &TrayAsk) -> bool {
        let (TrayAsk::Activate(id)
        | TrayAsk::Second(id)
        | TrayAsk::Scroll(id, ..)
        | TrayAsk::Pick(id, _)
        | TrayAsk::Opened(id, ..)) = *ask;
        let Some((service, known)) = self.service(id) else {
            return false;
        };
        let (service, path) = (service.to_owned(), known.menu_path.clone());
        if ask.wants_token(known.methods)
            && let Some(token) = crate::tokens::mint(None)
        {
            bus.provide_activation_token(&service, &token);
        }
        match (ask, path) {
            (TrayAsk::Activate(_), _) => {
                bus.activate(&service);
            }
            (TrayAsk::Second(_), _) => {
                bus.secondary_activate(&service, known.methods, 0);
            }
            (TrayAsk::Scroll(_, by, across), _) => {
                bus.scroll(
                    &service,
                    *by,
                    if *across { "horizontal" } else { "vertical" },
                );
            }
            (TrayAsk::Pick(_, row), Some(path)) => {
                bus.menu_event(&service, &path, *row, "clicked");
            }
            (TrayAsk::Opened(_, row, open), Some(path)) => {
                let what = if *open { "opened" } else { "closed" };
                bus.menu_event(&service, &path, *row, what);
                // Some fill their menus only now.
                if *open && bus.about_to_show(&service, &path, *row) {
                    self.known.values_mut().for_each(|k| k.stale |= k.id == id);
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    /// Reads all items. `None` when nothing changed.
    fn read(&mut self, bus: &WatcherBus) -> Option<Vec<TrayItem>> {
        let registered = bus.registered();
        let live = bus.prune_vanished(&registered);
        let gone: Vec<String> = registered
            .into_iter()
            .filter(|s| !live.contains(s))
            .collect();
        bus.forget(&gone);
        self.known.retain(|service, _| live.contains(service));
        let mut items = Vec::new();
        for service in live.iter().take(MOST_ITEMS) {
            let Some(info) = bus.fetch_info(service).filter(ItemInfo::visible) else {
                continue;
            };
            items.push(self.item(bus, service, &info));
        }
        // The newest first, as the AppIndicator extension has them.
        items.reverse();
        (items != self.last).then(|| {
            self.last.clone_from(&items);
            items
        })
    }

    fn item(&mut self, bus: &WatcherBus, service: &str, info: &ItemInfo) -> TrayItem {
        let session = &self.session;
        let known = self.known.entry(service.to_owned()).or_insert_with(|| {
            self.next += 1;
            let owner = session.as_ref().map(|bus| read_identity(bus, service));
            Known {
                id: self.next,
                methods: bus.item_methods(service),
                menu_path: None,
                menu: Vec::new(),
                stale: true,
                rows: Vec::new(),
                look: Look::default(),
                icon: Picture::default(),
                owner: owner.unwrap_or_default(),
            }
        });
        if known.menu_path != info.menu_path || known.stale {
            known.menu_path.clone_from(&info.menu_path);
            let path = info.menu_path.as_deref();
            let menu = path.and_then(|path| bus.menu_tree(service, path));
            let menu = menu.unwrap_or_default();
            if menu != known.menu {
                known.rows = rows(&menu);
                known.menu = menu;
            }
            known.stale = false;
        }
        let look = look(info);
        if look != known.look {
            known.icon = Same::new(picture(&look));
            known.look = look;
        }
        let tooltip = [&info.tooltip_title, &info.tooltip_body];
        let tooltip: Vec<String> = tooltip
            .map(|t| words(t, LONGEST))
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect();
        TrayItem {
            id: known.id,
            name: words(info.accessible_name(), LONGEST),
            label: words(&info.label, LONGEST_LABEL),
            tooltip: tooltip.join("\n"),
            icon: known.icon.clone(),
            menu: known.rows.clone(),
            activates: known.methods.activate,
            identity: TrayIdentity {
                id: known.owner.0.clone(),
                title: info.title.clone(),
                processes: known.owner.1.clone(),
            },
        }
    }
}

/// The tray's thread.
fn work(
    requests: &mpsc::Receiver<Message>,
    wake: &mpsc::Sender<Message>,
    lists: &async_channel::Sender<Vec<TrayItem>>,
) {
    let mut bus = WatcherBus::new();
    let mut items = Items {
        session: gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok(),
        ..Items::default()
    };
    let (mut connected, mut watching, mut stale) = (false, false, true);
    loop {
        if !connected && bus.ensure() {
            connected = true;
            let wake = wake.clone();
            watching = bus.watch(move |change| {
                let _ = wake.send(Message::Changed(change));
            });
        }
        if connected && stale {
            // One reading answers all that came meanwhile, and what the user does goes first.
            let until = Instant::now() + SETTLE;
            while let Ok(message) =
                requests.recv_timeout(until.saturating_duration_since(Instant::now()))
            {
                if matches!(message, Message::Stop) {
                    return;
                }
                items.serve(&bus, message);
            }
            if let Some(list) = items.read(&bus)
                && lists.send_blocking(list).is_err()
            {
                return;
            }
        }
        let message = match watching {
            true => requests.recv().ok(),
            false => match requests.recv_timeout(RETRY) {
                Ok(message) => Some(message),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    stale = true;
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => None,
            },
        };
        match message {
            None | Some(Message::Stop) => return,
            Some(message) => stale = items.serve(&bus, message),
        }
    }
}

/// What a program wrote, as one line of at most `most` letters.
fn words(text: &str, most: usize) -> String {
    // The last ones turn the direction of all that follows.
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let mut line = String::new();
    for (i, c) in text.trim().chars().enumerate() {
        if i == most {
            line.push('…');
            break;
        }
        line.push(if hidden(c) { ' ' } else { c });
    }
    line
}

fn rows(menu: &[MenuNode]) -> Vec<TrayRow> {
    let mut left = MOST_ROWS;
    some_rows(menu, MOST_LEVELS, &mut left)
}

fn some_rows(menu: &[MenuNode], levels: usize, left: &mut usize) -> Vec<TrayRow> {
    let mut rows = Vec::new();
    // Two rows with one number couldn't be told apart.
    let mut seen = HashSet::new();
    for node in menu {
        if *left == 0 {
            break;
        }
        if !node.separator && !seen.insert(node.id) {
            continue;
        }
        *left -= 1;
        let icon = match (node.icon_name.is_empty(), node.icon_data.is_empty()) {
            (false, _) => named(&node.icon_name, ""),
            (true, false) => raster(&node.icon_data),
            (true, true) => None,
        };
        rows.push(TrayRow {
            id: node.id,
            label: words(&node.label, LONGEST),
            enabled: node.enabled,
            separator: node.separator,
            mark: match node.toggle {
                Toggle::None => Mark::None,
                Toggle::Check(on) => Mark::Check(on),
                Toggle::Radio(on) => Mark::Radio(on),
            },
            icon: Same::new(icon),
            rows: (node.submenu && levels > 1).then(|| some_rows(&node.children, levels - 1, left)),
        });
    }
    rows
}

fn look(info: &ItemInfo) -> Look {
    let (name, pixels) = info.current_icon();
    let named = !name.is_empty();
    Look {
        name: name.to_owned(),
        folder: info.icon_theme_path.clone(),
        pixels: if named { None } else { best(pixels) },
    }
}

/// The smallest picture that is big enough, else the biggest.
fn best(all: &[(i32, i32, Vec<u8>)]) -> Option<(i32, i32, Vec<u8>)> {
    let fits = |side: i32| (1..=BIGGEST_SIDE).contains(&side);
    let whole = |w: i32, h: i32, bytes: &[u8]| bytes.len() == w as usize * h as usize * 4;
    let usable = all
        .iter()
        .filter(|(w, h, bytes)| fits(*w) && fits(*h) && whole(*w, *h, bytes));
    let enough = |(w, h, _): &(i32, i32, Vec<u8>)| *w.max(h) >= ICON_PIXELS as i32;
    usable
        .clone()
        .filter(|p| enough(p))
        .min_by_key(|(w, h, _)| w * h)
        .or_else(|| usable.max_by_key(|(w, h, _)| w * h))
        .cloned()
}

fn picture(look: &Look) -> Option<Pixels> {
    let made = match &look.pixels {
        Some((w, h, argb)) => shrunk(*w as usize, *h as usize, argb),
        None if look.name.is_empty() => None,
        None => named(&look.name, &look.folder),
    };
    made.or_else(|| adw::icon::picture("image-missing-symbolic", 16, 2, rune::Color::WHITE))
}

/// A picture of ARGB words, with its sides halved until it is small.
fn shrunk(mut w: usize, mut h: usize, argb: &[u8]) -> Option<Pixels> {
    let mut rgba: Vec<[u8; 4]> = argb
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[a, r, g, b]| [r, g, b, a])
        .collect();
    if rgba.len() != w * h || rgba.is_empty() {
        return None;
    }
    while w.max(h) >= 2 * ICON_PIXELS as usize && w > 1 && h > 1 {
        let (half_w, half_h) = (w / 2, h / 2);
        let mut half = Vec::with_capacity(half_w * half_h);
        for y in 0..half_h {
            for x in 0..half_w {
                let four = [(0, 0), (1, 0), (0, 1), (1, 1)]
                    .map(|(dx, dy)| rgba[(2 * y + dy) * w + 2 * x + dx].map(u32::from));
                let alpha: u32 = four.iter().map(|p| p[3]).sum();
                // What can't be seen has no say in the colour.
                let mix = |i: usize| match alpha {
                    0 => 0,
                    _ => (four.iter().map(|p| p[i] * p[3]).sum::<u32>() / alpha) as u8,
                };
                half.push([mix(0), mix(1), mix(2), (alpha / 4) as u8]);
            }
        }
        (rgba, w, h) = (half, half_w, half_h);
    }
    Some(Pixels::from_rgba(w as u32, h as u32, rgba.into_flattened()))
}

/// An icon by its name, from the program's own folder first, or from a file.
fn named(name: &str, folder: &str) -> Option<Pixels> {
    if name.starts_with('/') {
        return file(Path::new(name));
    }
    if name.is_empty() || name.contains('/') || name.len() > 255 {
        return None;
    }
    let own = Path::new(folder);
    let own = own
        .is_absolute()
        .then(|| find(own, name))
        .flatten()
        .and_then(|path| file(&path));
    own.or_else(|| adw::icon::picture(name, 16, 2, rune::Color::WHITE))
}

/// The best file for this name anywhere in a program's own icon folder.
fn find(folder: &Path, name: &str) -> Option<PathBuf> {
    let mut folders = vec![(folder.to_owned(), 0)];
    let mut found: Vec<(u32, PathBuf)> = Vec::new();
    let mut left = MOST_FILES;
    while let Some((folder, depth)) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            left = left.checked_sub(1)?;
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                // hicolor/16x16/apps
                if depth < 4 {
                    folders.push((path, depth + 1));
                }
                continue;
            }
            let kind = path.extension().and_then(|e| e.to_str());
            if path.file_stem().and_then(|s| s.to_str()) != Some(name) {
                continue;
            }
            // Drawings fit any size; of the rest, the size in the path that is nearest.
            let size = path
                .components()
                .filter_map(|c| {
                    c.as_os_str()
                        .to_str()?
                        .split('x')
                        .next()?
                        .parse::<u32>()
                        .ok()
                })
                .next_back();
            match kind {
                Some("svg") => found.push((0, path)),
                Some("png") => {
                    found.push((1 + size.unwrap_or(1000).abs_diff(ICON_PIXELS), path));
                }
                _ => {}
            }
        }
    }
    found.sort();
    found.into_iter().next().map(|(_, path)| path)
}

/// Reads a picture, unless it is huge or something other than a file, which might never end.
fn file(path: &Path) -> Option<Pixels> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let about = file.metadata().ok()?;
    if !about.is_file() || about.len() > BIGGEST_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    file.by_ref()
        .take(BIGGEST_FILE)
        .read_to_end(&mut bytes)
        .ok()?;
    if path.extension().is_none_or(|e| e != "svg") {
        return raster(&bytes);
    }
    let (w, h, mut rgba) = svg_rgba(&bytes, ICON_PIXELS).ok()?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    if stem.ends_with("-symbolic") {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel[..3].fill(255);
        }
    }
    Some(Pixels::from_rgba(w, h, rgba))
}

fn raster(bytes: &[u8]) -> Option<Pixels> {
    let side = BIGGEST_SIDE as u32;
    let limits = ImageLimits::new()
        .with_max_side(side)
        .with_max_source_side(side);
    if bytes.len() as u64 > BIGGEST_FILE {
        return None;
    }
    let (w, h, rgba) = raster_rgba_contain(bytes, ICON_PIXELS, ICON_PIXELS, limits).ok()?;
    Some(Pixels::from_rgba(w, h, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: i32, label: &str) -> MenuNode {
        MenuNode {
            id,
            label: label.into(),
            enabled: true,
            separator: false,
            toggle: Toggle::None,
            icon_name: String::new(),
            icon_data: Vec::new(),
            submenu: false,
            children: Vec::new(),
        }
    }

    #[test]
    fn only_what_may_open_a_window_comes_with_a_token() {
        let takes = |activation_token| ItemMethods {
            activate: true,
            ayatana_secondary: false,
            activation_token,
        };
        let opens = [
            TrayAsk::Activate(1),
            TrayAsk::Second(1),
            TrayAsk::Pick(1, 2),
        ];
        assert!(opens.iter().all(|ask| ask.wants_token(takes(true))));
        assert!(!opens.iter().any(|ask| ask.wants_token(takes(false))));
        let others = [TrayAsk::Scroll(1, 1, false), TrayAsk::Opened(1, 0, true)];
        assert!(!others.iter().any(|ask| ask.wants_token(takes(true))));
    }

    #[test]
    fn words_are_one_short_line() {
        assert_eq!(words(" a\nb\u{202e}c ", 10), "a b c");
        assert_eq!(words("äöü", 2), "äö…");
        assert_eq!(words(&"x".repeat(5000), LONGEST).chars().count(), 201);
    }

    #[test]
    fn a_menu_has_an_end() {
        let many: Vec<_> = (0..5000).map(|i| node(i, "x")).collect();
        assert_eq!(rows(&many).len(), MOST_ROWS);
        let mut deep = node(1, "x");
        for i in 2..40 {
            let mut outer = node(i, "x");
            (outer.submenu, outer.children) = (true, vec![deep]);
            deep = outer;
        }
        let mut level = rows(&[deep]);
        let mut levels = 0;
        while let Some(inner) = level.into_iter().next().and_then(|r| r.rows) {
            level = inner;
            levels += 1;
        }
        assert_eq!(levels, MOST_LEVELS - 1);
        assert_eq!(rows(&[node(1, "a"), node(1, "b")]).len(), 1);
    }

    #[test]
    fn pictures_that_lie_about_their_size_are_left_out() {
        let full = |side: i32| (side, side, vec![255; (side * side * 4) as usize]);
        assert!(best(&[(16, 16, vec![0; 3])]).is_none());
        assert!(best(&[(i32::MAX, i32::MAX, Vec::new()), (-1, 4, Vec::new())]).is_none());
        assert!(best(&[full(BIGGEST_SIDE + 1)]).is_none());
        let sizes = [full(16), full(128), full(48)];
        assert_eq!(best(&sizes).unwrap().0, 48);
        assert_eq!(best(&sizes[..1]).unwrap().0, 16);
    }

    #[test]
    fn big_pictures_shrink_without_dark_edges() {
        // Red beside black that can't be seen.
        let pixel = |i: usize| match i % 2 {
            0 => [255, 255, 0, 0],
            _ => [0, 0, 0, 0],
        };
        let argb: Vec<u8> = (0..128 * 128).flat_map(pixel).collect();
        assert!(shrunk(128, 128, &argb).is_some());
        assert!(shrunk(128, 128, &argb[4..]).is_none());
    }

    #[test]
    fn only_small_files_are_pictures() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8"/></svg>"#;
        let apps = at("hicolor/scalable/apps");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(apps.join("own-icon.svg"), svg).unwrap();
        std::fs::write(at("huge.svg"), vec![b' '; BIGGEST_FILE as usize + 1]).unwrap();
        let root = folder.path().to_str().unwrap();
        assert!(named("own-icon", root).is_some());
        assert!(named("../own-icon", root).is_none());
        assert!(file(&at("huge.svg")).is_none());
        // Reading a pipe that nobody writes to would never end.
        let pipe = std::ffi::CString::new(at("pipe.png").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        assert!(file(&at("pipe.png")).is_none());
        assert!(file(Path::new("/dev/zero")).is_none());
    }
}
