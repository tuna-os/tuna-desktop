//! `--cursor`: GNOME Shell 51's cursor rasterization (`st-cursor.c`) for the
//! compositor's scalable cursors (#1523). Each frame is drawn exactly as
//! `create_surface_for_frame` draws it: librsvg's intrinsic size times the
//! frame's factor (`size / nominal_size * scale`), a Cairo ARGB32 surface
//! of that size truncated to whole pixels, and `rsvg_handle_render_document`
//! into the unrounded viewport. The compositor uploads the surface as is:
//! premultiplied, native-endian ARGB, which is its `Argb8888` layout.
//!
//! Input:  `CSVG0001`, u32 count, then per frame f64 factor, u32 length and
//!         that many bytes of SVG (all little-endian).
//! Output: `CSVG0001`, u32 count, then per frame u32 width, u32 height and
//!         width * height * 4 bytes of pixels, rows packed.
use std::ffi::{c_char, c_double, c_int, c_void, CStr};
use std::io::{Read, Write};

pub const MAGIC: &[u8; 8] = b"CSVG0001";
const MAX_FRAMES: u32 = 1024;
const MAX_SIDE: f64 = 4096.0;
const MAX_PIXEL_BYTES: usize = 64 * 1024 * 1024;
const MAX_SVG_BYTES: usize = 1024 * 1024;

#[repr(C)]
struct RsvgRectangle {
    x: c_double,
    y: c_double,
    width: c_double,
    height: c_double,
}

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *const c_char,
}

type NewFromData = unsafe extern "C" fn(*const u8, usize, *mut *mut GError) -> *mut c_void;
type IntrinsicSize = unsafe extern "C" fn(*mut c_void, *mut c_double, *mut c_double) -> c_int;
type RenderDocument =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *const RsvgRectangle, *mut *mut GError) -> c_int;
type SurfaceCreate = unsafe extern "C" fn(c_int, c_int, c_int) -> *mut c_void;
type Create = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type Destroy = unsafe extern "C" fn(*mut c_void);
type Status = unsafe extern "C" fn(*mut c_void) -> c_int;
type Data = unsafe extern "C" fn(*mut c_void) -> *mut u8;
type Dimension = unsafe extern "C" fn(*mut c_void) -> c_int;

type Error = Box<dyn std::error::Error>;
/// One frame: `(width, height, packed premultiplied ARGB32 rows)`.
type Raster = (u32, u32, Vec<u8>);

/// Every `(factor, svg)` frame through the process's librsvg and Cairo, as
/// GNOME Shell links them. One FFI region: library loading, rendering and
/// cleanup of each native object on every path.
fn render_all(frames: &[(f64, &[u8])]) -> Result<Vec<Raster>, Error> {
    // SAFETY: the libraries stay mapped until this single-use process exits
    // and each symbol is cast to its public C prototype. Every handle,
    // surface and context is created, checked and released here, the
    // GErrors librsvg returns are freed once, and the pixel copy stays
    // within height * stride of the flushed surface.
    unsafe {
        let open = |name: &CStr| -> Result<*mut c_void, Error> {
            let library = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if library.is_null() {
                return Err(format!("{} unavailable", name.to_string_lossy()).into());
            }
            Ok(library)
        };
        let rsvg = open(c"librsvg-2.so.2")?;
        let cairo = open(c"libcairo.so.2")?;
        macro_rules! symbol {
            ($library:expr, $name:literal, $ty:ty) => {{
                let pointer = libc::dlsym($library, concat!($name, "\0").as_ptr().cast());
                if pointer.is_null() {
                    return Err(concat!("native symbol missing: ", $name).into());
                }
                std::mem::transmute::<*mut c_void, $ty>(pointer)
            }};
        }
        let new_from_data = symbol!(rsvg, "rsvg_handle_new_from_data", NewFromData);
        let intrinsic_size = symbol!(
            rsvg,
            "rsvg_handle_get_intrinsic_size_in_pixels",
            IntrinsicSize
        );
        let render_document = symbol!(rsvg, "rsvg_handle_render_document", RenderDocument);
        let surface_create = symbol!(cairo, "cairo_image_surface_create", SurfaceCreate);
        let create = symbol!(cairo, "cairo_create", Create);
        let destroy = symbol!(cairo, "cairo_destroy", Destroy);
        let status = symbol!(cairo, "cairo_status", Status);
        let surface_status = symbol!(cairo, "cairo_surface_status", Status);
        let surface_flush = symbol!(cairo, "cairo_surface_flush", Destroy);
        let surface_destroy = symbol!(cairo, "cairo_surface_destroy", Destroy);
        let data = symbol!(cairo, "cairo_image_surface_get_data", Data);
        let stride = symbol!(cairo, "cairo_image_surface_get_stride", Dimension);

        let error_text = |error: *mut GError| -> String {
            if error.is_null() {
                return "unknown error".into();
            }
            let text = if (*error).message.is_null() {
                "unknown error".into()
            } else {
                CStr::from_ptr((*error).message)
                    .to_string_lossy()
                    .into_owned()
            };
            glib::ffi::g_error_free(error.cast());
            text
        };
        // Draw into a fresh surface; `surface` is released by the caller.
        let draw =
            |handle: *mut c_void, surface: *mut c_void, w: f64, h: f64| -> Result<Raster, Error> {
                if surface.is_null() || surface_status(surface) != 0 {
                    return Err("Cairo surface unavailable".into());
                }
                let cr = create(surface);
                if cr.is_null() || status(cr) != 0 {
                    if !cr.is_null() {
                        destroy(cr);
                    }
                    return Err("Cairo context unavailable".into());
                }
                let viewport = RsvgRectangle {
                    x: 0.0,
                    y: 0.0,
                    width: w,
                    height: h,
                };
                let mut error = std::ptr::null_mut();
                let drawn = render_document(handle, cr, &viewport, &mut error);
                destroy(cr);
                if drawn == 0 {
                    return Err(format!("SVG not drawn: {}", error_text(error)).into());
                }
                surface_flush(surface);
                let (w, h) = (w as usize, h as usize);
                let row_stride = stride(surface) as usize;
                let pixels = data(surface);
                if pixels.is_null() || row_stride < w * 4 {
                    return Err("Cairo pixels unavailable".into());
                }
                let mut out = Vec::with_capacity(w * h * 4);
                for row in 0..h {
                    out.extend_from_slice(std::slice::from_raw_parts(
                        pixels.add(row * row_stride),
                        w * 4,
                    ));
                }
                Ok((w as u32, h as u32, out))
            };
        // One frame as st-cursor.c's create_surface_for_frame draws it.
        let frame = |svg: &[u8], factor: f64| -> Result<Raster, Error> {
            let mut error = std::ptr::null_mut();
            let handle = new_from_data(svg.as_ptr(), svg.len(), &mut error);
            if handle.is_null() {
                return Err(format!("SVG rejected: {}", error_text(error)).into());
            }
            let (mut width, mut height) = (0.0, 0.0);
            // st-cursor.c reads the intrinsic size the same way and ignores
            // the return value; a missing size stays 0 and fails below.
            intrinsic_size(handle, &mut width, &mut height);
            let (w, h) = (width * factor, height * factor);
            let result = if !(w >= 1.0 && h >= 1.0 && w <= MAX_SIDE && h <= MAX_SIDE) {
                Err("frame size out of bounds".into())
            } else {
                // cairo_image_surface_create (CAIRO_FORMAT_ARGB32, w, h)
                // with doubles: C truncates them to whole pixels.
                let surface = surface_create(0, w as c_int, h as c_int);
                let result = draw(handle, surface, w, h);
                if !surface.is_null() {
                    surface_destroy(surface);
                }
                result
            };
            glib::gobject_ffi::g_object_unref(handle.cast());
            result
        };
        let mut total = 0usize;
        let mut rasters = Vec::with_capacity(frames.len());
        for (factor, svg) in frames {
            let raster = frame(svg, *factor)?;
            total = total.checked_add(raster.2.len()).ok_or("pixel bound")?;
            if total > MAX_PIXEL_BYTES {
                return Err("pixel bound".into());
            }
            rasters.push(raster);
        }
        Ok(rasters)
    }
}

/// Parse the request: `(factor, svg)` per frame.
pub fn parse(bytes: &[u8]) -> Result<Vec<(f64, &[u8])>, Error> {
    if bytes.get(..8) != Some(MAGIC) {
        return Err("not a cursor request".into());
    }
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    };
    let count = word(8).ok_or("short request")?;
    if count == 0 || count > MAX_FRAMES {
        return Err("frame count out of bounds".into());
    }
    let mut at = 12;
    let mut frames = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let factor = f64::from_le_bytes(bytes.get(at..at + 8).ok_or("short request")?.try_into()?);
        let len = word(at + 8).ok_or("short request")? as usize;
        at += 12;
        if !(factor.is_finite() && factor > 0.0) || len == 0 || len > MAX_SVG_BYTES {
            return Err("frame out of bounds".into());
        }
        frames.push((factor, bytes.get(at..at + len).ok_or("short request")?));
        at += len;
    }
    if at != bytes.len() {
        return Err("trailing request bytes".into());
    }
    Ok(frames)
}

pub fn run(max_input: u64) -> Result<(), Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(max_input + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_input {
        return Err("input bound".into());
    }
    let frames = parse(&bytes)?;
    let rasters = render_all(&frames)?;
    let mut output = Vec::new();
    output.extend_from_slice(MAGIC);
    output.extend_from_slice(&(rasters.len() as u32).to_le_bytes());
    for (w, h, pixels) in rasters {
        output.extend_from_slice(&w.to_le_bytes());
        output.extend_from_slice(&h.to_le_bytes());
        output.extend_from_slice(&pixels);
    }
    std::io::stdout().lock().write_all(&output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(frames: &[(f64, &[u8])]) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&(frames.len() as u32).to_le_bytes());
        for (factor, svg) in frames {
            out.extend_from_slice(&factor.to_le_bytes());
            out.extend_from_slice(&(svg.len() as u32).to_le_bytes());
            out.extend_from_slice(svg);
        }
        out
    }

    #[test]
    fn requests_are_exact_and_bounded() {
        let ok = request(&[(1.0, b"<svg/>"), (2.5, b"<svg></svg>")]);
        let frames = parse(&ok).unwrap();
        assert_eq!(
            frames,
            vec![(1.0, &b"<svg/>"[..]), (2.5, &b"<svg></svg>"[..])]
        );
        assert!(parse(&ok[..ok.len() - 1]).is_err());
        let mut trailing = ok.clone();
        trailing.push(0);
        assert!(parse(&trailing).is_err());
        assert!(parse(&request(&[])).is_err());
        for factor in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(parse(&request(&[(factor, b"<svg/>")])).is_err());
        }
        assert!(parse(&request(&[(1.0, b"")])).is_err());
        assert!(parse(b"RSVG0001\x01\0\0\0").is_err());
    }

    #[test]
    fn frames_render_like_st_cursor_when_librsvg_is_installed() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16"><rect width="32" height="16" fill="#ff0000" opacity="0.5"/></svg>"##;
        // A fractional factor truncates the surface but not the viewport.
        let rasters = match render_all(&[(1.1, &svg[..])]) {
            Err(error) if error.to_string().ends_with("unavailable") => {
                eprintln!("librsvg not installed; skipped");
                return;
            }
            result => result.unwrap(),
        };
        let (w, h, pixels) = &rasters[0];
        assert_eq!((*w, *h), (35, 17));
        assert_eq!(pixels.len(), 35 * 17 * 4);
        // Premultiplied native-endian ARGB: B, G, R, A in memory.
        let pixel = &pixels[..4];
        assert_eq!((pixel[0], pixel[1]), (0, 0));
        assert_eq!(pixel[2], pixel[3]);
        assert!((127..=128).contains(&pixel[3]), "{pixel:?}");
        assert!(render_all(&[(1.0, &b"not svg"[..])]).is_err());
        assert!(render_all(&[(1000.0, &svg[..])]).is_err());
    }
}
