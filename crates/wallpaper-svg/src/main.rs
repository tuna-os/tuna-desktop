//! The compositor never initializes GdkPixbuf, librsvg or FontConfig. This
//! single-use process decodes a stream without a base URI, like GNOME's loader:
//! SVG/SVGZ, and the formats the compositor's own codecs do not read (AVIF,
//! HEIF) where the native loaders provide them.
//! `--cursor` instead rasterizes scalable cursor frames as GNOME Shell's
//! `st-cursor.c` does (see `cursor.rs`).

/// Writes a complete, newline-terminated stderr record with one `write_all`,
/// so this helper cannot split another process's record on the proof log.
fn stderr_record(record: &str) -> std::io::Result<()> {
    std::io::Write::write_all(&mut std::io::stderr().lock(), record.as_bytes())
}

/// Shadows `std::eprintln!` in every module: format one String including the
/// newline, then write it whole. Ignore closed-stderr errors.
macro_rules! eprintln {
    () => {
        eprintln!("")
    };
    ($($arg:tt)*) => {{
        let record = ::std::format!("{}\n", ::std::format_args!($($arg)*));
        let _ = $crate::stderr_record(&record);
    }};
}

mod cursor;
mod hash;
mod modern;
mod provenance;
mod resource;

use gdk_pixbuf::prelude::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

const MAX_INPUT: u64 = 64 * 1024 * 1024;

/// The compositor's retained-image admission (`tuna_wallpaper::admit_dimensions`):
/// nonzero, at most 7680x4320, and an RGBA8 footprint within 64 MiB.
fn admitted(w: i64, h: i64) -> bool {
    w > 0 && h > 0 && w <= 7680 && h <= 4320 && w * h * 4 <= 64 * 1024 * 1024
}

/// The compositor's source admission (`tuna_wallpaper::admit_source`): sides
/// of at most 16384 and at most 8K UHD's pixel count. Checked on the intrinsic
/// size before any pixel allocation, so absurd pictures fail here.
fn source_admitted(w: i64, h: i64) -> bool {
    w > 0 && h > 0 && w <= 16384 && h <= 16384 && w * h <= 7680 * 4320
}

/// The largest size with `w`:`h`'s aspect that [`admitted`] admits, as
/// `tuna_wallpaper::retained_size`: `(w, h)` itself when it fits. GNOME
/// renders a wallpaper at its intrinsic size and scales it to the output;
/// a picture beyond the compositor's retained budget is rendered (SVG) or
/// shrunk (raster) to this size instead, and keeps its intrinsic size for
/// placement.
fn retained(w: i64, h: i64) -> Option<(i32, i32)> {
    if !source_admitted(w, h) {
        return None;
    }
    if admitted(w, h) {
        return Some((w as i32, h as i32));
    }
    let (fw, fh) = (w as f64, h as f64);
    let scale = (7680.0 / fw)
        .min(4320.0 / fh)
        .min(((16 * 1024 * 1024) as f64 / (fw * fh)).sqrt())
        .min(1.0);
    let (mut tw, mut th) = (
        ((fw * scale).floor() as i64).max(1),
        ((fh * scale).floor() as i64).max(1),
    );
    while !admitted(tw, th) {
        if tw <= 1 && th <= 1 {
            return None;
        }
        (tw, th) = ((tw - 1).max(1), (th - 1).max(1));
    }
    Some((tw as i32, th as i32))
}

fn normalize_version<'a>(raw: Option<&'a str>, fallback: &'a str) -> &'a str {
    match raw {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => fallback,
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!(
            "tuna-wallpaper-svg {}",
            normalize_version(option_env!("TUNA_VERSION"), env!("CARGO_PKG_VERSION"))
        );
        return;
    }
    if let Err(error) = run() {
        eprintln!("tuna-wallpaper-svg: {error}");
        std::process::exit(1);
    }
}

fn limits() -> Result<(), Box<dyn std::error::Error>> {
    // Bind the helper to its caller. Actual Glycin/bwrap binds its monitor
    // and PID-namespace child with --die-with-parent; other native paths use
    // PDEATHSIG. Killing our helper tears down those owned descendants too.
    let parent = std::os::unix::process::parent_id();
    if parent == 1
        || unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) } != 0
        || std::os::unix::process::parent_id() != parent
    {
        return Err("caller lifecycle unavailable".into());
    }
    bound(&[(libc::RLIMIT_CORE, 0, 0), (libc::RLIMIT_NOFILE, 128, 128)])
}

/// The address-space and CPU bounds, once whether Glycin decodes is known.
/// The caller starts this helper with MALLOC_ARENA_MAX=2: RLIMIT_AS bounds
/// address space, not use, and glibc's 64 MiB arena per allocating thread
/// (librsvg's filter threads, one per CPU) alone exhausted 1 GiB on a
/// 12-thread machine rendering Bluefin's November wallpaper (about 220 MB).
/// `identity` selects the receipt mode: it decodes only a fixed built-in
/// document, then hashes every configured font file, whose CPU cost scales
/// with the installed fonts rather than with untrusted input.
fn loader_limits(identity: bool, glycin: bool) -> Result<(), Box<dyn std::error::Error>> {
    let cpu = if identity { 60 } else { 4 };
    // Glycin decodes in its own sandboxed loader process, which inherits
    // this process's limits and bounds its memory itself, as for GNOME
    // Shell; the caller's wall-time bound kills this process group, and
    // bwrap's --die-with-parent takes the loader with it. Inherited, our
    // 1 GiB address-space cap made glycin-svg fail with NoMemory on
    // Bluefin's 5652x3000 November SVG, and the 4 s CPU cap killed its
    // many-threaded loaders mid-decode (zbus i/o error) on an 18-thread
    // laptop. Without Glycin, the loader runs in this process: keep both.
    if glycin {
        return Ok(());
    }
    bound(&[
        (libc::RLIMIT_AS, 1024 * 1024 * 1024, 1024 * 1024 * 1024),
        (libc::RLIMIT_CPU, cpu, cpu + 1),
    ])
}

fn bound(
    bounds: &[(libc::__rlimit_resource_t, libc::rlim_t, libc::rlim_t)],
) -> Result<(), Box<dyn std::error::Error>> {
    for &(resource, soft, hard) in bounds {
        let limit = libc::rlimit {
            rlim_cur: soft,
            rlim_max: hard,
        };
        // SAFETY: valid resource and initialized rlimit; only this process.
        if unsafe { libc::setrlimit(resource, &limit) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let argument = std::env::args().nth(1);
    let identity = matches!(argument.as_deref(), Some("--identity" | "--receipt"));
    limits()?;
    if argument.as_deref() == Some("--cursor") {
        // The compositor's scalable cursors, rasterized as GNOME Shell does.
        // librsvg renders in this process, so keep the in-process bounds.
        loader_limits(false, false)?;
        return cursor::run(MAX_INPUT);
    }
    let mut bytes = Vec::new();
    if identity {
        // Exercise the actual font/text path so the receipt includes its loaded
        // libraries. No base URI is supplied, even for the identity probe.
        bytes.extend_from_slice(br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><text x="1" y="24">M</text></svg>"#);
    } else {
        std::io::stdin()
            .take(MAX_INPUT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_INPUT {
            return Err("input bound".into());
        }
    }
    let decoded = modern::decode(&bytes, |glycin| loader_limits(identity, glycin))?;
    let (pixbuf, intrinsic) = if let Some(decoded) = decoded.as_ref() {
        (decoded.pixbuf.clone(), decoded.intrinsic)
    } else {
        // Content sniffing picks the loader (SVG, or AVIF/HEIF where an old
        // GdkPixbuf has those modules), as GNOME's loader does.
        let loader = gdk_pixbuf::PixbufLoader::new();
        let intrinsic = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
        let prepared = intrinsic.clone();
        loader.connect_size_prepared(move |loader, w, h| {
            // This signal precedes allocation: render (SVG) or decode-scale
            // to the retained size, never past the source admission.
            let Some((tw, th)) = retained(w.into(), h.into()) else {
                eprintln!("tuna-wallpaper-svg: intrinsic dimension bound");
                std::process::exit(1);
            };
            prepared.set((w, h));
            if (tw, th) != (w, h) {
                loader.set_size(tw, th);
            }
        });
        loader.write(&bytes)?;
        loader.close()?;
        let (w, h) = intrinsic.get();
        (loader.pixbuf().ok_or("missing pixels")?, (w, h))
    };
    let (iw, ih) = intrinsic;
    let (tw, th) = retained(iw.into(), ih.into()).ok_or("intrinsic dimension bound")?;
    // A loader may ignore the requested size (Glycin's raster loaders do):
    // shrink here, in the helper, so the compositor never receives more.
    let pixbuf = if (pixbuf.width(), pixbuf.height()) == (tw, th) {
        pixbuf
    } else if (pixbuf.width(), pixbuf.height()) == (iw, ih) {
        pixbuf
            .scale_simple(tw, th, gdk_pixbuf::InterpType::Bilinear)
            .ok_or("retained-size scale failed")?
    } else {
        return Err("loader returned an unexpected size".into());
    };
    if identity {
        let receipt = backend_identity(decoded.is_some())?;
        if argument.as_deref() == Some("--receipt") {
            println!("{receipt}");
        } else {
            println!(
                "{}",
                receipt["sha256"].as_str().ok_or("identity unavailable")?
            );
        }
        return Ok(());
    }
    let (w, h, stride, channels) = (
        pixbuf.width(),
        pixbuf.height(),
        pixbuf.rowstride(),
        pixbuf.n_channels(),
    );
    if !admitted(w.into(), h.into())
        || pixbuf.colorspace() != gdk_pixbuf::Colorspace::Rgb
        || pixbuf.has_alpha() != (channels == 4)
        || pixbuf.bits_per_sample() != 8
        || !matches!(channels, 3 | 4)
        || stride < w.checked_mul(channels).ok_or("stride overflow")?
    {
        return Err("invalid pixel layout".into());
    }
    let pixels = pixbuf.read_pixel_bytes();
    let pixels = pixels.as_ref();
    let end = (h as usize - 1)
        .checked_mul(stride as usize)
        .and_then(|v| v.checked_add(w as usize * channels as usize))
        .ok_or("length overflow")?;
    if pixels.len() < end {
        return Err("short pixel buffer".into());
    }
    let mut output = std::io::stdout().lock();
    output.write_all(b"RSVG0002")?;
    output.write_all(&(w as u32).to_le_bytes())?;
    output.write_all(&(h as u32).to_le_bytes())?;
    output.write_all(&(iw as u32).to_le_bytes())?;
    output.write_all(&(ih as u32).to_le_bytes())?;
    for row in 0..h as usize {
        let start = row * stride as usize;
        let row = &pixels[start..start + w as usize * channels as usize];
        if channels == 4 {
            output.write_all(row)?;
        } else {
            for pixel in row.as_chunks::<3>().0 {
                output.write_all(&[pixel[0], pixel[1], pixel[2], 255])?;
            }
        }
    }
    Ok(())
}

#[repr(C)]
struct FontSet {
    nfont: libc::c_int,
    sfont: libc::c_int,
    fonts: *mut *mut libc::c_void,
}

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcInitLoadConfigAndFonts() -> *mut libc::c_void;
    fn FcConfigDestroy(config: *mut libc::c_void);
    fn FcConfigGetConfigFiles(config: *mut libc::c_void) -> *mut libc::c_void;
    fn FcStrListNext(list: *mut libc::c_void) -> *const libc::c_uchar;
    fn FcStrListDone(list: *mut libc::c_void);
    fn FcPatternCreate() -> *mut libc::c_void;
    fn FcPatternDestroy(pattern: *mut libc::c_void);
    fn FcObjectSetBuild(first: *const libc::c_char, ...) -> *mut libc::c_void;
    fn FcObjectSetDestroy(set: *mut libc::c_void);
    fn FcFontList(
        config: *mut libc::c_void,
        pattern: *mut libc::c_void,
        objects: *mut libc::c_void,
    ) -> *mut FontSet;
    fn FcFontSetDestroy(set: *mut FontSet);
    fn FcPatternGetString(
        pattern: *mut libc::c_void,
        object: *const libc::c_char,
        index: libc::c_int,
        value: *mut *const libc::c_uchar,
    ) -> libc::c_int;
}

fn backend_identity(modern: bool) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    use std::{collections::BTreeSet, ffi::CStr, os::unix::ffi::OsStrExt};
    let mut paths = BTreeSet::new();
    let mut config_directories = BTreeSet::new();
    paths.insert(std::env::current_exe()?);
    let processors = provenance::observe(&mut paths, modern)?;
    // Actual mapped helper/loader/native libraries, including the dynamically
    // selected SVG module. The compositor observes this receipt off-thread.
    for line in std::fs::read_to_string("/proc/self/maps")?.lines() {
        if let Some((_, path)) = line.split_once('/') {
            let path = std::path::PathBuf::from(format!("/{path}"));
            if path.is_file() {
                paths.insert(path);
            }
        }
    }
    // SAFETY: the ABI is FontConfig's public FcFontSet layout. Returned lists
    // and patterns live until their matching destroy calls below. Strings are
    // copied before destruction. This short-lived process is resource bounded.
    unsafe {
        let config = FcInitLoadConfigAndFonts();
        if config.is_null() {
            return Err("FontConfig initialization failed".into());
        }
        let files = FcConfigGetConfigFiles(config);
        if files.is_null() {
            return Err("FontConfig files unavailable".into());
        }
        loop {
            let value = FcStrListNext(files);
            if value.is_null() {
                break;
            }
            let path = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(
                CStr::from_ptr(value.cast()).to_bytes(),
            ));
            // FcConfigGetConfigFiles explicitly includes loaded directories.
            // Only those native-declared config directories receive this type.
            if path.is_dir() {
                config_directories.insert(path.clone());
            }
            paths.insert(path);
            if paths.len() > 16384 {
                return Err("font resource count bound".into());
            }
        }
        FcStrListDone(files);
        let pattern = FcPatternCreate();
        let objects = FcObjectSetBuild(c"file".as_ptr(), std::ptr::null::<libc::c_char>());
        if pattern.is_null() || objects.is_null() {
            return Err("FontConfig query unavailable".into());
        }
        let fonts = FcFontList(config, pattern, objects);
        if fonts.is_null()
            || (*fonts).nfont < 0
            || (*fonts).nfont > 16384
            || ((*fonts).nfont > 0 && (*fonts).fonts.is_null())
        {
            return Err("font resource count bound".into());
        }
        for i in 0..(*fonts).nfont as usize {
            let mut value = std::ptr::null();
            if FcPatternGetString(*(*fonts).fonts.add(i), c"file".as_ptr(), 0, &mut value) != 0
                || value.is_null()
            {
                return Err("font file identity unavailable".into());
            }
            paths.insert(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(
                CStr::from_ptr(value.cast()).to_bytes(),
            )));
        }
        FcFontSetDestroy(fonts);
        FcObjectSetDestroy(objects);
        FcPatternDestroy(pattern);
        FcConfigDestroy(config);
    }
    if paths.len() > 16384 {
        return Err("native resource count bound".into());
    }
    let mut hash = Sha256::new();
    let mut resources = Vec::new();
    hash.update(b"tuna-svg-stream-v2");
    for path in paths {
        let kind = if config_directories.contains(&path) {
            resource::Kind::FontConfigDirectory
        } else {
            resource::Kind::File
        };
        let observed = resource::observe(&path, kind)?;
        hash.update((path.as_os_str().as_bytes().len() as u64).to_le_bytes());
        hash.update(path.as_os_str().as_bytes());
        hash.update(
            observed["kind"]
                .as_str()
                .ok_or("resource kind unavailable")?
                .as_bytes(),
        );
        for field in ["bytes", "uid", "mode"] {
            hash.update(
                observed[field]
                    .as_u64()
                    .ok_or("resource identity unavailable")?
                    .to_le_bytes(),
            );
        }
        hash.update(
            observed["sha256"]
                .as_str()
                .ok_or("resource hash unavailable")?
                .as_bytes(),
        );
        resources.push(observed);
    }
    Ok(
        serde_json::json!({"kind":"actual no-base SVG stream loader, owned processors, mapped libraries and FontConfig resources", "sha256":hash::finalize_hex(hash), "resources":resources,"processors":processors,"modern_glycin":modern}),
    )
}

#[cfg(test)]
mod version_tests {
    use super::normalize_version;

    #[test]
    fn helper_version_matches_release_version_contract() {
        assert_eq!(normalize_version(Some("v1.2.3"), "0.1.0"), "1.2.3");
        assert_eq!(normalize_version(Some("1.2.3"), "0.1.0"), "1.2.3");
        assert_eq!(normalize_version(None, "0.1.0"), "0.1.0");
        assert_eq!(normalize_version(Some(""), "0.1.0"), "0.1.0");
    }
}
