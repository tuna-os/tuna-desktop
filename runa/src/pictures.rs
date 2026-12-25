//! Icons, pictures and covers that other programs name, which can't be trusted: a file may be
//! huge, broken or never end, and a server may never answer. They are read and decoded off the
//! session's thread, with limits, and an icon is missing until then.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use adw::shell;
use gio::prelude::*;
use rune::Pixels;
use rune::image::{ImageLimits, raster_rgba_contain, svg_rgba};
use tuna_shell_host::notification_image::read_local;

use crate::notices::Icon;
use crate::session::Same;

/// The most a file or a server may send.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// How long a server may take.
const PATIENCE: Duration = Duration::from_secs(10);
/// Drawn at twice their size on a screen of twice the density.
const SCALE: u32 = 2;

/// What is asked for: a name, path or address, and its size in points.
type Want = (String, u32);

#[derive(Default)]
struct Entry {
    /// `None` until it is loaded.
    icon: Option<Icon>,
    /// Asked for since the last [`Pictures::sweep`].
    used: bool,
}

#[derive(Default)]
pub struct Pictures {
    all: RefCell<HashMap<Want, Entry>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
    /// The icon theme these are from.
    theme: Cell<u64>,
}

impl Pictures {
    /// `changed` runs whenever something has been loaded.
    pub fn new(changed: impl Fn() + 'static) -> Rc<Self> {
        let pictures = Self::default();
        *pictures.changed.borrow_mut() = Some(Rc::new(changed));
        Rc::new(pictures)
    }

    /// The icon called `name`, which is one of the icon theme's, a path or a `file:` address.
    pub fn icon(self: &Rc<Self>, name: &str, points: u32) -> Icon {
        if name.is_empty() {
            return Icon::Missing;
        }
        if is_name(name) && name.ends_with("-symbolic") {
            return Icon::Symbolic(name.into());
        }
        self.get(name, points, |name, points| async move {
            gio::spawn_blocking(move || local(&name, points))
                .await
                .ok()?
        })
    }

    /// What is played, from an address that a player gave.
    pub fn cover(self: &Rc<Self>, address: &str, points: u32) -> Icon {
        let Some((scheme, _)) = address.split_once(':') else {
            return Icon::Missing;
        };
        match scheme {
            "file" => self.icon(address, points),
            "http" | "https" => self.get(address, points, fetch),
            _ => Icon::Missing,
        }
    }

    fn get<F>(
        self: &Rc<Self>,
        name: &str,
        points: u32,
        load: impl FnOnce(String, u32) -> F + 'static,
    ) -> Icon
    where
        F: Future<Output = Option<Pixels>>,
    {
        let theme = adw::icon::generation();
        if self.theme.replace(theme) != theme {
            self.all.borrow_mut().clear();
        }
        let want = (name.to_owned(), points);
        if let Some(entry) = self.all.borrow_mut().get_mut(&want) {
            entry.used = true;
            return entry.icon.clone().unwrap_or_default();
        }
        let entry = Entry {
            icon: None,
            used: true,
        };
        self.all.borrow_mut().insert(want.clone(), entry);
        let pictures = self.clone();
        glib::spawn_future_local(async move {
            let loaded = load(want.0.clone(), points).await;
            let icon = loaded.map_or(Icon::Missing, |p| Icon::Picture(Same::new(p)));
            if let Some(entry) = pictures.all.borrow_mut().get_mut(&want) {
                entry.icon = Some(icon);
            }
            let changed = pictures.changed.borrow().clone();
            if let Some(changed) = changed {
                changed();
            }
        });
        Icon::Missing
    }

    /// Reads this file again when it is next asked for: it has another picture now.
    pub fn forget(&self, name: &str) {
        self.all.borrow_mut().retain(|(have, _), _| have != name);
    }

    /// Forgets what nobody has asked for since the last time.
    pub fn sweep(&self) {
        let mut all = self.all.borrow_mut();
        all.retain(|_, entry| std::mem::take(&mut entry.used));
    }
}

fn is_name(text: &str) -> bool {
    !text.contains(['/', ':'])
}

fn local(name: &str, points: u32) -> Option<Pixels> {
    if is_name(name) {
        return adw::icon::picture(name, points, SCALE, shell::tint(1.0));
    }
    decode(&read_local(name)?, points)
}

fn decode(bytes: &[u8], points: u32) -> Option<Pixels> {
    let side = points * SCALE;
    let limits = ImageLimits::default();
    let made = raster_rgba_contain(bytes, side, side, limits).or_else(|_| svg_rgba(bytes, side));
    let (width, height, rgba) = made.ok()?;
    Some(Pixels::from_rgba(width, height, rgba))
}

async fn fetch(address: String, points: u32) -> Option<Pixels> {
    let read = async {
        let file = gio::File::for_uri(&address);
        let stream = file.read_future(glib::Priority::LOW).await.ok()?;
        let mut all = Vec::new();
        loop {
            let next = stream.read_bytes_future(64 * 1024, glib::Priority::LOW);
            let next = next.await.ok()?;
            if next.is_empty() {
                return Some(all);
            }
            if all.len() + next.len() > MAX_BYTES {
                return None;
            }
            all.extend_from_slice(&next);
        }
    };
    let bytes = glib::future_with_timeout(PATIENCE, read).await.ok()??;
    gio::spawn_blocking(move || decode(&bytes, points))
        .await
        .ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grey square, without compression.
    fn png(side: u32) -> Vec<u8> {
        let pixels: Vec<u8> = (0..side)
            .flat_map(|_| std::iter::once(0).chain(std::iter::repeat_n(200, side as usize)))
            .collect();
        let (a, b) = pixels.iter().fold((1u32, 0u32), |(a, b), byte| {
            let a = (a + u32::from(*byte)) % 65521;
            (a, (b + a) % 65521)
        });
        let length = u16::try_from(pixels.len()).unwrap();
        let mut data = vec![0x78, 0x01, 0x01];
        data.extend(length.to_le_bytes());
        data.extend((!length).to_le_bytes());
        data.extend(pixels);
        data.extend((b << 16 | a).to_be_bytes());
        let mut header = [side.to_be_bytes(), side.to_be_bytes()].concat();
        header.extend([8, 0, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for (name, content) in [(b"IHDR", header), (b"IDAT", data), (b"IEND", Vec::new())] {
            png.extend((content.len() as u32).to_be_bytes());
            let start = png.len();
            png.extend(name);
            png.extend(content);
            let crc = png[start..].iter().fold(!0u32, |crc, byte| {
                (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                    (crc >> 1) ^ (0xedb8_8320 * (crc & 1))
                })
            });
            png.extend((!crc).to_be_bytes());
        }
        png
    }

    #[test]
    fn hostile_files_give_no_picture() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        std::fs::write(path("good.png"), png(200)).unwrap();
        std::fs::write(path("bad.png"), "not a picture").unwrap();
        std::fs::write(path("huge.png"), vec![0; MAX_BYTES + 1]).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, path("pipe"), rustix::fs::Mode::RWXU).unwrap();
        assert!(local(&path("good.png"), 48).is_some());
        assert!(local(&format!("file://{}", path("good.png")), 48).is_some());
        for name in ["bad.png", "huge.png", "pipe", "", "gone.png"] {
            assert!(local(&path(name), 48).is_none(), "{name}");
        }
        assert!(local("/dev/zero", 48).is_none());
        assert!(local("http://localhost/a.png", 48).is_none());
    }

    #[test]
    fn a_picture_comes_once_and_goes_when_nobody_asks() {
        let _guard = crate::test_dispatch_guard();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        std::fs::write(&path, png(8)).unwrap();
        let name = path.to_str().unwrap();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let done = Rc::new(std::cell::Cell::new(0));
                let count = done.clone();
                let pictures = Pictures::new(move || count.set(count.get() + 1));
                assert!(pictures.icon(name, 48) == Icon::Missing);
                assert!(pictures.icon(name, 48) == Icon::Missing);
                while done.get() == 0 {
                    context.iteration(true);
                }
                assert!(matches!(pictures.icon(name, 48), Icon::Picture(_)));
                assert_eq!(done.get(), 1);
                pictures.sweep();
                pictures.sweep();
                assert!(pictures.all.borrow().is_empty());
                assert!(
                    pictures.icon("mail-symbolic", 16) == Icon::Symbolic("mail-symbolic".into())
                );
                assert!(pictures.cover("data:text/plain,x", 48) == Icon::Missing);
            })
            .unwrap();
    }
}
