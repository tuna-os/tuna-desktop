//! Wallpaper decoding for the compositor.
//!
//! A crate of its own so the image work is compiled optimised even in
//! debug builds (see the workspace `profile.dev.package` table): the
//! decoders and the resize are generic, so they would otherwise be
//! instantiated, unoptimised, inside the compositor. GNOME 51's default
//! wallpapers are 4096x4096 JPEG XL files.
//!
//! Stability: internal. This crate is not published and makes no SemVer
//! promise; see `docs/api-stability.md` in the repository.

/// Writes a complete, newline-terminated stderr record with one `write_all`
/// (see `tuna_compositor::stderr_record`).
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

pub mod background;
pub mod svg;

use image::GenericImageView;
use image::ImageDecoder;

/// Decoded-image admission: at most 8K geometry (matching
/// [`background::Geometry::valid`]) and a 64 MiB RGBA8 working
/// budget (matching the retained-cache budget). The compressed
/// source cap does NOT bound decoded pixels, so every number below
/// is checked BEFORE its allocation: header dimensions before
/// decode, decoded dimensions before RGBA conversion, stream
/// dimensions before the JXL frame buffer, scaled dimensions
/// before the cover resize.
pub const MAX_DECODED_WIDTH: u32 = 7680;
pub const MAX_DECODED_HEIGHT: u32 = 4320;
pub const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;

/// Admit decoded dimensions: nonzero, within the geometry cap, and
/// with an RGBA8 footprint inside the working budget. Returns the
/// admitted byte footprint. Pure and total (checked arithmetic, no
/// allocation): unit-tested without any decoder.
pub fn admit_dimensions(w: u32, h: u32) -> Option<usize> {
    if w == 0 || h == 0 || w > MAX_DECODED_WIDTH || h > MAX_DECODED_HEIGHT {
        return None;
    }
    let bytes = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if bytes > MAX_DECODED_BYTES {
        return None;
    }
    Some(bytes)
}

/// Source admission. GNOME decodes a wallpaper at its full size and
/// scales it, so real wallpapers are far larger than the retained
/// budget: Bluefin's monthly pictures are 6300x2700 (68 MB as RGBA8,
/// 4% over [`MAX_DECODED_BYTES`]), GNOME's own are 4096x4096 and
/// camera pictures are 6000x4000. A source is admitted up to 8K UHD's
/// pixel count (33.2 MP) on sides of at most 16384, decoded on its
/// bounded worker, and then shrunk to the retained budget
/// ([`fit_retained`]) before anything keeps it. Header dimensions gate
/// the decode before any pixel allocation.
pub const MAX_SOURCE_SIDE: u32 = 16384;
pub const MAX_SOURCE_PIXELS: u64 = 7680 * 4320;
/// jxl-oxide's tracked working set per source pixel (planes of f32
/// samples): measured 20-29 bytes on Bluefin's pictures and up to 38
/// on GNOME 51's Display P3 Adwaita, so 48 bounds the decoder's tracked
/// allocations for any admitted source.
const JXL_WORK_BYTES_PER_PIXEL: u64 = 48;
/// The `image` decoders' allocation bound: an admitted source at up to
/// 16-bit RGBA.
const IMAGE_WORK_BYTES_PER_PIXEL: u64 = 8;

/// Admit source dimensions for a transient decode. Pure and total.
pub fn admit_source(w: u32, h: u32) -> Option<u64> {
    if w == 0 || h == 0 || w > MAX_SOURCE_SIDE || h > MAX_SOURCE_SIDE {
        return None;
    }
    let pixels = u64::from(w) * u64::from(h);
    (pixels <= MAX_SOURCE_PIXELS).then_some(pixels)
}

/// The largest size with `w`:`h`'s aspect that [`admit_dimensions`]
/// admits: `(w, h)` itself when it already fits. Pure and total.
pub fn retained_size(w: u32, h: u32) -> Option<(u32, u32)> {
    if w == 0 || h == 0 {
        return None;
    }
    if admit_dimensions(w, h).is_some() {
        return Some((w, h));
    }
    let (fw, fh) = (f64::from(w), f64::from(h));
    let budget = (MAX_DECODED_BYTES / 4) as f64;
    let scale = (f64::from(MAX_DECODED_WIDTH) / fw)
        .min(f64::from(MAX_DECODED_HEIGHT) / fh)
        .min((budget / (fw * fh)).sqrt())
        .min(1.0);
    let mut size = (
        ((fw * scale).floor() as u32).max(1),
        ((fh * scale).floor() as u32).max(1),
    );
    // Floating-point rounding may leave one row or column over budget.
    while admit_dimensions(size.0, size.1).is_none() {
        if size.0 <= 1 && size.1 <= 1 {
            return None;
        }
        size = ((size.0 - 1).max(1), (size.1 - 1).max(1));
    }
    Some(size)
}

/// Shrink a decoded source to the retained budget, keeping its aspect
/// (box-filtered), and return it with its intrinsic size, which
/// placement keeps using ([`background::Picture`]). Every image
/// [`decode`] returns passes through here, so a returned image always
/// admits its own RGBA conversion.
fn fit_retained(image: image::DynamicImage) -> Option<(image::DynamicImage, [u32; 2])> {
    let (w, h) = image.dimensions();
    let (rw, rh) = retained_size(w, h)?;
    if (rw, rh) == (w, h) {
        return Some((image, [w, h]));
    }
    let image = image.thumbnail_exact(rw, rh);
    admit_dimensions(image.width(), image.height())?;
    Some((image, [w, h]))
}

/// Serializes decodes of sources larger than the retained budget, so
/// concurrent wallpaper workers (outputs, slideshow keyframes, the lock
/// picture) hold at most one large transient working set at a time.
static LARGE_DECODE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn large_decode_guard(pixels: u64) -> Option<std::sync::MutexGuard<'static, ()>> {
    (pixels * 4 > MAX_DECODED_BYTES as u64).then(|| {
        LARGE_DECODE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    })
}

fn strict_limits() -> image::Limits {
    // `Limits` is #[non_exhaustive] in image 0.25.10: struct-literal
    // construction is E0639 outside the crate, so start from the
    // default (512 MiB max_alloc, no dimension caps) and assign.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(MAX_SOURCE_PIXELS * IMAGE_WORK_BYTES_PER_PIXEL);
    limits
}

/// Decode `bytes` and cover-scale them to exactly `w` x `h`, returning
/// ARGB8888 pixels (B, G, R, A in memory). `None` on any failure.
pub fn decode_cover_argb(bytes: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    // The output buffer is admitted before anything decodes.
    admit_dimensions(w, h)?;
    let image = decode(bytes)?.to_rgba8();
    let cover = cover_crop(&image, w, h)?;
    let mut argb = cover.into_raw();
    // RGBA to little-endian ARGB8888: swap R and B in place.
    for px in argb.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some(argb)
}

/// Decode a raster image (`image` crate only; never invokes the external
/// SVG helper) and scale it to fit within `max_side` x `max_side` while
/// preserving aspect ratio, returning `(width, height, straight_rgba8)`.
/// Returns `None` on unsupported, malformed or oversized images.
pub fn decode_raster_thumbnail(bytes: &[u8], max_side: u32) -> Option<(u16, u16, Vec<u8>)> {
    if max_side == 0 || is_jxl(bytes) || !is_raster(bytes) {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes));
    reader.limits(strict_limits());
    let decoder = reader.with_guessed_format().ok()?.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    let _guard = large_decode_guard(admit_source(w, h)?);
    let decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    let (dw, dh) = decoded.dimensions();
    admit_source(dw, dh)?;
    // `DynamicImage::thumbnail` upscales images smaller than `max_side`,
    // whereas thumbnails must only shrink oversized images.
    let thumb = if dw <= max_side && dh <= max_side {
        decoded.to_rgba8()
    } else {
        decoded.thumbnail(max_side, max_side).to_rgba8()
    };
    let (tw, th) = thumb.dimensions();
    let tw = u16::try_from(tw).ok().filter(|&v| v > 0)?;
    let th = u16::try_from(th).ok().filter(|&v| v > 0)?;
    Some((tw, th, thumb.into_raw()))
}

/// Whether an in-process raster codec (JPEG XL, or a format `image`
/// recognizes by its signature AND can read in this build) owns
/// `bytes`. Everything else, SVG and also AVIF/HEIF (which `image`
/// recognizes but this build cannot read), goes to the native GNOME
/// loader helper ([`svg`]), whose output also depends on installed
/// loaders and fonts: only raster decodes may be persisted under a
/// source-file key.
pub fn is_raster(bytes: &[u8]) -> bool {
    // `ImageFormat::reading_enabled` claims AVIF whenever the encoder-only
    // `avif` feature is on, so ask for an actual decoder instead: only an
    // unsupported format leaves this process.
    is_jxl(bytes)
        || image::guess_format(bytes).is_ok()
            && !matches!(
                image::ImageReader::new(std::io::Cursor::new(bytes))
                    .with_guessed_format()
                    .map(|reader| reader.into_decoder()),
                Ok(Err(image::ImageError::Unsupported(_)))
            )
}

/// Decode any format `image` reads, plus JPEG XL (gnome-backgrounds'
/// adwaita-l.jxl and adwaita-d.jxl, Bluefin's monthly pictures) and,
/// for content no in-process codec reads, SVG/SVGZ/AVIF/HEIF through
/// the isolated GNOME loader helper ([`svg`]). Source header
/// dimensions gate the raster decode ([`admit_source`]; strict reader
/// limits reject oversized headers before any pixel allocation), and
/// the decoded picture is then shrunk to the retained budget
/// ([`fit_retained`]), so a returned image always admits its own RGBA
/// conversion.
pub fn decode(bytes: &[u8]) -> Option<image::DynamicImage> {
    decode_sized(bytes).map(|(image, _)| image)
}

/// [`decode`] as a [`background::Picture`]: RGBA pixels within the
/// retained budget, placed at the source's intrinsic size.
pub fn decode_picture(bytes: &[u8]) -> Option<background::Picture> {
    let (image, intrinsic) = decode_sized(bytes)?;
    Some(background::Picture {
        pixels: image.to_rgba8(),
        intrinsic,
    })
}

fn decode_sized(bytes: &[u8]) -> Option<(image::DynamicImage, [u32; 2])> {
    if is_jxl(bytes) {
        return decode_jxl(bytes);
    }
    if !is_raster(bytes) {
        // The native loader accepts declarations/comments, UTF BOMs and
        // SVGZ, so no prefix recognizer here: let it reject non-images.
        return svg::decode(bytes);
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes));
    reader.limits(strict_limits());
    let decoder = reader.with_guessed_format().ok()?.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    let _guard = large_decode_guard(admit_source(w, h)?);
    let image = image::DynamicImage::from_decoder(decoder).ok()?;
    let (w, h) = image.dimensions();
    admit_source(w, h)?;
    fit_retained(image)
}

/// Decode JPEG XL converted to sRGB, as GNOME (mutter's colour
/// management) shows it: GNOME 51's Adwaita wallpapers are Display P3,
/// and read as sRGB unconverted their blues come out dull. A picture
/// that carries an ICC profile (Bluefin's are GIMP-exported with
/// "GIMP built-in sRGB") needs a colour management system for that
/// conversion, so jxl-oxide gets moxcms; without one the render fails
/// with `CmsNotAvailable`. The header size gates the render, an
/// allocation tracker caps the decoder's working memory, and the
/// stream dimensions gate the frame buffer with checked arithmetic.
fn decode_jxl(bytes: &[u8]) -> Option<(image::DynamicImage, [u32; 2])> {
    let jxl = jxl_oxide::JxlImage::builder()
        .read(std::io::Cursor::new(bytes))
        .ok()?;
    let size = &jxl.image_header().size;
    let pixels = admit_source(size.width, size.height)?;
    drop(jxl);
    let _guard = large_decode_guard(pixels);
    // Re-open with the tracker sized to this source: the header alone
    // costs nothing, and a fixed cap either rejects real wallpapers or
    // overcommits for small ones.
    let work = usize::try_from(pixels * JXL_WORK_BYTES_PER_PIXEL).ok()?;
    let mut jxl = jxl_oxide::JxlImage::builder()
        .alloc_tracker(jxl_oxide::AllocTracker::with_limit(work))
        .read(std::io::Cursor::new(bytes))
        .ok()?;
    jxl.set_cms(jxl_oxide::Moxcms);
    jxl.request_color_encoding(jxl_oxide::EnumColourEncoding::srgb(
        jxl_oxide::RenderingIntent::Relative,
    ));
    if let Some(converted) = jxl.render_frame_rgb8(0).ok()? {
        return fit_retained(dynamic_image_from_rgb8(converted)?);
    }
    let render = jxl.render_frame(0).ok()?;
    let mut stream = render.stream();
    let (w, h, c) = (stream.width(), stream.height(), stream.channels());
    admit_source(w, h)?;
    if !(1..=4).contains(&c) {
        return None;
    }
    let buf_len = (w as usize)
        .checked_mul(h as usize)?
        .checked_mul(c as usize)?;
    let mut buf = vec![0u8; buf_len];
    stream.write_to_buffer(&mut buf);
    drop(render);
    let image = match c {
        1 => image::GrayImage::from_raw(w, h, buf).map(image::DynamicImage::ImageLuma8),
        2 => image::GrayAlphaImage::from_raw(w, h, buf).map(image::DynamicImage::ImageLumaA8),
        3 => image::RgbImage::from_raw(w, h, buf).map(image::DynamicImage::ImageRgb8),
        4 => image::RgbaImage::from_raw(w, h, buf).map(image::DynamicImage::ImageRgba8),
        _ => None,
    }?;
    fit_retained(image)
}

fn dynamic_image_from_rgb8(image: jxl_oxide::Rgb8Image) -> Option<image::DynamicImage> {
    let (w, h) = (
        u32::try_from(image.width).ok()?,
        u32::try_from(image.height).ok()?,
    );
    match image.channels {
        3 => image::RgbImage::from_raw(w, h, image.pixels).map(image::DynamicImage::ImageRgb8),
        4 => image::RgbaImage::from_raw(w, h, image.pixels).map(image::DynamicImage::ImageRgba8),
        _ => None,
    }
}

/// JPEG XL signatures: the bare codestream, or the ISO BMFF container.
pub fn is_jxl(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0x0a])
        || bytes.starts_with(&[
            0, 0, 0, 0x0c, b'J', b'X', b'L', b' ', 0x0d, 0x0a, 0x87, 0x0a,
        ])
}

/// Scale `image` to fill `(w, h)` and center-crop the overflow, so the
/// wallpaper covers the output with no bars and no distortion (GNOME's
/// "zoom" picture option).
pub fn cover_crop(image: &image::RgbaImage, w: u32, h: u32) -> Option<image::RgbaImage> {
    let (iw, ih) = image.dimensions();
    if iw == 0 || ih == 0 || w == 0 || h == 0 {
        return None;
    }
    let scale = (w as f64 / iw as f64).max(h as f64 / ih as f64);
    let sw = ((iw as f64 * scale).ceil() as u32).max(w);
    let sh = ((ih as f64 * scale).ceil() as u32).max(h);
    // The intermediate is admitted before the resize allocates it:
    // extreme aspect ratios can scale a small source past the
    // working budget even when source and target each admit.
    admit_dimensions(sw, sh)?;
    let scaled = image::imageops::resize(image, sw, sh, image::imageops::FilterType::Triangle);
    let x = (sw - w) / 2;
    let y = (sh - h) / 2;
    Some(scaled.view(x, y, w, h).to_image())
}

/// GNOME 51's background swap (`background.js` `FADE_ANIMATION_TIME`):
/// the old picture fades out over the new one for 1000 ms.
pub const CROSSFADE_MS: u64 = 1000;

/// Opacity of the outgoing picture `elapsed_ms` into a crossfade
/// (GNOME eases it to zero with ease-out-quad), or `None` once the fade
/// is over and the old picture can be dropped.
pub fn crossfade_old_alpha(elapsed_ms: u64) -> Option<f32> {
    if elapsed_ms >= CROSSFADE_MS {
        return None;
    }
    let t = elapsed_ms as f32 / CROSSFADE_MS as f32;
    Some((1.0 - t) * (1.0 - t))
}

/// GNOME 51's lock-screen background (`unlockDialog.js`): the desktop
/// blurred and dimmed. Fitted against GNOME's own capture: a Gaussian
/// of sigma 20 logical pixels and brightness 0.65.
pub const LOCK_BLUR_SIGMA: f32 = 20.0;
pub const LOCK_BRIGHTNESS: f32 = 0.65;

/// Blur ARGB8888 pixels (`w` x `h`, opaque) with a Gaussian of `sigma`
/// (three box passes each way, which match it closely) and scale every
/// colour by `brightness`. Returns new ARGB8888 pixels, or `None` when
/// the buffer does not hold `w` x `h` pixels.
pub fn blur_dim_argb(argb: &[u8], w: u32, h: u32, sigma: f32, brightness: f32) -> Option<Vec<u8>> {
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 || argb.len() < w * h * 4 {
        return None;
    }
    // Box widths for three passes approximating `sigma` (Kovesi).
    let n = 3.0f32;
    let ideal = (12.0 * sigma * sigma / n + 1.0).sqrt();
    let mut lo = ideal.floor() as i32;
    if lo % 2 == 0 {
        lo -= 1;
    }
    let lo = lo.max(1);
    let hi = lo + 2;
    let m = ((12.0 * sigma * sigma - n * (lo * lo) as f32 - 4.0 * n * lo as f32 - 3.0 * n)
        / (-4.0 * lo as f32 - 4.0))
        .round() as i32;
    let radii: Vec<usize> = (0..3)
        .map(|i| ((if i < m { lo } else { hi }) as usize - 1) / 2)
        .collect();
    let mut planes: Vec<Vec<f32>> = (0..3)
        .map(|c| (0..w * h).map(|i| f32::from(argb[i * 4 + c])).collect())
        .collect();
    let mut tmp = vec![0f32; w * h];
    for plane in &mut planes {
        for &r in &radii {
            box_pass(plane, &mut tmp, w, h, r, true);
            box_pass(&tmp, plane, w, h, r, false);
        }
    }
    let mut out = vec![255u8; w * h * 4];
    for i in 0..w * h {
        for c in 0..3 {
            out[i * 4 + c] = (planes[c][i] * brightness).round().clamp(0.0, 255.0) as u8;
        }
    }
    Some(out)
}

/// One box-blur pass of radius `r`, along rows (`horizontal`) or columns,
/// with edge pixels extended.
fn box_pass(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, horizontal: bool) {
    let (lines, len) = if horizontal { (h, w) } else { (w, h) };
    let at = |line: usize, k: usize| {
        if horizontal {
            line * w + k
        } else {
            k * w + line
        }
    };
    let norm = 1.0 / (2 * r + 1) as f32;
    for line in 0..lines {
        let first = src[at(line, 0)];
        let last = src[at(line, len - 1)];
        let get = |k: isize| -> f32 {
            if k < 0 {
                first
            } else if k as usize >= len {
                last
            } else {
                src[at(line, k as usize)]
            }
        };
        let mut sum: f32 = (-(r as isize)..=r as isize).map(get).sum();
        for k in 0..len {
            dst[at(line, k)] = sum * norm;
            sum += get(k as isize + r as isize + 1) - get(k as isize - r as isize);
        }
    }
}

/// A drop shadow in CSS terms (`0 dy blur spread rgba(0, 0, 0, alpha)`)
/// of a shape whose corners are rounded to `corner`, apart from the card's
/// own radius.
#[derive(Debug, Clone, Copy)]
pub struct Shadow {
    pub corner: f32,
    pub dy: f32,
    pub blur: f32,
    pub spread: f32,
    pub alpha: f32,
}

/// A rendered overview card: premultiplied ARGB8888 (B, G, R, A in
/// memory), with `margin` pixels of shadow around the card itself.
#[derive(Debug, Clone)]
pub struct Card {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub margin: u32,
    /// Where the card is opaque with [`OPAQUE_MARGIN`] to spare, as
    /// (x, y, w, h) in the buffer: the rows between the rounded corners,
    /// and over and under them the columns between the corners.
    pub opaque: Vec<[u32; 4]>,
    /// The card's picture alone, `width - 2 * margin` x `height - 2 *
    /// margin` opaque ARGB8888: no rounding and no shadow, for a frame
    /// that rounds and shadows it itself.
    pub content: Vec<u8>,
}

impl Shadow {
    /// How far the shadow can reach past the card's edges.
    fn margin(&self) -> u32 {
        (self.blur + self.spread + self.dy.abs()).ceil() as u32 + 1
    }
}

/// The columns (and rows) between a [`ShadowSlices`] template's corners:
/// all alike, so they stretch along a card of any size.
pub const SHADOW_STRETCH: u32 = 8;

/// A card's shadow alone, to draw nine-sliced around a card of any size:
/// premultiplied black ARGB8888, `size` x `size`, of a square card
/// `margin` pixels in from each edge. A corner slice is `margin + inner`
/// pixels a side, `inner` of them over the card; [`SHADOW_STRETCH`]
/// pixels between the corners stretch along the edges. Fully covered
/// card pixels are left clear.
#[derive(Debug, Clone)]
pub struct ShadowSlices {
    pub pixels: Vec<u8>,
    pub size: u32,
    pub margin: u32,
    pub inner: u32,
}

/// The [`ShadowSlices`] of a card rounded to at most `radius` under
/// `shadow`: what such a card leaves uncovered keeps its shadow.
pub fn card_shadow(radius: f32, shadow: Shadow) -> ShadowSlices {
    let margin = shadow.margin();
    // Past the corner's arc and the blur, an edge's profile is constant.
    let inner = (radius.max(shadow.corner) + shadow.dy.abs() + 1.5 * shadow.blur).ceil() as u32 + 1;
    let card = 2 * inner + SHADOW_STRETCH;
    let size = card + 2 * margin;
    let mask = shadow_mask(card, card, margin, shadow);
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let (cx, cy) = (x as i64 - margin as i64, y as i64 - margin as i64);
            let covered = cx >= 0
                && cy >= 0
                && (cx as u32) < card
                && (cy as u32) < card
                && coverage(
                    cx as f32 + 0.5,
                    cy as f32 + 0.5,
                    card as f32,
                    card as f32,
                    radius,
                ) >= 1.0;
            if !covered {
                let alpha = f32::from(mask.get_pixel(x, y)[0]) * shadow.alpha;
                pixels[((y * size + x) * 4 + 3) as usize] = alpha.round() as u8;
            }
        }
    }
    ShadowSlices {
        pixels,
        size,
        margin,
        inner,
    }
}

/// The coverage mask of a `w` x `h` card's shadow, `margin` around it:
/// the shadow's shape grown by `spread`, moved by `dy`, blurred
/// (CSS blur radius is twice the Gaussian sigma).
fn shadow_mask(w: u32, h: u32, margin: u32, shadow: Shadow) -> image::GrayImage {
    let (cw, ch) = (w + 2 * margin, h + 2 * margin);
    let mut mask = image::GrayImage::new(cw, ch);
    let grow = shadow.spread;
    for y in 0..ch {
        for x in 0..cw {
            let px = x as f32 + 0.5 - margin as f32;
            let py = y as f32 + 0.5 - margin as f32 - shadow.dy;
            let cov = coverage(
                px + grow,
                py + grow,
                w as f32 + 2.0 * grow,
                h as f32 + 2.0 * grow,
                shadow.corner + grow,
            );
            mask.put_pixel(x, y, image::Luma([(cov * 255.0).round() as u8]));
        }
    }
    if shadow.blur > 0.0 {
        mask = image::imageops::blur(&mask, shadow.blur / 2.0);
    }
    mask
}

/// GNOME's overview workspace card (`.workspace-background`): the part
/// of the desktop at `crop` (x, y, w, h in `full`'s pixels) scaled to
/// `w` x `h`, its corners rounded to `radius`, over a soft shadow.
/// `full` is the output's wallpaper as ARGB8888 (`full_w` x `full_h`);
/// `None` fills the card with `color` (RGB), GNOME's primary-color.
pub fn card(
    full: Option<(&[u8], u32, u32)>,
    crop: (u32, u32, u32, u32),
    color: [u8; 3],
    w: u32,
    h: u32,
    radius: f32,
    shadow: Shadow,
) -> Option<Card> {
    if w == 0 || h == 0 {
        return None;
    }
    // The card's own pixels, straight RGBA.
    let content: image::RgbaImage = match full {
        Some((argb, fw, fh)) if argb.len() >= (fw * fh * 4) as usize => {
            let (cx, cy, cw, ch) = crop;
            if cw == 0 || ch == 0 || cx + cw > fw || cy + ch > fh {
                return None;
            }
            let mut rgba = image::RgbaImage::new(cw, ch);
            for y in 0..ch {
                for x in 0..cw {
                    let i = (((cy + y) * fw + cx + x) * 4) as usize;
                    rgba.put_pixel(x, y, image::Rgba([argb[i + 2], argb[i + 1], argb[i], 255]));
                }
            }
            image::imageops::resize(&rgba, w, h, image::imageops::FilterType::Triangle)
        }
        _ => image::RgbaImage::from_pixel(w, h, image::Rgba([color[0], color[1], color[2], 255])),
    };
    let margin = shadow.margin();
    let (cw, ch) = (w + 2 * margin, h + 2 * margin);
    let mask = shadow_mask(w, h, margin, shadow);
    let mut out = vec![0u8; (cw * ch * 4) as usize];
    for y in 0..ch {
        for x in 0..cw {
            let sa = f32::from(mask.get_pixel(x, y)[0]) / 255.0 * shadow.alpha;
            let (cx, cy) = (x as i64 - margin as i64, y as i64 - margin as i64);
            let (mut r, mut g, mut b, mut a) = (0.0f32, 0.0f32, 0.0f32, sa);
            if cx >= 0 && cy >= 0 && (cx as u32) < w && (cy as u32) < h {
                let cov = coverage(cx as f32 + 0.5, cy as f32 + 0.5, w as f32, h as f32, radius);
                if cov > 0.0 {
                    let p = content.get_pixel(cx as u32, cy as u32);
                    // Card over shadow, premultiplied.
                    r = f32::from(p[0]) / 255.0 * cov;
                    g = f32::from(p[1]) / 255.0 * cov;
                    b = f32::from(p[2]) / 255.0 * cov;
                    a = cov + sa * (1.0 - cov);
                }
            }
            let i = ((y * cw + x) * 4) as usize;
            out[i] = (b * 255.0).round() as u8;
            out[i + 1] = (g * 255.0).round() as u8;
            out[i + 2] = (r * 255.0).round() as u8;
            out[i + 3] = (a * 255.0).round() as u8;
        }
    }
    let opaque = opaque_rects(&out, cw, ch, OPAQUE_MARGIN);
    Some(Card {
        pixels: out,
        width: cw,
        height: ch,
        margin,
        opaque,
        content: content
            .pixels()
            .flat_map(|p| [p[2], p[1], p[0], 255])
            .collect(),
    })
}

/// How many opaque pixels lie between a [`Card::opaque`] rectangle and
/// the nearest pixel that lets anything through. A card drawn scaled
/// (an overview transition) rounds the rectangles out to whole output
/// pixels, and a pixel at their edge filters in the texel beside it:
/// with eight texels to spare the rectangles hold only opaque pixels at
/// any scale from 2/15 up, well under the smallest a card is drawn at.
pub const OPAQUE_MARGIN: u32 = 8;

/// The opaque pixels of a rounded shape in `pixels` (`width` x `height`,
/// alpha in each fourth byte) with only opaque pixels within `margin` of
/// them, as at most three rectangles (x, y, w, h): the rows as wide as
/// the shape's middle row, and over and under them the columns every
/// row up to the shape's edge has. Read from the pixels themselves, so
/// no rectangle comes nearer than that to a pixel that lets anything
/// through.
fn opaque_rects(pixels: &[u8], width: u32, height: u32, margin: u32) -> Vec<[u32; 4]> {
    // A row's opaque pixels when they are one run: (start, end).
    let run = |y: u32| {
        let alpha = |x: u32| pixels[((y * width + x) * 4 + 3) as usize];
        let start = (0..width).find(|x| alpha(*x) == u8::MAX)?;
        let end = (start..width)
            .find(|x| alpha(*x) != u8::MAX)
            .unwrap_or(width);
        (end..width)
            .all(|x| alpha(x) != u8::MAX)
            .then_some((start, end))
    };
    let rows: Vec<Option<(u32, u32)>> = (0..height).map(run).collect();
    // The same with `margin` to spare: inside the runs of every row
    // within `margin`, and `margin` in from their ends.
    let spared = |y: u32| {
        let (first, last) = (y.checked_sub(margin)?, y.checked_add(margin)?);
        let mut columns = (0, width);
        for near in first..=last {
            let (start, end) = (*rows.get(near as usize)?)?;
            columns = (columns.0.max(start), columns.1.min(end));
        }
        let columns = (columns.0 + margin, columns.1.checked_sub(margin)?);
        (columns.0 < columns.1).then_some(columns)
    };
    let runs: Vec<Option<(u32, u32)>> = (0..height).map(spared).collect();
    let middle = height / 2;
    let Some(Some(band)) = runs.get(middle as usize).copied() else {
        return Vec::new();
    };
    let same = |y: &u32| runs[*y as usize] == Some(band);
    let top = (0..middle).rev().take_while(same).last().unwrap_or(middle);
    let bottom = (middle..height).take_while(same).last().unwrap_or(middle) + 1;
    let mut rects = vec![[band.0, top, band.1 - band.0, bottom - top]];
    // The rows from the band out to the shape's edge, and the columns
    // all of them have.
    let mut cap = |outward: &mut dyn Iterator<Item = u32>| {
        let (mut first, mut last, mut columns) = (u32::MAX, 0, band);
        for y in outward {
            let Some((start, end)) = runs[y as usize] else {
                break;
            };
            let narrowed = (columns.0.max(start), columns.1.min(end));
            if narrowed.0 >= narrowed.1 {
                break;
            }
            columns = narrowed;
            first = first.min(y);
            last = last.max(y);
        }
        if first <= last {
            rects.push([columns.0, first, columns.1 - columns.0, last - first + 1]);
        }
    };
    cap(&mut (0..top).rev());
    cap(&mut (bottom..height));
    rects
}

/// How much of the pixel centered at (`x`, `y`) lies inside a `w` x `h`
/// rectangle at the origin with corners rounded to `r`: 0..1, with a
/// one-pixel antialiased edge.
fn coverage(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    // Distance outside the rounded rectangle (negative inside).
    let qx = (x - w / 2.0).abs() - (w / 2.0 - r);
    let qy = (y - h / 2.0).abs() - (h / 2.0 - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
    (0.5 - outside).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_crop_fills_exact_output_for_wide_and_tall_inputs() {
        let wide = image::RgbaImage::new(160, 90);
        let tall = image::RgbaImage::new(90, 160);
        for source in [&wide, &tall] {
            assert_eq!(cover_crop(source, 64, 64).unwrap().dimensions(), (64, 64));
            assert_eq!(cover_crop(source, 96, 48).unwrap().dimensions(), (96, 48));
        }
        assert!(cover_crop(&wide, 0, 64).is_none());
        assert!(cover_crop(&wide, 64, 0).is_none());
    }

    #[test]
    fn pixels_are_argb8888_in_memory_order() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let pixels = decode_cover_argb(&png, 2, 2).unwrap();
        assert_eq!(
            &pixels[..4],
            &[255, 0, 0, 255],
            "blue is B=255, G=0, R=0, A=255"
        );
    }

    #[test]
    fn admission_rejects_zero_overflowing_and_overbudget_geometry() {
        assert!(admit_dimensions(0, 64).is_none());
        assert!(admit_dimensions(64, 0).is_none());
        assert!(admit_dimensions(u32::MAX, u32::MAX).is_none());
        assert!(admit_dimensions(u32::MAX, 1).is_none());
        assert!(admit_dimensions(7681, 4320).is_none());
        assert!(admit_dimensions(7680, 4321).is_none());
        // Full 8K geometry fits the dimension caps but not the byte
        // budget (7680 * 4320 * 4 = 132 MiB).
        assert!(admit_dimensions(7680, 4320).is_none());
        // Exact budget boundary admits: 4096 * 4096 * 4 = 64 MiB.
        assert_eq!(admit_dimensions(4096, 4096), Some(64 * 1024 * 1024));
        assert_eq!(admit_dimensions(1920, 1080), Some(1920 * 1080 * 4));
    }

    /// IEEE CRC32 (bit-by-bit; test-only PNG fixture surgery).
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    /// A valid PNG whose IHDR declares `w` x `h`: encoded small
    /// through the real encoder, then header-patched with a fixed
    /// CRC so the decoder accepts the header and reports the huge
    /// dimensions.
    fn png_with_declared_size(w: u32, h: u32) -> Vec<u8> {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert_eq!(&png[12..16], b"IHDR", "encoder must lead with IHDR");
        png[16..20].copy_from_slice(&w.to_be_bytes());
        png[20..24].copy_from_slice(&h.to_be_bytes());
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        png
    }

    #[test]
    fn oversized_declared_png_is_rejected_before_pixel_alloc() {
        // 100000 x 100000 RGBA would need 40 GB; admission must
        // reject on the header alone, never attempt it.
        let huge = png_with_declared_size(100_000, 100_000);
        assert!(decode(&huge).is_none());
        // Beyond the source admission (8K UHD's pixel count, sides of
        // at most 16384) rejects the same way.
        let big = png_with_declared_size(8000, 8000);
        assert!(decode(&big).is_none());
        let tall = png_with_declared_size(16, 16385);
        assert!(decode(&tall).is_none());
    }

    #[test]
    fn source_admission_and_retained_size_keep_aspect_within_budget() {
        assert!(admit_source(0, 1).is_none());
        assert!(admit_source(16385, 1).is_none());
        assert!(admit_source(7680, 4321).is_none());
        assert_eq!(admit_source(7680, 4320), Some(7680 * 4320));
        assert_eq!(admit_source(16384, 2025), Some(16384 * 2025));
        // Fitting pictures keep their size: GNOME's 4096x4096 exactly fits.
        assert_eq!(retained_size(4096, 4096), Some((4096, 4096)));
        assert_eq!(retained_size(1920, 1200), Some((1920, 1200)));
        // Bluefin's 6300x2700, a 24 MP photo, 8K UHD and a panorama
        // shrink into the budget with their aspect.
        for (w, h) in [(6300, 2700), (6000, 4000), (7680, 4320), (16384, 2025)] {
            let (rw, rh) = retained_size(w, h).unwrap();
            assert!(admit_dimensions(rw, rh).is_some(), "{w}x{h} -> {rw}x{rh}");
            let aspect = f64::from(w) / f64::from(h);
            assert!((f64::from(rw) / f64::from(rh) - aspect).abs() / aspect < 0.002);
            // Nearly all of the budget is used.
            assert!(rw as usize * rh as usize * 4 > MAX_DECODED_BYTES * 99 / 100 || rw == 7680);
        }
        assert_eq!(retained_size(0, 5), None);
    }

    #[test]
    fn large_png_decodes_shrunk_and_keeps_its_intrinsic_size() {
        // 6300x2700 RGBA is 68 MB, 4% over the retained budget: before
        // source admission it decoded to nothing (#wallpaper-xml).
        let mut png = Vec::new();
        image::RgbImage::from_pixel(6300, 2700, image::Rgb([42, 127, 212]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let picture = decode_picture(&png).expect("a 6300x2700 PNG must decode");
        assert_eq!(picture.intrinsic, [6300, 2700]);
        assert_eq!(
            picture.pixels.dimensions(),
            retained_size(6300, 2700).unwrap()
        );
        assert_eq!(picture.pixels.get_pixel(100, 100).0, [42, 127, 212, 255]);
    }

    /// Bluefin's monthly pictures, in shape: 6300x2700 JPEG XL. The day
    /// fixture is modular (lossless) with an embedded ICC profile, the
    /// public-domain "GIMP built-in sRGB" byte for byte, as December's
    /// 12-bluefin-day.jxl is; the night one is lossy XYB sRGB, as June's
    /// 06-bluefin-day.jxl is. Solid colours, encoded by ffmpeg's libjxl.
    #[test]
    fn bluefin_shaped_jpeg_xl_decodes_with_its_icc_profile() {
        let day = include_bytes!("../tests/fixtures/bluefin-shaped-day.jxl");
        let night = include_bytes!("../tests/fixtures/bluefin-shaped-night.jxl");
        let cases: [(&[u8], [u8; 3]); 2] =
            [(&day[..], [42, 127, 212]), (&night[..], [212, 106, 42])];
        for (bytes, rgb) in cases {
            let picture = decode_picture(bytes).expect("Bluefin-shaped JPEG XL must decode");
            assert_eq!(picture.intrinsic, [6300, 2700]);
            assert_eq!(
                picture.pixels.dimensions(),
                retained_size(6300, 2700).unwrap()
            );
            let centre = picture.pixels.get_pixel(3000, 1300).0;
            for channel in 0..3 {
                assert!(
                    (i16::from(centre[channel]) - i16::from(rgb[channel])).abs() <= 2,
                    "{centre:?} is not {rgb:?}"
                );
            }
            assert_eq!(centre[3], 255);
            assert!(is_raster(bytes));
        }
    }

    #[test]
    fn formats_no_in_process_codec_reads_go_to_the_native_loader() {
        // AVIF: `image` recognizes the signature, but this build has only
        // its encoder, so the bytes belong to the native (Glycin) loader.
        let avif = b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf";
        assert!(image::guess_format(avif).is_ok());
        assert!(!is_raster(avif));
        assert!(!is_raster(b"<svg xmlns='http://www.w3.org/2000/svg'/>"));
        assert!(is_raster(&png_with_declared_size(4, 4)));
    }

    #[test]
    fn small_valid_png_still_decodes() {
        let small = png_with_declared_size(4, 4);
        let image = decode(&small).expect("4x4 PNG must decode");
        assert_eq!(image.dimensions(), (4, 4));
    }

    #[test]
    fn truncated_jxl_and_garbage_reject_without_panic() {
        assert!(decode(&[0xff, 0x0a, 0, 0]).is_none());
        assert!(decode(&[0xff, 0x0a, 0xff, 0xff, 0xff, 0xff]).is_none());
        assert!(decode(b"not an image at all....................").is_none());
        assert!(decode(&[]).is_none());
    }

    #[test]
    fn cover_crop_rejects_budget_busting_intermediate() {
        // A panoramic source against a tall target scales the
        // intermediate past 64 MiB even though source and target
        // each admit on their own.
        let pano = image::RgbaImage::new(7680, 8);
        assert!(cover_crop(&pano, 64, 4320).is_none());
        // Ordinary covers still work.
        let photo = image::RgbaImage::new(160, 90);
        assert_eq!(cover_crop(&photo, 64, 64).unwrap().dimensions(), (64, 64));
    }

    #[test]
    fn jpeg_xl_is_recognised() {
        assert!(is_jxl(&[0xff, 0x0a, 0, 0]));
        assert!(is_jxl(b"\0\0\0\x0cJXL \r\n\x87\n...."));
        assert!(!is_jxl(b"\x89PNG\r\n"));
    }

    #[test]
    fn cards_round_their_corners_over_a_shadow() {
        let shadow = Shadow {
            corner: 20.0,
            dy: 4.0,
            blur: 16.0,
            spread: 4.0,
            alpha: 0.2,
        };
        let c = card(None, (0, 0, 0, 0), [10, 20, 30], 100, 60, 20.0, shadow).unwrap();
        assert_eq!((c.width, c.height), (100 + 2 * c.margin, 60 + 2 * c.margin));
        let px = |x: u32, y: u32| {
            let i = ((y * c.width + x) * 4) as usize;
            [
                c.pixels[i],
                c.pixels[i + 1],
                c.pixels[i + 2],
                c.pixels[i + 3],
            ]
        };
        let m = c.margin;
        // Center: the fill colour, opaque (BGRA in memory).
        assert_eq!(px(m + 50, m + 30), [30, 20, 10, 255]);
        // Card corner pixel: outside the 20px rounding, only shadow.
        let corner = px(m, m);
        assert!(corner[3] < 255 && corner[2] == 0, "{corner:?}");
        // Mid edge, just outside the card: shadow, darker below (dy).
        let above = px(m + 50, m - 2)[3];
        let below = px(m + 50, m + 60 + 1)[3];
        assert!(
            below > above && below > 0,
            "shadow {above} above, {below} below"
        );
    }

    #[test]
    fn cards_name_only_opaque_pixels_opaque() {
        let shadow = Shadow {
            corner: 20.0,
            dy: 4.0,
            blur: 16.0,
            spread: 4.0,
            alpha: 0.2,
        };
        let c = card(None, (0, 0, 0, 0), [10, 20, 30], 100, 60, 20.0, shadow).unwrap();
        let alpha = |x: u32, y: u32| c.pixels[((y * c.width + x) * 4 + 3) as usize];
        let m = c.margin;
        // Exactly: the rows between the corners at full width, and the
        // columns between the corners over and under them.
        assert_eq!(
            opaque_rects(&c.pixels, c.width, c.height, 0),
            [
                [m, m + 20, 100, 20],
                [m + 20, m, 60, 20],
                [m + 20, m + 40, 60, 20]
            ]
        );
        assert!(alpha(m - 1, m + 30) < 255 && alpha(m + 50, m - 1) < 255);
        // As the card names them, with the margin to spare all round.
        let spare = OPAQUE_MARGIN;
        assert_eq!(
            c.opaque,
            [
                [m + spare, m + 20 + spare, 100 - 2 * spare, 20 - 2 * spare],
                [m + 20 + spare, m + spare, 60 - 2 * spare, 20],
                [m + 20 + spare, m + 40 - spare, 60 - 2 * spare, 20]
            ]
        );
        for [x, y, w, h] in &c.opaque {
            for py in y - spare..y + h + spare {
                for px in x - spare..x + w + spare {
                    assert_eq!(alpha(px, py), 255, "{px},{py}");
                }
            }
        }
        // A shape without an opaque middle row names nothing, and one too
        // small for the margin neither.
        assert!(opaque_rects(&[0, 0, 0, 254], 1, 1, 0).is_empty());
        assert!(opaque_rects(&[0, 0, 0, 255], 1, 1, 1).is_empty());
    }

    #[test]
    fn card_shadows_slice_around_any_card() {
        let shadow = Shadow {
            corner: 20.0,
            dy: 4.0,
            blur: 16.0,
            spread: 4.0,
            alpha: 0.2,
        };
        let s = card_shadow(30.0, shadow);
        assert_eq!(s.margin, 25);
        assert_eq!(s.size, 2 * (s.margin + s.inner) + SHADOW_STRETCH);
        let alpha = |x: u32, y: u32| s.pixels[((y * s.size + x) * 4 + 3) as usize];
        // Clear over the card, and black: only alpha is set.
        assert_eq!(alpha(s.size / 2, s.size / 2), 0);
        assert!(s.pixels.chunks(4).all(|p| p[..3] == [0, 0, 0]));
        // The columns between the corners are alike, so they stretch.
        let first = s.margin + s.inner;
        for y in 0..s.size {
            for x in first..first + SHADOW_STRETCH {
                assert!(alpha(x, y).abs_diff(alpha(first, y)) <= 1, "{x},{y}");
            }
        }
        // Darker below the card than above it (dy), at most 0.2.
        let below = alpha(first, s.size - s.margin);
        assert!(below > alpha(first, s.margin - 1) && below <= 51);
        // Beside a corner the card's rounding lets the shadow in.
        assert!(alpha(s.margin, s.margin) > 0);
    }

    #[test]
    fn cards_keep_their_picture_apart_from_rounding_and_shadow() {
        let shadow = Shadow {
            corner: 20.0,
            dy: 4.0,
            blur: 16.0,
            spread: 4.0,
            alpha: 0.2,
        };
        let c = card(None, (0, 0, 0, 0), [10, 20, 30], 100, 60, 20.0, shadow).unwrap();
        assert_eq!(c.content.len(), 100 * 60 * 4);
        assert!(c.content.chunks(4).all(|p| p == [30, 20, 10, 255]));
    }

    #[test]
    fn cards_crop_the_desktop_they_show() {
        // A 4x4 wallpaper whose bottom half is white: cropping rows 2..4
        // gives an all-white card.
        let mut argb = vec![0u8; 4 * 4 * 4];
        for i in 8..16 {
            argb[i * 4..i * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
        let shadow = Shadow {
            corner: 0.0,
            dy: 0.0,
            blur: 0.0,
            spread: 0.0,
            alpha: 0.0,
        };
        let c = card(
            Some((&argb, 4, 4)),
            (0, 2, 4, 2),
            [0, 0, 0],
            4,
            2,
            0.0,
            shadow,
        )
        .unwrap();
        let i = ((c.margin * c.width + c.margin) * 4) as usize;
        assert_eq!(&c.pixels[i..i + 4], &[255, 255, 255, 255]);
    }

    #[test]
    fn lock_background_blurs_and_dims() {
        // Left half white, right half black.
        let (w, h) = (64u32, 8u32);
        let mut argb = Vec::new();
        for _ in 0..h {
            for x in 0..w {
                let v = if x < w / 2 { 255 } else { 0 };
                argb.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let out = blur_dim_argb(&argb, w, h, 4.0, 0.5).unwrap();
        let px = |x: u32| out[((3 * w + x) * 4) as usize];
        // Far from the edge: dimmed but unblurred.
        assert_eq!(px(0), 128);
        assert_eq!(px(w - 1), 0);
        // At the edge: a soft ramp, monotone.
        assert!(px(w / 2 - 1) > px(w / 2));
        assert!(px(w / 2 - 1) < 128 && px(w / 2) > 0);
        assert!((px(w / 2 - 1) as i32 + px(w / 2) as i32 - 128).abs() <= 2);
        assert_eq!(out[3], 255);
        assert!(blur_dim_argb(&argb, w, h + 1, 4.0, 0.5).is_none());
    }

    #[test]
    fn garbage_is_none() {
        assert!(decode_cover_argb(b"not an image", 8, 8).is_none());
        assert!(decode_cover_argb(&[0xff, 0x0a, 1, 2, 3], 8, 8).is_none());
    }

    #[test]
    fn clipboard_thumbnail_scales_preserving_aspect_and_rejects_garbage() {
        let big = image::RgbaImage::from_pixel(200, 100, image::Rgba([0x35, 0x84, 0xe4, 0xff]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(big)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let (w, h, rgba) = decode_raster_thumbnail(&png, 96).unwrap();
        assert_eq!((w, h), (96, 48));
        assert_eq!(rgba.len(), 96 * 48 * 4);
        assert_eq!(&rgba[..4], &[0x35, 0x84, 0xe4, 0xff]);

        let small = image::RgbaImage::from_pixel(37, 23, image::Rgba([10, 20, 30, 255]));
        let mut small_png = Vec::new();
        image::DynamicImage::ImageRgba8(small)
            .write_to(
                &mut std::io::Cursor::new(&mut small_png),
                image::ImageFormat::Png,
            )
            .unwrap();
        let (sw, sh, srgba) = decode_raster_thumbnail(&small_png, 96).unwrap();
        assert_eq!((sw, sh), (37, 23));
        assert_eq!(srgba.len(), 37 * 23 * 4);

        assert!(decode_raster_thumbnail(b"not an image", 96).is_none());
        assert!(decode_raster_thumbnail(b"<svg/>", 96).is_none());
        assert!(decode_raster_thumbnail(&png, 0).is_none());
    }

    #[test]
    fn crossfade_eases_the_old_picture_out_over_one_second() {
        assert_eq!(super::crossfade_old_alpha(0), Some(1.0));
        // ease-out-quad: 1 - (1 - (1 - t)^2) at t = 0.5 is 0.25.
        assert_eq!(super::crossfade_old_alpha(500), Some(0.25));
        let late = super::crossfade_old_alpha(900).unwrap();
        assert!(late > 0.0 && late < 0.02);
        assert_eq!(super::crossfade_old_alpha(super::CROSSFADE_MS), None);
        assert_eq!(super::crossfade_old_alpha(u64::MAX), None);
    }
}
