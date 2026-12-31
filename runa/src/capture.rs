//! Screenshots. The compositor takes every picture, for the supervised shell only, and refuses
//! while the screen is locked; here they are kept while the user chooses, cut, copied and saved.
//!
//! An administrator can forbid saving. Then a screenshot goes to the clipboard and nowhere else.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gio::prelude::*;
use glib::Variant;
use rune::{ClipboardImage, Pixels};
use tuna_shell_control::gsettings::settings;

use crate::color_picker::Rgb;
use crate::recording::Area;
use crate::screenshot_rules::{ShotWindow, file_name, parse_windows};
use crate::screenshot_screens::{ShotOutput, parse_outputs};
use crate::screenshot_selection::Rect;
use crate::session::Same;

const NAME: &str = "org.gnome.Shell.Screenshot";
const PATH: &str = "/org/gnome/Shell/Screenshot";
const BIGGEST_FILE: u64 = 256 << 20;
/// A menu goes away before the picture is taken.
const MENU_GONE: Duration = Duration::from_millis(400);

/// A picture as the compositor took it.
#[derive(Clone)]
pub struct Picture {
    pub pixels: Pixels,
    image: Arc<ClipboardImage>,
}

impl Picture {
    fn new(image: ClipboardImage) -> Option<Self> {
        let rgba = image.to_rgba()?;
        let (w, h) = rgba.dimensions();
        Some(Self {
            pixels: Pixels::from_rgba(w, h, rgba.into_raw()),
            image: Arc::new(image),
        })
    }

    /// The same, drawn smoothly in the picker, where a window is far smaller than it is.
    fn shrunk(mut self) -> Self {
        self.pixels = crate::app_icons::with_mips(self.pixels);
        self
    }

    /// Takes the file away, whatever is in it.
    pub fn take(path: &Path) -> Option<Self> {
        let bytes = std::fs::metadata(path)
            .ok()
            .filter(|about| about.is_file() && about.len() <= BIGGEST_FILE)
            .and_then(|_| std::fs::read(path).ok());
        let _ = std::fs::remove_file(path);
        Self::new(ClipboardImage::from_png(bytes?)?)
    }
}

/// A monitor as it was, and where the pointer was on it the same with that.
pub struct Screen {
    pub plain: Picture,
    pub pointer: Option<Picture>,
}

impl Screen {
    pub fn picture(&self, pointer: bool) -> &Picture {
        let with = self.pointer.as_ref().filter(|_| pointer);
        with.unwrap_or(&self.plain)
    }
}

/// The frozen screen that the screenshot tool shows.
pub struct Frozen {
    pub screens: Vec<(ShotOutput, Screen)>,
    pub windows: Vec<(ShotWindow, Picture)>,
}

impl Frozen {
    pub fn primary(&self) -> usize {
        let primary = self.screens.iter().position(|(o, _)| o.primary);
        primary.unwrap_or(0)
    }

    /// The monitor that a window is on.
    pub fn screen_of(&self, window: &ShotWindow) -> usize {
        let on = |(o, _): &(ShotOutput, Screen)| o.name == window.output;
        self.screens.iter().position(on).unwrap_or(usize::MAX)
    }
}

/// What the clipboard receives once the surface has keyboard focus.
#[derive(Clone, Debug, PartialEq)]
pub enum CopyShot {
    Image(Same<ClipboardImage>),
    File(PathBuf),
}

/// Which camera and microphone a recording takes, from `org.tuna.shell.screenshot`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sources {
    /// Plugged-in cameras as `(name, name)`. `"Automatic"` is prepended when shown.
    pub cameras: Vec<(String, String)>,
    /// Plugged-in microphones as `(source_name, description)`. `"Default Microphone"` is prepended.
    pub microphones: Vec<(String, String)>,
    /// Saved `webcam-device`, empty for `"Automatic"`.
    pub camera: String,
    /// Saved `microphone-device`, empty for `"Default Microphone"`.
    pub microphone: String,
    /// The lists above are filled. Until then the saved devices stand.
    pub listed: bool,
}

impl Sources {
    pub fn camera_choices(&self) -> Vec<(String, String)> {
        self.choices("Automatic", &self.cameras, &self.camera)
    }

    pub fn microphone_choices(&self) -> Vec<(String, String)> {
        self.choices("Default Microphone", &self.microphones, &self.microphone)
    }

    fn choices(
        &self,
        first: &str,
        found: &[(String, String)],
        saved: &str,
    ) -> Vec<(String, String)> {
        let mut all = vec![(String::new(), first.to_owned())];
        all.extend(found.iter().cloned());
        if !self.listed && !saved.is_empty() {
            all.push((saved.to_owned(), saved.to_owned()));
        }
        all
    }

    pub fn chosen<'a>(choices: &'a [(String, String)], saved: &str) -> (&'a str, &'a str) {
        let found = choices
            .iter()
            .find(|(key, _)| key == saved)
            .or_else(|| choices.first());
        found.map_or(("", ""), |(k, v)| (k.as_str(), v.as_str()))
    }
}

/// What the tool was opened with, until it is closed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tool {
    pub open: Option<Same<Frozen>>,
    /// This computer can record the screen, and the tool was opened for that.
    pub records: bool,
    pub record: bool,
    /// It is open for a colour of the screen, not a picture: the size of the pointer.
    pub pick: Option<f32>,
    /// The surface keeps the keyboard, which the clipboard needs, but shows nothing.
    pub busy: bool,
    /// What goes on the clipboard, and a number that is another one for each.
    pub copy: (u32, Option<CopyShot>),
    /// Cameras and microphones plugged in, and which are chosen.
    pub sources: Sources,
}

/// What the tool says.
#[derive(Clone, Debug, PartialEq)]
pub enum Shot {
    Close,
    /// The picture or recording is on the clipboard, or never will be.
    Copied,
    /// Puts the pointer there on the primary monitor, after a key moved the area.
    Pointer(f64, f64),
    /// Saves the chosen camera device name (`""` for Automatic).
    Camera(String),
    /// Saves the chosen microphone source name (`""` for Default Microphone).
    Microphone(String),
    /// This part, in points, of a picture that is so big on the screen, with the pointer or
    /// without.
    Area(usize, Rect, (f64, f64), bool),
    Screen(usize, bool),
    Window(usize),
    /// This colour of the screen.
    Color(Rgb),
    /// Records this part of the desktop, with the pointer or without, with the microphone or
    /// without, and with the webcam bubble or without.
    Record(Area, bool, bool, bool),
}

/// What there is to say about a screenshot.
pub struct Taken {
    pub image: Option<ClipboardImage>,
    pub file: Option<PathBuf>,
}

/// Read for every picture, as in GNOME.
pub fn saves_to_disk() -> bool {
    settings("org.gnome.desktop.lockdown").is_none_or(|s| {
        !(crate::core::has(&s, "disable-save-to-disk") && s.boolean("disable-save-to-disk"))
    })
}

async fn ask(
    bus: &gio::DBusConnection,
    interface: &str,
    method: &str,
    args: Variant,
) -> Option<Variant> {
    let flags = gio::DBusCallFlags::NONE;
    let reply = bus
        .call_future(
            Some(NAME),
            PATH,
            interface,
            method,
            Some(&args),
            None,
            flags,
            10_000,
        )
        .await;
    reply
        .inspect_err(|e| eprintln!("runa-tuna: {method}: {e}"))
        .ok()
}

/// Has the compositor picture each monitor and each window, for the tool.
pub async fn freeze(bus: gio::DBusConnection) -> Option<Frozen> {
    let into = |name: &str| {
        let folder = glib::user_runtime_dir().join(name);
        (folder.to_string_lossy().into_owned(),).to_variant()
    };
    let own = "org.tuna.Screenshot";
    let outputs = ask(
        &bus,
        own,
        "ScreenshotOutputs",
        into("tuna-screenshot-outputs"),
    );
    let outputs = parse_outputs(&outputs.await?);
    let windows = ask(
        &bus,
        own,
        "ScreenshotWindows",
        into("tuna-screenshot-windows"),
    );
    let windows = windows
        .await
        .map_or(Vec::new(), |reply| parse_windows(&reply));
    let read = move || {
        let screens: Vec<_> = outputs
            .into_iter()
            .filter_map(|o| {
                // Both files go, whatever is in them.
                let pointer = o.pointer_path.as_deref();
                let pointer = pointer.and_then(|path| Picture::take(Path::new(path)));
                let plain = Picture::take(Path::new(&o.path))?;
                Some((o, Screen { plain, pointer }))
            })
            .collect();
        let windows = windows
            .into_iter()
            .filter_map(|w| Picture::take(Path::new(&w.path)).map(|p| (w, p.shrunk())))
            // One on a monitor that isn't shown couldn't be chosen.
            .filter(|(w, _)| screens.iter().any(|(o, _)| o.name == w.output))
            .collect();
        Frozen { screens, windows }
    };
    let frozen = gio::spawn_blocking(read).await.ok()?;
    if frozen.screens.is_empty() {
        eprintln!("runa-tuna: the compositor has no picture of the screen");
        return None;
    }
    Some(frozen)
}

/// Cuts, saves where that is allowed, and gives the picture back for the clipboard.
pub async fn take(frozen: Same<Frozen>, shot: Shot) -> Option<Taken> {
    let to_disk = saves_to_disk();
    let work = move || {
        let image = match shot {
            Shot::Screen(i, pointer) => {
                let screen = &frozen.screens.get(i)?.1;
                (*screen.picture(pointer).image).clone()
            }
            Shot::Window(i) => (*frozen.windows.get(i)?.1.image).clone(),
            Shot::Area(i, area, size, pointer) => {
                let screen = &frozen.screens.get(i)?.1;
                cut(&screen.picture(pointer).pixels, area, size)?
            }
            Shot::Close
            | Shot::Copied
            | Shot::Pointer(..)
            | Shot::Color(_)
            | Shot::Camera(..)
            | Shot::Microphone(..)
            | Shot::Record(..) => return None,
        };
        let file = to_disk.then(|| save(&image)).flatten();
        Some(Taken {
            image: Some(image),
            file,
        })
    };
    gio::spawn_blocking(work).await.ok()?
}

/// The part of a picture that is `size` big on the screen.
fn cut(pixels: &Pixels, area: Rect, size: (f64, f64)) -> Option<ClipboardImage> {
    pixels.with_rgba(|w, h, rgba| {
        let (sx, sy) = (f64::from(w) / size.0, f64::from(h) / size.1);
        let from = |at: f64, scale: f64, all: u32| {
            ((at * scale).round().max(0.0) as u32).min(all.saturating_sub(1))
        };
        let (x, y) = (from(area.x, sx, w), from(area.y, sy, h));
        let wide = |len: f64, scale: f64, room: u32| ((len * scale).round() as u32).clamp(1, room);
        let (cw, ch) = (wide(area.w, sx, w - x), wide(area.h, sy, h - y));
        let mut out = Vec::with_capacity(4 * cw as usize * ch as usize);
        for line in y..y + ch {
            let start = 4 * (line as usize * w as usize + x as usize);
            out.extend_from_slice(rgba.get(start..start + 4 * cw as usize)?);
        }
        ClipboardImage::from_rgba(cw, ch, &out)
    })?
}

/// Where the compositor's own screenshots go too.
fn save(image: &ClipboardImage) -> Option<PathBuf> {
    let pictures = std::env::var_os("XDG_PICTURES_DIR")
        .map(PathBuf::from)
        .or_else(|| glib::user_special_dir(glib::UserDirectory::Pictures))
        .unwrap_or_else(|| glib::home_dir().join("Pictures"));
    let path = pictures
        .join("Screenshots")
        .join(file_name(&jiff::ZonedDateTime::now().datetime()));
    let folder = path.parent()?;
    let written = std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&path, image.png()));
    written
        .inspect_err(|e| eprintln!("runa-tuna: {}: {e}", path.display()))
        .ok()?;
    Some(path)
}

/// What there is to say about a file that the compositor saved. As in GNOME, the picture goes to the
/// clipboard too.
fn saved(file: PathBuf) -> Taken {
    let bytes = std::fs::metadata(&file)
        .ok()
        .filter(|about| about.is_file() && about.len() <= BIGGEST_FILE)
        .and_then(|_| std::fs::read(&file).ok());
    Taken {
        image: bytes.and_then(ClipboardImage::from_png),
        file: Some(file),
    }
}

/// The method and arguments of a direct screenshot. No flash is asked for: GNOME shows no effect
/// for these keys, and a white screen is harsh on the eyes (#3964).
fn shot_call(window: bool, into: String) -> (&'static str, Variant) {
    match window {
        true => ("ScreenshotWindow", (true, false, false, into).to_variant()),
        false => ("Screenshot", (false, false, into).to_variant()),
    }
}

/// A picture of the whole screen or the focused window, with nothing to choose. The compositor
/// saves it, unless saving is forbidden: then it goes through a private file that is gone at once.
pub async fn shoot(bus: gio::DBusConnection, window: bool) -> Option<Taken> {
    glib::timeout_future(MENU_GONE).await;
    let scratch = (!saves_to_disk()).then(|| {
        glib::user_runtime_dir().join(format!("runa-screenshot-{}.png", std::process::id()))
    });
    let into = scratch.as_deref().unwrap_or(Path::new(""));
    let into = into.to_string_lossy().into_owned();
    let (method, args) = shot_call(window, into);
    let reply = ask(&bus, NAME, method, args).await;
    let done = reply.and_then(|r| r.get::<(bool, String)>());
    let done = done.filter(|(done, _)| *done);
    let Some(scratch) = scratch else {
        let (_, file) = done?;
        return gio::spawn_blocking(move || saved(file.into())).await.ok();
    };
    let read = move || Picture::take(&scratch).map(|p| (*p.image).clone());
    let image = gio::spawn_blocking(read).await.ok()?;
    done?;
    Some(Taken {
        image: Some(image?),
        file: None,
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Four by two pixels, each with its place in it.
    pub fn picture() -> Picture {
        let rgba: Vec<u8> = (0..8).flat_map(|i| [i, 0, 0, 255]).collect();
        Picture::new(ClipboardImage::from_rgba(4, 2, &rgba).unwrap()).unwrap()
    }

    /// The same with the pointer in the first pixel, where that was.
    pub fn screen(pointer: bool) -> Screen {
        let mut rgba: Vec<u8> = (0..8).flat_map(|i| [i, 0, 0, 255]).collect();
        rgba[1] = 200;
        let with = ClipboardImage::from_rgba(4, 2, &rgba).unwrap();
        Screen {
            plain: picture(),
            pointer: Picture::new(with).filter(|_| pointer),
        }
    }

    #[test]
    fn the_pointer_is_in_the_picture_where_it_was_and_only_then() {
        let green = |on, shown| {
            let screen = screen(on);
            let image = screen.picture(shown).image.to_rgba().unwrap();
            image.as_raw()[1]
        };
        assert_eq!(green(true, true), 200);
        assert_eq!([green(true, false), green(false, true)], [0, 0]);
    }

    #[test]
    fn the_cut_is_in_the_pictures_own_pixels() {
        let area = |x, y, w, h| Rect { x, y, w, h };
        let cut = |a| {
            let image = cut(&picture().pixels, a, (2.0, 1.0)).unwrap();
            let rgba = image.to_rgba().unwrap();
            let reds: Vec<u8> = rgba.as_raw().chunks(4).map(|p| p[0]).collect();
            (image.size(), reds)
        };
        assert_eq!(cut(area(1.0, 0.0, 1.0, 1.0)), ((2, 2), vec![2, 3, 6, 7]));
        // An area that reaches past the edge ends there.
        assert_eq!(cut(area(1.5, 0.5, 9.0, 9.0)), ((1, 1), vec![7]));
    }

    #[test]
    fn a_saved_screenshot_is_also_for_the_clipboard_and_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        std::fs::write(&path, picture().image.png()).unwrap();
        let taken = saved(path.clone());
        assert_eq!(taken.file.as_ref(), Some(&path));
        let image = taken.image.expect("nothing to copy");
        assert_eq!(image.png(), std::fs::read(&path).unwrap());
    }

    #[test]
    fn a_direct_screenshot_asks_for_no_flash() {
        let (method, args) = shot_call(false, String::new());
        assert_eq!(method, "Screenshot");
        let (_, flash, _) = args.get::<(bool, bool, String)>().unwrap();
        assert!(!flash);
        let (method, args) = shot_call(true, String::new());
        assert_eq!(method, "ScreenshotWindow");
        let (_, _, flash, _) = args.get::<(bool, bool, bool, String)>().unwrap();
        assert!(!flash);
    }

    #[test]
    fn a_picture_leaves_no_file_behind() {
        let dir = std::env::temp_dir().join(format!("runa-capture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        std::fs::write(&path, picture().image.png()).unwrap();
        assert_eq!(Picture::take(&path).unwrap().pixels.size(), (4, 2));
        assert!(!path.exists());
        std::fs::write(&path, "no picture").unwrap();
        assert!(Picture::take(&path).is_none());
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
