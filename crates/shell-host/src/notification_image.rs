//! The image hints of `org.freedesktop.Notifications`: a sender's avatar
//! or preview, drawn beside the text and apart from the app icon.
//!
//! `image-data` holds raw pixels, `image-path` an icon-theme name, a path
//! or a `file://` URI. A picture is copied into the notification icon
//! directory ([`crate::gtk_notifications`]), so what the sender does with
//! its file afterwards does not matter. Nothing is ever downloaded, and a
//! hint that is invalid or over a limit counts as not sent. The limits are
//! in docs/notifications.md.

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use gio::glib;
use zbus::{OwnedVariant, Variant};

use crate::gtk_notifications::{bytes_icon_in, MAX_ICON_BYTES};
use crate::notifications::MAX_NAME_BYTES;

/// Widest and highest `image-data` picture taken, in pixels.
const MAX_SIDE: usize = 1024;

/// The hints an image is read from, the preferred one first; the spec's
/// old names follow the current ones, `icon_data` last.
const HINTS: [&str; 5] = [
    "image-data",
    "image_data",
    "image-path",
    "image_path",
    "icon_data",
];

/// A usable image hint.
pub(crate) struct HintImage {
    /// What the card draws: a stored picture's path or a theme name.
    pub(crate) image: String,
    /// The stored picture (empty for a theme name).
    picture: Vec<u8>,
}

impl HintImage {
    /// Store the picture again if its file has gone. Pictures are stored
    /// without the center's lock, so another notification showing the same
    /// one may have left, and taken the file with it, before this one is
    /// filed. Call it under the lock that files this one.
    pub(crate) fn restore(&self, dir: Option<PathBuf>) {
        if !self.picture.is_empty() && !Path::new(&self.image).exists() {
            let _ = bytes_icon_in(dir, &self.picture);
        }
    }
}

/// The first usable image hint, its picture stored under `dir`.
pub(crate) fn image_hint(
    hints: &HashMap<String, OwnedVariant>,
    dir: Option<PathBuf>,
) -> Option<HintImage> {
    HINTS.iter().find_map(|key| {
        // Borrowed: a pixel array is big as a variant.
        let mut value: &Variant<'_> = hints.get(*key)?;
        while let Variant::Variant(inner) = value {
            value = inner;
        }
        let picture = match value {
            Variant::Structure(raw) => png_of(raw.fields())?,
            Variant::Str(path) if key.ends_with("path") => {
                let path = path.as_str();
                if is_theme_name(path) {
                    return Some(HintImage {
                        image: path.to_owned(),
                        picture: Vec::new(),
                    });
                }
                read_local(path)?
            }
            _ => return None,
        };
        let image = bytes_icon_in(dir.clone(), &picture)?;
        Some(HintImage { image, picture })
    })
}

fn is_theme_name(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_NAME_BYTES && !text.contains(['/', ':'])
}

/// An absolute path, or the path of a `file://` URI on this host.
fn local_path(text: &str) -> Option<PathBuf> {
    if text.starts_with('/') {
        return Some(PathBuf::from(text));
    }
    if !text.starts_with("file://") {
        return None;
    }
    let (path, host) = glib::filename_from_uri(text).ok()?;
    host.is_none_or(|host| host.is_empty() || host.eq_ignore_ascii_case("localhost"))
        .then_some(path)
}

/// The bytes of a picture that a sender names by its absolute path or `file://`
/// URI: a regular file on this host of at most [`MAX_ICON_BYTES`]. Never blocks
/// on what isn't a file.
pub fn read_local(name: &str) -> Option<Vec<u8>> {
    read_picture(&local_path(name)?)
}

/// The bytes of a regular file of at most [`MAX_ICON_BYTES`].
fn read_picture(path: &Path) -> Option<Vec<u8>> {
    // Checked before opening, which can act on a device, and again on what
    // was opened. NONBLOCK: a FIFO put there in between never blocks.
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .ok()?;
    let limit = MAX_ICON_BYTES as u64;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (!bytes.is_empty() && bytes.len() <= MAX_ICON_BYTES).then_some(bytes)
}

/// `image-data` (`(iiibiiay)`) as a PNG; `None` when it breaks a limit.
/// Everything is checked before a pixel is copied.
fn png_of(fields: &[Variant<'_>]) -> Option<Vec<u8>> {
    let [Variant::I32(width), Variant::I32(height), Variant::I32(rowstride), Variant::Bool(has_alpha), Variant::I32(bits), Variant::I32(channels), Variant::Array(data)] =
        fields
    else {
        return None;
    };
    let (color, channels) = match (*bits, *channels, *has_alpha) {
        (8, 3, false) => (png::ColorType::Rgb, 3),
        (8, 4, true) => (png::ColorType::Rgba, 4),
        _ => return None,
    };
    let side = |n: i32| {
        usize::try_from(n)
            .ok()
            .filter(|n| (1..=MAX_SIDE).contains(n))
    };
    let (columns, rows) = (side(*width)?, side(*height)?);
    let row = columns.checked_mul(channels)?;
    let stride = usize::try_from(*rowstride).ok().filter(|n| *n >= row)?;
    // The last row needs no padding.
    let needed = stride.checked_mul(rows - 1)?.checked_add(row)?;
    if data.len() < needed {
        return None;
    }
    let mut pixels = Vec::with_capacity(row * rows);
    for line in data.chunks(stride).take(rows) {
        for value in line.get(..row)? {
            let Variant::U8(value) = value else {
                return None;
            };
            pixels.push(*value);
        }
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, columns as u32, rows as u32);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&pixels).ok()?;
    writer.finish().ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use zbus::Variant;

    use super::*;

    /// `image-data` fields: width, height, rowstride, alpha, bits,
    /// channels, data.
    type Raw = (i32, i32, i32, bool, i32, i32, Vec<u8>);

    fn raw(image: Raw) -> Variant<'static> {
        Variant::from(image)
    }

    /// Hints as D-Bus delivers them, each value wrapped once in a variant.
    fn hints(pairs: Vec<(&str, Variant<'static>)>) -> HashMap<String, OwnedVariant> {
        pairs
            .into_iter()
            .map(|(key, value)| {
                let wrapped = Variant::Variant(Box::new(value));
                (key.to_owned(), wrapped.try_to_owned().expect("hint value"))
            })
            .collect()
    }

    fn read(dir: &Path, pairs: Vec<(&str, Variant<'static>)>) -> Option<String> {
        image_hint(&hints(pairs), Some(dir.to_owned())).map(|hint| hint.image)
    }

    /// The stored PNG's size, colour type and pixels.
    fn stored(path: &str) -> (u32, u32, png::ColorType, Vec<u8>) {
        let file = std::io::BufReader::new(std::fs::File::open(path).expect("stored picture"));
        let mut reader = png::Decoder::new(file).read_info().expect("PNG");
        let mut pixels = vec![0; reader.output_buffer_size().expect("size")];
        let info = reader.next_frame(&mut pixels).expect("pixels");
        pixels.truncate(info.buffer_size());
        (info.width, info.height, info.color_type, pixels)
    }

    #[test]
    fn image_data_is_stored_as_png() {
        let dir = tempfile::tempdir().unwrap();
        let rgb = vec![255, 0, 0, 0, 255, 0];
        let image = read(
            dir.path(),
            vec![("image-data", raw((2, 1, 6, false, 8, 3, rgb.clone())))],
        )
        .expect("RGB");
        assert_eq!(Path::new(&image).parent(), Some(dir.path()));
        assert_eq!(stored(&image), (2, 1, png::ColorType::Rgb, rgb));

        let rgba = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let image = read(
            dir.path(),
            vec![("image-data", raw((1, 2, 4, true, 8, 4, rgba.clone())))],
        )
        .expect("RGBA");
        assert_eq!(stored(&image), (1, 2, png::ColorType::Rgba, rgba));
    }

    /// GdkPixbuf pads each row but the last.
    #[test]
    fn row_padding_is_dropped_and_the_last_row_may_be_short() {
        let dir = tempfile::tempdir().unwrap();
        let short = vec![1, 2, 3, 99, 4, 5, 6];
        let mut full = short.clone();
        full.push(99);
        for data in [short, full] {
            let image = read(
                dir.path(),
                vec![("image-data", raw((1, 2, 4, false, 8, 3, data)))],
            )
            .expect("padded");
            assert_eq!(
                stored(&image),
                (1, 2, png::ColorType::Rgb, vec![1, 2, 3, 4, 5, 6])
            );
        }
    }

    #[test]
    fn the_biggest_picture_is_1024_pixels_square() {
        let dir = tempfile::tempdir().unwrap();
        let square = |side: i32| {
            let data = vec![7; (side * side * 3) as usize];
            vec![("image-data", raw((side, side, side * 3, false, 8, 3, data)))]
        };
        assert!(read(dir.path(), square(1024)).is_some());
        assert_eq!(read(dir.path(), square(1025)), None);
    }

    #[test]
    fn bad_image_data_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let data = || vec![0u8; 64];
        for (what, image) in [
            ("zero width", (0, 1, 6, false, 8, 3, data())),
            ("zero height", (1, 0, 6, false, 8, 3, data())),
            ("negative width", (-1, 1, 6, false, 8, 3, data())),
            ("negative height", (1, -1, 6, false, 8, 3, data())),
            ("too wide", (1025, 1, 3075, false, 8, 3, vec![0; 3075])),
            ("too high", (1, 1025, 3, false, 8, 3, vec![0; 3075])),
            ("rowstride under a row", (2, 1, 5, false, 8, 3, data())),
            ("negative rowstride", (2, 1, -6, false, 8, 3, data())),
            ("short data", (2, 2, 6, false, 8, 3, vec![0; 11])),
            ("no data", (1, 1, 3, false, 8, 3, vec![])),
            ("16 bits", (1, 1, 6, false, 16, 3, data())),
            ("alpha in 3 channels", (1, 1, 3, true, 8, 3, data())),
            ("4 channels, no alpha", (1, 1, 4, false, 8, 4, data())),
            ("1 channel", (1, 1, 1, false, 8, 1, data())),
            (
                "overflow",
                (i32::MAX, i32::MAX, i32::MAX, true, 8, 4, data()),
            ),
            ("huge rowstride", (1, 1024, i32::MAX, false, 8, 3, data())),
            (
                "lowest values",
                (
                    i32::MIN,
                    i32::MIN,
                    i32::MIN,
                    true,
                    i32::MIN,
                    i32::MIN,
                    data(),
                ),
            ),
        ] {
            assert_eq!(
                read(dir.path(), vec![("image-data", raw(image))]),
                None,
                "{what}"
            );
        }
        for mistyped in [
            Variant::from("text"),
            Variant::from(vec![1u8, 2, 3]),
            Variant::from((1i32, 1i32)),
            Variant::from((1i32, 1i32, 3i32, false, 8i32, 3i32, vec![1i32, 2, 3])),
        ] {
            assert_eq!(read(dir.path(), vec![("image-data", mistyped)]), None);
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// `image-data`, `image_data`, `image-path`, `image_path`, `icon_data`,
    /// each used only when none before it is usable.
    #[test]
    fn the_first_usable_hint_wins() {
        let dir = tempfile::tempdir().unwrap();
        let pixel = |v: u8| raw((1, 1, 3, false, 8, 3, vec![v; 3]));
        let bad = || raw((0, 0, 0, false, 8, 3, vec![]));
        let first = |image: Option<String>| stored(&image.expect("an image")).3[0];

        let all = |skip: usize| {
            let mut pairs = vec![
                ("image-data", pixel(1)),
                ("image_data", pixel(2)),
                ("image-path", Variant::from("third")),
                ("image_path", Variant::from("fourth")),
                ("icon_data", pixel(5)),
            ];
            for (key, value) in pairs.iter_mut().take(skip) {
                *value = match *key {
                    "image-path" | "image_path" => Variant::from("https://example.org/a.png"),
                    _ => bad(),
                };
            }
            read(dir.path(), pairs)
        };
        assert_eq!(first(all(0)), 1);
        assert_eq!(first(all(1)), 2);
        assert_eq!(all(2).as_deref(), Some("third"));
        assert_eq!(all(3).as_deref(), Some("fourth"));
        assert_eq!(first(all(4)), 5);
        assert_eq!(all(5), None);
        assert_eq!(read(dir.path(), vec![]), None);
    }

    /// A path or local file URI is copied: the sender may delete its file.
    #[test]
    fn a_local_file_is_copied() {
        let dir = tempfile::tempdir().unwrap();
        let icons = dir.path().join("icons");
        let source = dir.path().join("a picture.png");
        let path = source.to_str().unwrap();
        let encoded = path.replace(' ', "%20");
        for sent in [
            path.to_owned(),
            format!("file://{encoded}"),
            format!("file://localhost{encoded}"),
        ] {
            std::fs::write(&source, b"picture").unwrap();
            let image = read(&icons, vec![("image-path", Variant::from(sent.clone()))])
                .unwrap_or_else(|| panic!("{sent} is read"));
            std::fs::remove_file(&source).unwrap();
            assert_eq!(Path::new(&image).parent(), Some(icons.as_path()));
            assert_eq!(std::fs::read(&image).unwrap(), b"picture");
            std::fs::remove_file(&image).unwrap();
        }
    }

    #[test]
    fn only_local_files_and_theme_names_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.png");
        std::fs::write(&source, b"picture").unwrap();
        let path = source.to_str().unwrap();
        for refused in [
            "http://example.org/a.png".to_owned(),
            "https://example.org/a.png".to_owned(),
            "data:image/png;base64,AAAA".to_owned(),
            format!("file://example.org{path}"),
            format!("sftp://localhost{path}"),
            "relative/a.png".to_owned(),
            "file://".to_owned(),
            "file:///a%00b".to_owned(),
            format!("{path}.missing"),
            String::new(),
            "n".repeat(crate::notifications::MAX_NAME_BYTES + 1),
        ] {
            assert_eq!(
                read(
                    dir.path(),
                    vec![("image-path", Variant::from(refused.clone()))]
                ),
                None,
                "{refused}"
            );
        }
        assert_eq!(
            read(
                dir.path(),
                vec![("image-path", Variant::from("avatar-default-symbolic"))]
            )
            .as_deref(),
            Some("avatar-default-symbolic")
        );
    }

    /// Neither may block the shell or fill the runtime directory.
    #[test]
    fn special_and_big_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let icons = dir.path().join("icons");
        let sent = |path: &Path| {
            let path = path.to_str().unwrap().to_owned();
            read(&icons, vec![("image-path", Variant::from(path))])
        };
        let fifo = dir.path().join("fifo");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            0,
        )
        .unwrap();
        assert_eq!(sent(&fifo), None, "a FIFO");
        assert_eq!(sent(Path::new("/dev/zero")), None, "a device");
        assert_eq!(sent(dir.path()), None, "a directory");

        let file = dir.path().join("file");
        let limit = crate::gtk_notifications::MAX_ICON_BYTES;
        std::fs::write(&file, vec![1; limit + 1]).unwrap();
        assert_eq!(sent(&file), None, "over 4 MiB");
        std::fs::write(&file, vec![1; limit]).unwrap();
        assert!(sent(&file).is_some(), "4 MiB");
        std::fs::write(&file, b"").unwrap();
        assert_eq!(sent(&file), None, "empty");
    }

    /// The same picture may leave with another notification between storing
    /// it and filing this one.
    #[test]
    fn a_stored_picture_that_went_is_restored() {
        let dir = tempfile::tempdir().unwrap();
        let icons = || Some(dir.path().to_owned());
        let pixel = Variant::from((1i32, 1i32, 3i32, false, 8i32, 3i32, vec![1u8; 3]));
        let hint = image_hint(&hints(vec![("image-data", pixel)]), icons()).unwrap();
        std::fs::remove_file(&hint.image).unwrap();
        hint.restore(icons());
        assert_eq!(stored(&hint.image).3, [1, 1, 1]);

        let themed = Variant::from("face-smile");
        let hint = image_hint(&hints(vec![("image-path", themed)]), icons()).unwrap();
        hint.restore(icons());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
