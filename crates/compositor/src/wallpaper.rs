//! Image background behind the solid clear (settings-compat M4).
//!
//! The shell publishes the Settings wallpaper URI out-of-band: it
//! writes the URI to [`wallpaper_drop_path`] in the runtime dir, and
//! the compositor watches its directory for changes. An optional second
//! line carries GNOME's `primary-color` (`#rrggbb`), the colour shown
//! when there is no picture or it cannot be read, as in GNOME. No
//! wallpaper state crosses the control protocol by design. Any
//! failure — missing file, unparsable URI, undecodable image,
//! oversized output — degrades to the solid clear, never an error.

use crate::overview::CardStyle;
use crate::overview_card::{BackdropElement, Clip, ShadowBuffer};
use crate::slideshow::{Sample, Timeline, MAX_XML_BYTES};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use tuna_background::{BackgroundMetadata, PictureSettings};
use tuna_shell_control::features::lock_effects::LockEffects;
use tuna_wallpaper::background::Geometry;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::utils::{Logical, Physical, Point, Rectangle, Size, Transform};

/// Drop-file name in the runtime dir carrying the wallpaper URI.
pub const WALLPAPER_FILE: &str = "tuna-wallpaper";
/// Largest output area (in pixels) a wallpaper is scaled to; bigger
/// outputs keep the solid clear rather than burning memory.
pub const MAX_WALLPAPER_AREA: u64 = 7680 * 4320;
const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;

/// Runtime-dir drop path for the wallpaper URI, beside the control
/// socket and the Wayland socket.
pub fn wallpaper_drop_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join(WALLPAPER_FILE)
}

/// Parse a `file://` wallpaper URI into a filesystem path. Anything
/// else (http, resource, empty) is not a file the compositor can
/// open and reads as absent.
pub fn wallpaper_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.trim().strip_prefix("file://")?;
    let encoded = if rest.starts_with('/') {
        rest
    } else {
        let slash = rest.find('/')?;
        if !rest[..slash].eq_ignore_ascii_case("localhost") {
            return None;
        }
        &rest[slash..]
    };
    // URI delimiters are distinct from escaped filename bytes. Decode once:
    // %2520 names a literal "%20", not a space. Native filenames need not be
    // UTF-8, so preserve their bytes rather than using a lossy display string.
    let encoded = encoded.split(['?', '#']).next()?.as_bytes();
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut index = 0;
    while index < encoded.len() {
        let value = if encoded[index] == b'%' {
            let digit = |byte: u8| (byte as char).to_digit(16).map(|d| d as u8);
            let high = digit(*encoded.get(index + 1)?)?;
            let low = digit(*encoded.get(index + 2)?)?;
            index += 3;
            let value = high * 16 + low;
            // GIO's local file URI conversion rejects escaped separators.
            if value == b'/' {
                return None;
            }
            value
        } else {
            let value = encoded[index];
            index += 1;
            value
        };
        if value == 0 {
            return None;
        }
        bytes.push(value);
    }
    let path = PathBuf::from(OsString::from_vec(bytes));
    path.is_absolute().then_some(path)
}

/// Cached wallpaper image, re-scaled to the output that showed it.
#[derive(Debug)]
struct Loaded {
    paint: Option<serde_json::Value>,
    epoch: Option<String>,
    /// URI text that produced this image (or failed to).
    uri: String,
    /// Output size the pixels match (`None` when the URI failed).
    size: Option<Size<i32, Logical>>,
    /// ARGB8888 pixels at `size`, ready to upload.
    pixels: Option<std::sync::Arc<[u8]>>,
    /// The uploadable buffer, kept so its texture is uploaded once, not
    /// every frame.
    buffer: Option<MemoryRenderBuffer>,
    cards_prewarmed: bool,
}

/// One rendered overview card (GNOME's workspace background), cached by
/// what it shows and its size.
type CardKey = (String, Size<i32, Logical>, i32, i32, i32, Option<[u8; 3]>);

#[derive(Debug)]
struct PendingCard {
    key: CardKey,
    result: std::sync::mpsc::Receiver<Option<tuna_wallpaper::Card>>,
}

struct CardCache {
    key: CardKey,
    buffer: MemoryRenderBuffer,
    margin: i32,
    /// The picture alone, for a frame that rounds and shadows it.
    content: MemoryRenderBuffer,
}

impl CardCache {
    fn new(key: CardKey, card: &tuna_wallpaper::Card) -> Self {
        // What the card names opaque (#503): the backdrop is not painted
        // under it, and drawn pixel for pixel it is drawn without blending.
        let opaque = card
            .opaque
            .iter()
            .map(|&[x, y, w, h]| {
                Rectangle::new((x as i32, y as i32).into(), (w as i32, h as i32).into())
            })
            .collect();
        Self {
            key,
            buffer: MemoryRenderBuffer::from_slice(
                &card.pixels,
                Fourcc::Argb8888,
                (card.width as i32, card.height as i32),
                1,
                Transform::Normal,
                Some(opaque),
            ),
            margin: card.margin as i32,
            content: MemoryRenderBuffer::from_slice(
                &card.content,
                Fourcc::Argb8888,
                (
                    (card.width - 2 * card.margin) as i32,
                    (card.height - 2 * card.margin) as i32,
                ),
                1,
                Transform::Normal,
                None,
            ),
        }
    }

    /// The size of the content this card was rendered with.
    fn rendered(&self) -> Size<i32, Physical> {
        (self.key.2, self.key.3).into()
    }

    /// The picture alone over `card`, clipped by `clip`.
    fn picture(
        &self,
        renderer: &mut GlesRenderer,
        card: Rectangle<i32, Physical>,
        clip: Clip,
    ) -> Option<BackdropElement> {
        let rendered = self.rendered();
        // The whole picture, scaled into the card (#1106).
        let whole = Rectangle::from_size((f64::from(rendered.w), f64::from(rendered.h)).into());
        let element = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            card.loc.to_f64(),
            &self.content,
            Some(clip.alpha),
            Some(whole),
            Some((card.size.w, card.size.h).into()),
            Kind::Unspecified,
        )
        .ok()?;
        Some(BackdropElement::clipped(element, clip))
    }

    /// The card drawn with its content over `card`.
    fn element(
        &self,
        renderer: &mut GlesRenderer,
        card: Rectangle<i32, Physical>,
        alpha: f32,
    ) -> Option<MemoryRenderBufferRenderElement<GlesRenderer>> {
        let rendered = self.rendered();
        let (location, size) = card_placement(card, rendered, self.margin);
        // Left to itself Smithay takes a source rectangle of the drawn
        // size from the buffer's top-left corner: a transition frame
        // would show the settled picture unscaled, cropped or clamped at
        // its edge (#1106). The whole buffer is scaled into the card, as
        // GNOME allocates the workspace background to the workspace.
        let whole = Rectangle::from_size(
            (
                f64::from(rendered.w + 2 * self.margin),
                f64::from(rendered.h + 2 * self.margin),
            )
                .into(),
        );
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            location,
            &self.buffer,
            Some(alpha),
            Some(whole),
            size,
            Kind::Unspecified,
        )
        .ok()
    }
}

/// The render a transition frame scales to its card, as its place in
/// `cards`: the largest one cached of the picture `key` shows. A card
/// shrinking to a small settled size (the app grid's) is then scaled
/// down from the size it left, not blown up from the one it is heading
/// for.
fn largest_render(cards: &[CardCache], key: &CardKey) -> Option<usize> {
    let (uri, output, _, _, top, color) = key;
    cards
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.key.0 == *uri && c.key.1 == *output && c.key.4 == *top && c.key.5 == *color
        })
        .max_by_key(|(_, c)| (i64::from(c.key.2) * i64::from(c.key.3), c.key.2))
        .map(|(index, _)| index)
}

/// Marks the render at `index` drawn or asked for now, by moving it to
/// the back; returns its new place. The cache gives up the render at its
/// front, the one unused longest, so which renders it holds follows from
/// what was drawn and not from the order the workers happened to finish
/// in: a transition frame scales the largest of them, and at a
/// fractional scale one layout alone has more sizes than the cache.
fn touch(cards: &mut Vec<CardCache>, index: usize) -> usize {
    let card = cards.remove(index);
    cards.push(card);
    cards.len() - 1
}

/// Adds a finished render; full, the cache gives up the one unused
/// longest ([`touch`]).
fn cache_card(cards: &mut Vec<CardCache>, card: CardCache) {
    if cards.len() >= MAX_CARDS {
        cards.remove(0);
    }
    cards.push(card);
}

/// Most overview cards cached at once (active and neighbor sizes).
const MAX_CARDS: usize = 4;

/// The drop file as the compositor last read it.
#[derive(Debug, Default)]
enum DropFile {
    /// Nobody reports its changes: it is read at every refresh.
    #[default]
    Unwatched,
    /// Its directory is watched and it changed since it was last read.
    Stale,
    /// Its text since it last changed (`None`: absent or unreadable).
    Read(Option<String>),
}

/// Session wallpaper: reads the drop file when it changes, decodes on
/// change. One cache slot per output size (multi-monitor): each output's
/// cover-crop is decoded once and reused while its size and the URI
/// hold. Slots are area-capped individually and count-capped
/// together, so extra outputs cannot grow memory without bound.
#[derive(Debug, Default)]
pub struct Wallpaper {
    wake: crate::wake::Wake,
    /// The drop file's text, kept between its changes (#503).
    drop_file: DropFile,
    current_uris: Vec<String>,
    loaded: Vec<Loaded>,
    /// Journey-only observation of the last attempted refresh, not a paint claim.
    refresh_stage: Option<&'static str>,
    identities: Vec<IdentitySnapshot>,
    identity_pending: Vec<(String, std::sync::mpsc::Receiver<Observed>)>,
    animation_samples: Vec<AnimationSample>,
    paint_state: Option<serde_json::Value>,
    image_cache: std::sync::Arc<BackgroundCaches>,
    /// Decodes running on worker threads, by URI and output size: a
    /// 4K JPEG XL takes long enough to stall frames, so the clear
    /// colour shows until the picture is ready (GNOME loads
    /// backgrounds asynchronously too).
    pending: Vec<Pending>,
    /// `primary-color` from the drop file's second line.
    color: Option<[f32; 3]>,
    /// The accent color line, when published.
    accent: Option<[f32; 3]>,
    /// Overview cards.
    cards: Vec<CardCache>,
    /// The cards' shadow templates, one per output scale.
    card_shadows: Vec<ShadowBuffer>,
    /// Whether the last card was drawn with a live clip and shadow.
    card_clipped: bool,
    /// Keep unfinished jobs counted across wallpaper/layout changes.
    card_pending: Vec<PendingCard>,
    /// The lock screen's blurred, dimmed copy, by URI and output size.
    locked: Vec<(String, Size<i32, Logical>, MemoryRenderBuffer)>,
    /// Lock-screen blurs running on worker threads (see [`LockBlurs`]).
    lock_blurs: LockBlurs,
    /// Blur my Shell's lockscreen effects (the `lock_effects` feature),
    /// drawn only with its lock blur.
    lock_effects: LockEffects,
    /// The copies Blur my Shell's static blur draws.
    stills: Stills,
    /// What each output size last showed, with the picture it is fading
    /// out of (GNOME's background crossfade).
    shown: Vec<Shown<MemoryRenderBuffer>>,
    /// GNOME's motion policy: the crossfade is a fade, so it runs unless
    /// animations are off, stretched by the slow-down factor.
    policy: tuna_shell_control::motion::MotionPolicy,
    /// Animation time of the frame being drawn.
    now: std::time::Duration,
    /// Proof counters for the crossfade.
    fades: FadeStats,
    /// The picture the last desktop refresh asked for (see [`Shown`]).
    picture: String,
}

/// How a blurred copy of the wallpaper looks: the lock screen's, or Blur
/// my Shell's overview backdrop (`key` tells its cached copies apart).
#[derive(Debug, Clone)]
struct Blur {
    sigma: f32,
    brightness: f32,
    /// The lockscreen pipeline's other effects; neutral elsewhere.
    effects: LockEffects,
    key: Option<String>,
}

/// The lock background's look: `blur`'s sigma (physical pixels) and
/// brightness, with `effects`, under a cache key of its own, or GNOME's (no
/// effects) under the bare URI.
fn lock_look(blur: Option<(f32, f32)>, effects: LockEffects) -> Blur {
    match blur {
        Some((sigma, brightness)) => {
            let mut key = format!("lock:{}:{}", sigma.to_bits(), brightness.to_bits());
            if !effects.is_neutral() {
                key.push_str(&format!(
                    ":{:?}:{}:{}:{}",
                    effects.color_rgba_milli,
                    effects.blend_mode,
                    effects.noise_milli,
                    effects.saturation_milli
                ));
            }
            Blur {
                sigma,
                brightness,
                effects,
                key: Some(key),
            }
        }
        None => Blur {
            sigma: tuna_wallpaper::LOCK_BLUR_SIGMA,
            brightness: tuna_wallpaper::LOCK_BRIGHTNESS,
            effects: LockEffects::NEUTRAL,
            key: None,
        },
    }
}

/// Blur my Shell's lockscreen effects on the blurred copy (`w` pixels
/// wide, B, G, R, A bytes), in the live composite shader's order:
/// saturation, grain, then the colour. Without Mutter's saturation and
/// grain. No channel is left brighter than GNOME's lock screen can be, so
/// a light colour cannot wash out the clock or the prompt.
fn draw_lock_effects(pixels: &mut [u8], w: usize, effects: LockEffects) {
    if effects.is_neutral() || w == 0 {
        return;
    }
    let unit = |milli: u32| milli as f32 / 1000.0;
    let saturation = unit(effects.saturation_milli);
    let noise = unit(effects.noise_milli);
    let tint = effects.color_rgba_milli.map(unit);
    let mode = crate::background_blur::resolve_blend_mode(effects.blend_mode);
    let cap = (tuna_wallpaper::LOCK_BRIGHTNESS * 255.0).round();
    for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let mut color = [2, 1, 0].map(|c| f32::from(pixel[c]) / 255.0);
        let luma = 0.299 * color[0] + 0.587 * color[1] + 0.114 * color[2];
        color = color.map(|c| luma + (c - luma) * saturation);
        if noise > 0.0 {
            // The shader's `random_noise`, by the pixel: the same every time.
            let dot = (i % w) as f32 * 0.067_110_56 + (i / w) as f32 * 0.005_837_15;
            let random = (52.982_918 * dot.fract()).fract();
            let grain = crate::background_blur::grain(random) * noise;
            color = color.map(|c| c + grain);
        }
        if tint[3] > 0.0 {
            let base = color.map(|c| c.clamp(0.0, 1.0));
            color = crate::background_blur::apply_color(mode, base, tint);
        }
        for (channel, value) in [2, 1, 0].into_iter().zip(color) {
            pixel[channel] = (value * 255.0).round().clamp(0.0, cap) as u8;
        }
    }
}

/// The lock screen's blur (`tuna_wallpaper::blur_dim_argb`, a CPU box
/// blur of the whole output) off the event loop. Run inline it held the
/// loop for 100-200 ms the first time a lock showed a picture: on
/// himachal (1920x1200) Super+L's key release reached the compositor
/// 195 ms late ("event processing lagging behind by 195ms") right after
/// the lock picture decoded. Until the blur is ready the lock clears to
/// the dimmed primary colour, as it already does while the picture is
/// decoding. GNOME blurs on the GPU and never stalls its frame clock.
#[derive(Debug, Default)]
struct LockBlurs {
    jobs: Vec<LockBlurJob>,
}

#[derive(Debug)]
struct LockBlurJob {
    uri: String,
    size: Size<i32, Logical>,
    result: std::sync::mpsc::Receiver<Option<Vec<u8>>>,
}

impl LockBlurs {
    /// The blurred copy of `full` once its worker has finished, else
    /// `None` after starting (or while waiting for) that worker. Never
    /// runs `blur` on the calling thread and never waits for it.
    fn poll<F>(
        &mut self,
        uri: &str,
        size: Size<i32, Logical>,
        full: Option<std::sync::Arc<[u8]>>,
        wake: &crate::wake::Wake,
        blur: F,
    ) -> Option<Vec<u8>>
    where
        F: FnOnce(std::sync::Arc<[u8]>, Size<i32, Logical>) -> Option<Vec<u8>> + Send + 'static,
    {
        if let Some(index) = self
            .jobs
            .iter()
            .position(|job| job.uri == uri && job.size == size)
        {
            return match self.jobs[index].result.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Ok(pixels) => {
                    self.jobs.remove(index);
                    pixels
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.jobs.remove(index);
                    None
                }
            };
        }
        let full = full?;
        self.forget_finished();
        // Bounded like the decodes: each job holds a full-output copy.
        if self.jobs.len() >= MAX_WALLPAPER_SLOTS {
            return None;
        }
        if let Some(result) = spawn_blur("tuna-lock-blur", full, size, wake, blur) {
            self.jobs.push(LockBlurJob {
                uri: uri.to_owned(),
                size,
                result,
            });
        }
        None
    }

    /// Drop jobs whose result nobody will collect (a layout change).
    fn forget_finished(&mut self) {
        self.jobs.retain(|job| {
            !matches!(
                job.result.try_recv(),
                Ok(_) | Err(std::sync::mpsc::TryRecvError::Disconnected)
            )
        });
    }
}

/// Most copies of the wallpaper kept for the static blur: the bar's and
/// the dock's looks on four outputs. A 4K copy is 33 MB.
const MAX_STILLS: usize = 8;

/// How a copy for the static blur looks, in the output's pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StillLook {
    pub sigma: f32,
    pub brightness: f32,
}

/// One blurred copy, of `picture` (which names its settings and geometry
/// too) at an output's `size`.
#[derive(Debug)]
struct Still {
    picture: String,
    size: Size<i32, Logical>,
    look: StillLook,
    /// Tells copies apart in damage tracking; never used twice.
    serial: usize,
    state: StillState,
}

#[derive(Debug)]
enum StillState {
    Blurring(std::sync::mpsc::Receiver<Option<Vec<u8>>>),
    Ready(MemoryRenderBuffer),
    /// The blur gave nothing: not tried again for this copy.
    Failed,
}

/// What an output draws the static blur with now.
#[derive(Debug)]
struct StillUse {
    output: String,
    picture: String,
    size: Size<i32, Logical>,
    looks: Vec<StillLook>,
}

/// The wallpaper blurred once for each look of Blur my Shell's static blur
/// (`static-blur`), apart from the lock's and the overview's copies, which
/// evict each other by age. A copy stays while its output shows its picture
/// and the settings ask for its look, whether or not a surface is drawn
/// over it now, and goes as soon as they do not.
#[derive(Debug, Default)]
struct Stills {
    copies: Vec<Still>,
    uses: Vec<StillUse>,
    serial: usize,
    /// A clone lives as long as each running worker.
    workers: std::sync::Arc<()>,
}

impl Stills {
    /// `output` shows `picture` and may ask for `looks`: drop what no
    /// output uses any more.
    fn keep(&mut self, output: &str, picture: &str, size: Size<i32, Logical>, looks: &[StillLook]) {
        match self.uses.iter_mut().find(|used| used.output == output) {
            Some(used) if used.picture == picture && used.size == size && used.looks == looks => {
                return
            }
            Some(used) => {
                picture.clone_into(&mut used.picture);
                used.size = size;
                looks.clone_into(&mut used.looks);
            }
            None => self.uses.push(StillUse {
                output: output.to_owned(),
                picture: picture.to_owned(),
                size,
                looks: looks.to_vec(),
            }),
        }
        self.prune();
    }

    /// Forget the outputs that are not `there` any more.
    fn keep_outputs(&mut self, there: impl Fn(&str) -> bool) {
        let before = self.uses.len();
        self.uses.retain(|used| there(&used.output));
        if self.uses.len() != before {
            self.prune();
        }
    }

    fn prune(&mut self) {
        let uses = &self.uses;
        self.copies.retain(|copy| {
            uses.iter().any(|used| {
                used.picture == copy.picture
                    && used.size == copy.size
                    && used.looks.contains(&copy.look)
            })
        });
    }

    /// The copy of `picture` with `look`, once its worker has finished,
    /// else `None` after starting (or while waiting for) that worker.
    /// `full` is the picture, sharp. Never blurs on the calling thread and
    /// never waits. A cache full of copies in use takes no other.
    fn get<F>(
        &mut self,
        picture: &str,
        size: Size<i32, Logical>,
        look: StillLook,
        full: impl FnOnce() -> Option<std::sync::Arc<[u8]>>,
        wake: &crate::wake::Wake,
        blur: F,
    ) -> Option<(&MemoryRenderBuffer, usize)>
    where
        F: FnOnce(std::sync::Arc<[u8]>, Size<i32, Logical>) -> Option<Vec<u8>> + Send + 'static,
    {
        let at = self
            .copies
            .iter()
            .position(|copy| copy.picture == picture && copy.size == size && copy.look == look);
        let Some(at) = at else {
            if self.copies.len() >= MAX_STILLS
                || std::sync::Arc::strong_count(&self.workers) > MAX_WALLPAPER_SLOTS
            {
                return None;
            }
            let running = self.workers.clone();
            let result = spawn_blur("tuna-still-blur", full()?, size, wake, move |full, size| {
                let pixels = blur(full, size);
                drop(running);
                pixels
            })?;
            self.serial += 1;
            self.copies.push(Still {
                picture: picture.to_owned(),
                size,
                look,
                serial: self.serial,
                state: StillState::Blurring(result),
            });
            return None;
        };
        let copy = &mut self.copies[at];
        if let StillState::Blurring(result) = &copy.state {
            let pixels = match result.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => return None,
                Ok(pixels) => pixels,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
            };
            copy.state = match pixels {
                Some(pixels) => StillState::Ready(MemoryRenderBuffer::from_slice(
                    &pixels,
                    Fourcc::Argb8888,
                    (size.w, size.h),
                    1,
                    Transform::Normal,
                    opaque_region(&pixels, (size.w, size.h)),
                )),
                None => StillState::Failed,
            };
        }
        match &copy.state {
            StillState::Ready(buffer) => Some((buffer, copy.serial)),
            _ => None,
        }
    }
}

/// Run `blur` on `full` on a thread called `name`, which wakes the loop
/// once its result is there; `None` when no thread starts.
fn spawn_blur<F>(
    name: &str,
    full: std::sync::Arc<[u8]>,
    size: Size<i32, Logical>,
    wake: &crate::wake::Wake,
    blur: F,
) -> Option<std::sync::mpsc::Receiver<Option<Vec<u8>>>>
where
    F: FnOnce(std::sync::Arc<[u8]>, Size<i32, Logical>) -> Option<Vec<u8>> + Send + 'static,
{
    let (send, result) = std::sync::mpsc::channel();
    let completion = wake.completion();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _completion = completion;
            let result_sender = send;
            let _ = result_sender.send(blur(full, size));
        })
        .ok()?;
    Some(result)
}

/// The picture one output size shows, and the one it replaced while
/// that fades out over it. Both textures stay alive until the fade
/// ends; afterwards only the current one is kept.
#[derive(Debug)]
struct Shown<B> {
    size: Size<i32, Logical>,
    /// The picture (source, placement, file identity): a new one fades.
    picture: String,
    /// The exact frame (an animated background's sample included).
    key: String,
    buffer: B,
    fading: Option<(B, std::time::Duration)>,
}

/// Record that `output` now has `current` ready for frame `key` of
/// `picture` (`None`: still decoding). A different picture replacing a
/// shown one swaps in, crossfading unless `still`; returns whether a
/// picture swapped. A new frame of the same picture (an animated background's
/// next step, which blends by itself) swaps in at once. A picture still
/// decoding leaves the old one on screen.
fn present<B>(
    shown: &mut Vec<Shown<B>>,
    output: Size<i32, Logical>,
    picture: &str,
    key: &str,
    current: Option<B>,
    now: std::time::Duration,
    still: bool,
) -> bool {
    let Some(buffer) = current else {
        return false;
    };
    match shown.iter_mut().find(|s| s.size == output) {
        Some(slot) if slot.key == key => false,
        Some(slot) if slot.picture == picture => {
            slot.buffer = buffer;
            key.clone_into(&mut slot.key);
            false
        }
        Some(slot) => {
            let old = std::mem::replace(&mut slot.buffer, buffer);
            picture.clone_into(&mut slot.picture);
            key.clone_into(&mut slot.key);
            slot.fading = (!still).then_some((old, now));
            true
        }
        None => {
            if shown.len() >= MAX_WALLPAPER_SLOTS {
                shown.remove(0);
            }
            shown.push(Shown {
                size: output,
                picture: picture.to_owned(),
                key: key.to_owned(),
                buffer,
                fading: None,
            });
            false
        }
    }
}

/// The outgoing picture and its opacity at `now`, dropping it once the
/// fade has ended so the steady state holds one texture.
/// `slowdown` is GNOME's slow-down factor.
fn fading_at<B: Clone>(
    slot: &mut Shown<B>,
    now: std::time::Duration,
    slowdown: f64,
) -> Option<(B, f32)> {
    let out = slot.fading.as_ref().and_then(|(old, start)| {
        let elapsed = now.saturating_sub(*start).as_secs_f64() * 1000.0 / slowdown;
        let elapsed = elapsed.clamp(0.0, u64::MAX as f64) as u64;
        tuna_wallpaper::crossfade_old_alpha(elapsed).map(|alpha| (old.clone(), alpha))
    });
    if out.is_none() {
        slot.fading = None;
    }
    out
}

/// End the fades that are over at `now`; whether any is still running.
fn retire_finished<B: Clone>(
    shown: &mut [Shown<B>],
    now: std::time::Duration,
    slowdown: f64,
) -> bool {
    // Every slot, not `any`: asking also retires a finished crossfade.
    let mut running = false;
    for slot in shown {
        running |= fading_at(slot, now, slowdown).is_some();
    }
    running
}

/// Crossfade observations for the proofs: swaps seen, frames drawn
/// mid-fade, and whether one is running now.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct FadeStats {
    pub started: u64,
    pub animated_frames: u64,
    pub active: bool,
    /// The outgoing picture's opacity while it fades.
    pub value: Option<f32>,
}

impl std::fmt::Debug for CardCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CardCache").field("key", &self.key).finish()
    }
}

/// GNOME's default accent colour, blue (`#3584e4`).
pub(crate) const DEFAULT_ACCENT: [f32; 3] = [53.0 / 255.0, 132.0 / 255.0, 228.0 / 255.0];

/// Parse `#rrggbb` (GNOME's `primary-color` format) into 0..1 floats.
pub fn parse_color(text: &str) -> Option<[f32; 3]> {
    let hex = text.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([
        f32::from(channel(0)?) / 255.0,
        f32::from(channel(2)?) / 255.0,
        f32::from(channel(4)?) / 255.0,
    ])
}

#[derive(Debug)]
struct Pending {
    paint: Option<serde_json::Value>,
    epoch: Option<String>,
    uri: String,
    size: Size<i32, Logical>,
    result: std::sync::mpsc::Receiver<Option<Vec<u8>>>,
}

/// The whole buffer when no pixel of `pixels` (`Argb8888`, alpha in each
/// fourth byte) lets anything through, as every picture GNOME composes
/// over its background colour is (#503): drawing culls what lies beneath
/// it, and on a target without a transform draws it without blending,
/// as Mutter's background actor is drawn.
fn opaque_region(
    pixels: &[u8],
    size: (i32, i32),
) -> Option<Vec<Rectangle<i32, smithay::utils::Buffer>>> {
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|pixel| pixel[3] == u8::MAX)
        .then(|| vec![Rectangle::from_size(size.into())])
}

/// Most cached sizes at once; each slot holds at most
/// `MAX_WALLPAPER_AREA` pixels, so the cache stays bounded while
/// covering the common multi-output case.
const MAX_WALLPAPER_SLOTS: usize = 4;

#[derive(Debug)]
struct IdentitySnapshot {
    uri: String,
    value: std::sync::Arc<SourceObservation>,
    observed: std::time::Instant,
    /// What reports a change to what `value` read (`None`: nothing could
    /// be watched).
    watch: Option<SourceWatch>,
}

impl IdentitySnapshot {
    /// Observed again on a timer ([`SAFETY_RECHECK`]): a source no complete
    /// watch vouches for. A slideshow whose watch is complete is not: its
    /// pictures are watched, and its clock is [`Wallpaper::clock_deadline`].
    fn timed(&self) -> bool {
        !self.watch.as_ref().is_some_and(|watch| watch.complete)
    }
}

/// One finished observation and the watch on what it read.
type Observed = (std::sync::Arc<SourceObservation>, Option<SourceWatch>);

/// How long an observation goes unrepeated when no watch vouches for it:
/// a source on a filesystem inotify does not report every change of (a
/// network or FUSE mount), one whose watch could not be placed, and a
/// slideshow, whose pictures follow the clock. Five seconds is GIO's poll
/// interval for a file it cannot monitor (`gpollfilemonitor.c`,
/// `POLL_TIME_SECS`), and each repetition reads and hashes every file
/// the source names, which on a network mount is traffic.
const SAFETY_RECHECK: std::time::Duration = std::time::Duration::from_secs(5);

/// Most inotify watches one source places: the picture's directory, each
/// symbolic link's on the way to it and the picture itself, for the
/// source and each slideshow picture.
const MAX_SOURCE_WATCHES: usize = 64;

/// The inotify watch on what one source observation read (#503), as
/// GNOME's `background.js` monitors its file with a `Gio.FileMonitor`:
/// each directory holding the file or a symbolic link on the way to it,
/// for that name being written, replaced, renamed over, re-permissioned
/// or removed, and the file itself, for writes through another link to
/// it. A thread waits on it and wakes the loop once per change; the
/// next refresh observes the source again.
#[derive(Debug)]
struct SourceWatch {
    changed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Every path read is on a filesystem inotify vouches for, and every
    /// watch was placed: no timed re-observation is needed.
    complete: bool,
    /// Closing it ends the waiting thread.
    _stop: std::os::unix::net::UnixStream,
}

impl SourceWatch {
    /// Whether a change was reported since the last call.
    fn take_changed(&self) -> bool {
        self.changed
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    fn pending(&self) -> bool {
        self.changed.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Watches being placed, on the observation worker, before each path is
/// read ([`SourceObservation::observe_watched`]).
struct WatchSet {
    fd: Option<std::os::fd::OwnedFd>,
    /// Per watch descriptor, the names in that directory that matter;
    /// empty for a watch on the file itself.
    names: Vec<(i32, Vec<OsString>)>,
    complete: bool,
}

impl WatchSet {
    fn new() -> Self {
        use rustix::fs::inotify;
        let fd = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK).ok();
        Self {
            complete: fd.is_some(),
            fd,
            names: Vec::new(),
        }
    }

    fn place(&mut self, path: &std::path::Path, name: Option<&std::ffi::OsStr>) -> bool {
        use rustix::fs::inotify::{self, WatchFlags};
        let Some(fd) = &self.fd else {
            return false;
        };
        let mask = if name.is_some() {
            WatchFlags::CLOSE_WRITE
                | WatchFlags::MODIFY
                | WatchFlags::ATTRIB
                | WatchFlags::CREATE
                | WatchFlags::DELETE
                | WatchFlags::MOVED_FROM
                | WatchFlags::MOVED_TO
                | WatchFlags::DELETE_SELF
                | WatchFlags::MOVE_SELF
                | WatchFlags::ONLYDIR
        } else {
            WatchFlags::CLOSE_WRITE
                | WatchFlags::MODIFY
                | WatchFlags::ATTRIB
                | WatchFlags::DELETE_SELF
                | WatchFlags::MOVE_SELF
        };
        let known = self.names.len();
        if known >= MAX_SOURCE_WATCHES {
            return false;
        }
        let Ok(wd) = inotify::add_watch(fd, path, mask) else {
            return false;
        };
        // A directory watched again returns its descriptor again.
        let entry = match self.names.iter().position(|(known, _)| *known == wd) {
            Some(at) => &mut self.names[at].1,
            None => {
                self.names.push((wd, Vec::new()));
                &mut self.names[known].1
            }
        };
        if let Some(name) = name {
            if !entry.iter().any(|known| known == name) {
                entry.push(name.to_owned());
            }
        }
        true
    }

    /// Watch `path`: the directory entry of the path, of every symbolic
    /// link it resolves through and of the file it ends at, and the file.
    fn add(&mut self, path: &std::path::Path) {
        let mut path = path.to_path_buf();
        // Linux follows at most 40 links.
        for _ in 0..40 {
            let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                self.complete = false;
                return;
            };
            let dir = if dir.as_os_str().is_empty() {
                std::path::Path::new(".")
            } else {
                dir
            };
            if !self.place(dir, Some(name)) || !crate::wake::inotify_reliable(dir) {
                self.complete = false;
            }
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    let Ok(target) = std::fs::read_link(&path) else {
                        self.complete = false;
                        return;
                    };
                    path = dir.join(target);
                }
                Ok(_) => {
                    // A missing file is reported by its directory entry.
                    if !self.place(&path, None) {
                        self.complete = false;
                    }
                    return;
                }
                Err(_) => return,
            }
        }
        self.complete = false;
    }

    /// The loop's handle, and the thread's end of the watch.
    fn split(self, wake: crate::wake::Wake) -> (Option<SourceWatch>, Option<WatchWaiter>) {
        let Some(fd) = self.fd else {
            return (None, None);
        };
        let Ok((stop, stopped)) = std::os::unix::net::UnixStream::pair() else {
            return (None, None);
        };
        let changed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        (
            Some(SourceWatch {
                changed: changed.clone(),
                complete: self.complete,
                _stop: stop,
            }),
            Some(WatchWaiter {
                fd,
                names: self.names,
                changed,
                stopped,
                wake,
            }),
        )
    }
}

/// The observation worker's thread, kept to wait on its watch.
struct WatchWaiter {
    fd: std::os::fd::OwnedFd,
    names: Vec<(i32, Vec<OsString>)>,
    changed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stopped: std::os::unix::net::UnixStream,
    wake: crate::wake::Wake,
}

impl WatchWaiter {
    /// Report changes until the watch's owner drops it, or until the
    /// watch is lost (a watched directory or file went away, its
    /// filesystem was unmounted, the queue overflowed): the change is
    /// reported then, and the re-observation places a new watch.
    fn run(self) {
        use rustix::event::{PollFd, PollFlags};
        use rustix::fs::inotify::{self, ReadFlags};
        use std::os::unix::ffi::OsStrExt;
        loop {
            let mut fds = [
                PollFd::new(&self.fd, PollFlags::IN),
                PollFd::new(&self.stopped, PollFlags::IN),
            ];
            match crate::wake::poll_fds(&mut fds, None) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return,
                Ok(_) if !fds[1].revents().is_empty() => return,
                Ok(_) => {}
            }
            let mut buf = [std::mem::MaybeUninit::<u8>::uninit(); 4096];
            let mut events = inotify::Reader::new(&self.fd, &mut buf);
            let (mut hit, mut lost) = (false, false);
            while let Ok(event) = events.next() {
                let flags = event.events();
                lost |= flags.intersects(
                    ReadFlags::QUEUE_OVERFLOW
                        | ReadFlags::IGNORED
                        | ReadFlags::UNMOUNT
                        | ReadFlags::DELETE_SELF
                        | ReadFlags::MOVE_SELF,
                );
                hit |= match self.names.iter().find(|(wd, _)| *wd == event.wd()) {
                    // The file itself.
                    Some((_, names)) if names.is_empty() => true,
                    Some((_, names)) => event.file_name().is_some_and(|name| {
                        names
                            .iter()
                            .any(|known| known.as_bytes() == name.to_bytes())
                    }),
                    None => false,
                };
            }
            if (hit || lost) && !self.changed.swap(true, std::sync::atomic::Ordering::AcqRel) {
                self.wake.signal();
            }
            if lost {
                return;
            }
        }
    }
}

type ImageCache = std::sync::Mutex<
    Vec<(
        FileIdentity,
        std::sync::Arc<tuna_wallpaper::background::Picture>,
    )>,
>;

type PlacedKey = (FileIdentity, tuna_background::Placement, Geometry);
type PlacementCache = std::sync::Mutex<
    Vec<(
        PlacedKey,
        std::sync::Arc<tuna_wallpaper::background::PlacedImage>,
    )>,
>;
#[derive(Debug, Default)]
struct BackgroundCaches {
    images: ImageCache,
    placed: PlacementCache,
    persistent_root: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
struct SourceObservation {
    generation: String,
    identity: Option<FileIdentity>,
    xml: bool,
    timeline: Option<Timeline>,
    references: Vec<(PathBuf, Option<FileIdentity>)>,
}
#[derive(Debug)]
struct AnimationSample {
    key: String,
    sampled_wall: f64,
    sampled_mono: std::time::Instant,
    sample: Sample,
}
type AnimationPaint = (Sample, Vec<(PathBuf, Option<FileIdentity>)>);

/// Whether a retained slideshow sample must be re-taken: its GNOME step
/// interval elapsed, or the wall clock moved differently from the monotonic
/// clock. GNOME Shell 51 re-samples immediately on resume (`prepare-for-sleep`
/// false) and on a timezone change (`js/ui/background.js` lines 414-427);
/// GnomeBG samples `g_get_real_time()` (`gnome-bg-slide-show.c` `now()`).
/// `Instant` is CLOCK_MONOTONIC, which stops across suspend, so more than a
/// second of disagreement identifies a resume or a wall-clock step.
fn sample_due(sampled_wall: f64, elapsed_mono: f64, interval: f64, now_wall: f64) -> bool {
    elapsed_mono >= interval || ((now_wall - sampled_wall) - elapsed_mono).abs() > 1.0
}

#[derive(Debug, Clone)]
struct Paint {
    epoch: Option<String>,
    uri: String,
    identity: Option<FileIdentity>,
    animation: Option<AnimationPaint>,
}

impl Wallpaper {
    /// Blur my Shell's lockscreen effects; whether they changed.
    pub(crate) fn set_lock_effects(&mut self, effects: LockEffects) -> bool {
        std::mem::replace(&mut self.lock_effects, effects) != effects
    }
    pub(crate) fn lock_effects(&self) -> LockEffects {
        self.lock_effects
    }
    pub(crate) fn set_wake(&self, wake: &crate::wake::Wake) {
        self.wake.connect(wake);
    }
    /// The drop file's directory is watched: from now on the file is read
    /// again only after [`drop_changed`](Self::drop_changed), not at
    /// every refresh.
    pub(crate) fn watch_drop(&mut self) {
        self.drop_file = DropFile::Stale;
    }
    /// The drop file was written, replaced or removed.
    pub(crate) fn drop_changed(&mut self) {
        if !matches!(self.drop_file, DropFile::Unwatched) {
            self.drop_file = DropFile::Stale;
        }
    }
    /// When the slideshow picture last asked for goes stale: the next step
    /// of a transition, or the end of a still slide. The wall clock
    /// changes it, which no event reports, so it is sampled by being
    /// drawn. `None` for a still picture, or a slideshow that never
    /// changes.
    pub(crate) fn clock_deadline(&self) -> Option<std::time::Instant> {
        self.animation_samples
            .iter()
            .filter(|sample| {
                self.current_uris.iter().any(|uri| {
                    sample
                        .key
                        .strip_prefix(uri.as_str())
                        .is_some_and(|rest| rest.starts_with('\n'))
                })
            })
            .filter(|sample| sample.sample.interval.is_finite())
            .filter_map(|sample| {
                let step = std::time::Duration::try_from_secs_f64(sample.sample.interval).ok()?;
                sample.sampled_mono.checked_add(step)
            })
            .min()
    }
    /// When a current source is next observed again on a timer: only one
    /// no watch vouches for, or a slideshow ([`SAFETY_RECHECK`]). A
    /// watched picture is observed again when its watch reports a change,
    /// which wakes the loop itself (#503).
    pub(crate) fn maintenance_deadline(&self) -> Option<std::time::Instant> {
        let now = std::time::Instant::now();
        let clock = self.clock_deadline().map(|at| {
            if at <= now {
                now + std::time::Duration::from_millis(16)
            } else {
                at
            }
        });
        let identity = self
            .identities
            .iter()
            .filter(|item| self.current_uris.contains(&item.uri))
            .filter(|item| {
                !self
                    .identity_pending
                    .iter()
                    .any(|(uri, _)| uri == &item.uri)
            })
            .filter_map(|item| {
                let now = std::time::Instant::now();
                let deadline = if item.watch.as_ref().is_some_and(SourceWatch::pending) {
                    // Reported, but refresh has not run since.
                    now
                } else if item.timed() {
                    item.observed + SAFETY_RECHECK
                } else {
                    return None;
                };
                // An unsupported render size must not spin on a deadline that
                // refresh could not service: retry one display frame later.
                Some(if deadline <= now {
                    now + std::time::Duration::from_millis(16)
                } else {
                    deadline
                })
            })
            .min();
        [clock, identity].into_iter().flatten().min()
    }

    /// Empty wallpaper (solid clear until a drop file appears).
    pub fn new() -> Self {
        Self {
            image_cache: std::sync::Arc::new(BackgroundCaches {
                persistent_root: crate::placed_cache::root(),
                ..Default::default()
            }),
            ..Self::default()
        }
    }

    /// Mutter's `invalidate_monitor_backgrounds` on `monitors-changed`:
    /// what was drawn for the old layout is dropped and the new layout
    /// draws on demand, so a scale or hotplug storm keeps one picture
    /// per monitor rather than one per layout it went through. What is
    /// on screen (`shown`) stays until its replacement is ready, so
    /// nothing flashes; decoded source images stay too, like Mutter's
    /// `MetaBackgroundImageCache`.
    pub fn monitors_changed(&mut self) {
        self.loaded.clear();
        self.locked.clear();
        self.lock_blurs.forget_finished();
        self.stills.keep_outputs(|_| false);
        self.animation_samples.clear();
        if let Ok(mut placed) = self.image_cache.placed.lock() {
            placed.clear();
        }
    }

    /// Counts only; benchmark observation must not start work or wait for it.
    #[cfg(feature = "drm")]
    pub(crate) fn card_counts(&self) -> (usize, usize) {
        (self.cards.len(), self.card_pending.len())
    }

    /// Bounded in-memory observations only. Never inspect an arbitrary source
    /// path from the frame/snapshot thread and never equate decoded pixels
    /// with a successfully painted desktop frame.
    pub fn diagnostics(&self) -> serde_json::Value {
        fn text(value: &str) -> serde_json::Value {
            let prefix: String = value.chars().take(1024).collect();
            serde_json::json!({"truncated": prefix.len() < value.len(), "bytes": value.len(), "prefix": prefix})
        }
        serde_json::json!({
            "last_refresh_stage": self.refresh_stage,
            "list_limit": MAX_WALLPAPER_SLOTS,
            "identity_count": self.identities.len(),
            "identities": self.identities.iter().take(MAX_WALLPAPER_SLOTS).map(|item| serde_json::json!({
                "uri": text(&item.uri), "identity": text(&format!("{:?}", item.value.identity)),
                "age_ms": item.observed.elapsed().as_millis(),
            })).collect::<Vec<_>>(),
            "identity_pending_count": self.identity_pending.len(),
            "identity_pending": self.identity_pending.iter().take(MAX_WALLPAPER_SLOTS).map(|item| text(&item.0)).collect::<Vec<_>>(),
            "decode_pending_count": self.pending.len(),
            "decode_pending": self.pending.iter().take(MAX_WALLPAPER_SLOTS).map(|item| serde_json::json!({
                "request_key": text(&item.uri), "size": [item.size.w, item.size.h],
            })).collect::<Vec<_>>(),
            "card_pending_count": self.card_pending.len(),
            "card_cache_count": self.cards.len(),
            "card_pending": self.card_pending.iter().take(MAX_CARDS).map(|job| serde_json::json!({
                "request_key": text(&job.key.0), "output": [job.key.1.w, job.key.1.h],
                "rendered": [job.key.2, job.key.3], "crop_top": job.key.4,
            })).collect::<Vec<_>>(),
            "card_cache": self.cards.iter().take(MAX_CARDS).map(|card| serde_json::json!({
                "request_key": text(&card.key.0), "output": [card.key.1.w, card.key.1.h],
                "rendered": [card.key.2, card.key.3], "crop_top": card.key.4,
            })).collect::<Vec<_>>(),
            "decode_result_count": self.loaded.len(),
            "decode_results": self.loaded.iter().take(MAX_WALLPAPER_SLOTS).map(|item| serde_json::json!({
                "request_key": text(&item.uri), "size": item.size.map(|s| [s.w, s.h]),
                "pixel_bytes": item.pixels.as_ref().map(|pixels| pixels.len()),
                "buffer_available": item.buffer.is_some(),
            })).collect::<Vec<_>>(),
        })
    }

    /// Arbitrary configured paths can reside on slow network/FUSE mounts.
    /// Observe them only on bounded workers; the frame path uses snapshots.
    #[cfg(test)]
    fn poll_identity(&mut self, uri: &str) -> Option<Option<FileIdentity>> {
        self.poll_source(uri).map(|source| source.identity.clone())
    }

    fn poll_source(&mut self, uri: &str) -> Option<std::sync::Arc<SourceObservation>> {
        let mut index = 0;
        while index < self.identity_pending.len() {
            let result = match self.identity_pending[index].1.try_recv() {
                Ok(value) => Some(value),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some((std::sync::Arc::new(SourceObservation::default()), None))
                }
            };
            if let Some((value, watch)) = result {
                let (completed, _) = self.identity_pending.remove(index);
                self.identities.retain(|snapshot| snapshot.uri != completed);
                if self.identities.len() >= MAX_WALLPAPER_SLOTS {
                    self.identities.remove(0);
                }
                self.identities.push(IdentitySnapshot {
                    uri: completed,
                    value,
                    observed: std::time::Instant::now(),
                    watch,
                });
            } else {
                index += 1;
            }
        }
        let snapshot = self.identities.iter().find(|snapshot| snapshot.uri == uri);
        let value = snapshot.map(|snapshot| snapshot.value.clone());
        let due = snapshot.is_none_or(|snapshot| {
            snapshot.watch.as_ref().is_some_and(SourceWatch::pending)
                || (snapshot.timed() && snapshot.observed.elapsed() >= SAFETY_RECHECK)
        });
        if due
            && self.identity_pending.len() < MAX_WALLPAPER_SLOTS
            && !self
                .identity_pending
                .iter()
                .any(|(pending, _)| pending == uri)
        {
            let (send, result) = std::sync::mpsc::channel();
            let path = uri.to_owned();
            let completion = self.wake.completion();
            let wake = self.wake.clone();
            if std::thread::Builder::new()
                .name("tuna-wallpaper-identity".into())
                .spawn(move || {
                    let completion = completion;
                    // Drop the result sender before the completion wake, including unwind.
                    let result_sender = send;
                    // Watch first: a change while reading is reported.
                    let mut watch = WatchSet::new();
                    let observed = std::sync::Arc::new(SourceObservation::observe_watched(
                        &path,
                        &mut |path| watch.add(path),
                    ));
                    let (handle, waiter) = watch.split(wake);
                    let _ = result_sender.send((observed, handle));
                    drop(result_sender);
                    drop(completion);
                    // The same thread then waits on the watch.
                    if let Some(waiter) = waiter {
                        waiter.run();
                    }
                })
                .is_ok()
            {
                // This observation answers whatever the old watch reported.
                if let Some(watch) = snapshot.and_then(|snapshot| snapshot.watch.as_ref()) {
                    watch.take_changed();
                }
                self.identity_pending.push((uri.to_owned(), result));
            }
        }
        value
    }

    /// Start (or collect) the background decode of `uri` at `output`.
    fn poll_decode(
        &mut self,
        key: &str,
        paint: Paint,
        output: Size<i32, Logical>,
        settings: PictureSettings,
        geometry: Geometry,
    ) {
        let index = self
            .pending
            .iter()
            .position(|p| p.uri == key && p.size == output);
        let Some(index) = index else {
            // Keep running jobs counted until they finish; dropping old receivers
            // would allow rapid settings changes to spawn unbounded workers.
            self.pending.retain(|p| {
                !matches!(
                    p.result.try_recv(),
                    Ok(_) | Err(std::sync::mpsc::TryRecvError::Disconnected)
                )
            });
            if self.pending.len() >= MAX_WALLPAPER_SLOTS {
                return;
            }
            let (send, result) = std::sync::mpsc::channel();
            let epoch = paint.epoch.clone();
            let paint_record = paint.animation.as_ref().map(|(sample,references)| serde_json::json!({
                "sample_wall": sample.wall, "progress": sample.progress, "interval": sample.interval,
                "from": sample.from, "to": sample.to, "slide": sample.slide,
                "generation": epoch, "source_uri": paint.uri, "root_identity": paint.identity,
                "source_identities": references.iter().map(|(path,id)| serde_json::json!({"path":path.to_string_lossy(),"identity":id})).collect::<Vec<_>>(), "geometry": {"physical":geometry.physical,
                    "origin":geometry.origin,"desktop":geometry.desktop,"scale":geometry.scale()},
            }));
            let job = paint;
            let image_cache = self.image_cache.clone();
            let completion = self.wake.completion();
            let spawned = std::thread::Builder::new()
                .name("tuna-wallpaper".into())
                .spawn(move || {
                    let _completion = completion;
                    // Drop the result sender before the completion wake, including unwind.
                    let result_sender = send;
                    let started = std::time::Instant::now();
                    let pixels = if let Some((sample, references)) = job.animation {
                        load_animation_wallpaper(
                            &job.uri,
                            job.identity,
                            sample,
                            references,
                            settings,
                            geometry,
                            &image_cache,
                        )
                    } else {
                        load_static_wallpaper(
                            &job.uri,
                            settings,
                            geometry,
                            job.identity,
                            static_cache_root().as_deref(),
                        )
                    };
                    eprintln!(
                        "tuna-compositor: wallpaper {} for {}x{} in {} ms",
                        if pixels.is_some() {
                            "decoded"
                        } else {
                            "unreadable"
                        },
                        output.w,
                        output.h,
                        started.elapsed().as_millis()
                    );
                    let _ = result_sender.send(pixels);
                });
            if spawned.is_ok() {
                self.pending.push(Pending {
                    paint: paint_record,
                    epoch,
                    uri: key.to_owned(),
                    size: output,
                    result,
                });
            }
            return;
        };
        let pixels = match self.pending[index].result.try_recv() {
            Ok(pixels) => pixels,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        };
        let pending = self.pending.remove(index);
        if self.loaded.len() >= MAX_WALLPAPER_SLOTS {
            self.loaded.remove(0);
        }
        let pixels = pixels.map(std::sync::Arc::<[u8]>::from);
        let buffer = pixels.as_ref().map(|pixels| {
            MemoryRenderBuffer::from_slice(
                pixels,
                Fourcc::Argb8888,
                (output.w, output.h),
                1,
                Transform::Normal,
                opaque_region(pixels, (output.w, output.h)),
            )
        });
        self.loaded.push(Loaded {
            paint: pending.paint,
            epoch: pending.epoch,
            uri: key.to_owned(),
            size: Some(output),
            pixels,
            buffer,
            cards_prewarmed: false,
        });
    }

    /// GNOME's accent color as last published (the shell resolves
    /// `accent-color` to RGB), else GNOME's default blue.
    pub fn accent(&self) -> [f32; 3] {
        self.accent.unwrap_or(DEFAULT_ACCENT)
    }

    /// GNOME's `primary-color` as last published, for the clear under
    /// the picture (and instead of it when there is none).
    pub fn paint_state(&self) -> Option<&serde_json::Value> {
        self.paint_state.as_ref()
    }

    pub fn color(&self) -> Option<[f32; 3]> {
        self.color
    }

    /// Whether a picture swap crossfades (GNOME's 1000 ms ease-out-quad,
    /// a fade, so reduced motion keeps it) or happens at once. Turning
    /// animation off ends a running fade.
    pub fn set_policy(&mut self, policy: tuna_shell_control::motion::MotionPolicy) {
        self.policy = policy;
        if !policy.allows_fades() {
            for shown in &mut self.shown {
                shown.fading = None;
            }
            self.fades.active = false;
            self.fades.value = None;
        }
    }

    /// The animation time of the frame about to be drawn.
    pub fn set_time(&mut self, now: std::time::Duration) {
        self.now = now;
        // A fade ends on time even while nothing draws its output (the
        // overview covers it): left to the next draw, it would stay active
        // and keep waking the compositor.
        if self.fades.active {
            self.fades.active = retire_finished(&mut self.shown, now, self.policy.slowdown());
            if !self.fades.active {
                self.fades.value = None;
            }
        }
    }

    /// Crossfade counters for the compositor state document.
    pub fn fade_stats(&self) -> FadeStats {
        self.fades
    }

    /// Render elements stretching the current image over a `w` x `h`
    /// output, topmost first: while a new picture replaces the old one,
    /// the old one over it at its fading opacity. Empty when no usable
    /// image is loaded. The caller still clears first: the image covers
    /// the output exactly, but the clear stays the honest fallback
    /// underneath. Call once per output with that output's size; crops
    /// are cached per size.
    pub fn element(
        &mut self,
        renderer: &mut GlesRenderer,
        w: i32,
        h: i32,
        geometry: Geometry,
        at: &[(f64, f64)],
    ) -> Vec<MemoryRenderBufferRenderElement<GlesRenderer>> {
        let output = Size::<i32, Logical>::from((w, h));
        self.paint_state = None;
        let Some(uri) = self.refresh(output, geometry) else {
            if self.refresh_stage == Some("source-identity-pending") {
                // A new source is still being looked at: keep showing the
                // old picture, which the new one will fade in over.
                return self.hold(renderer, output, at);
            }
            // No picture to show at all: nothing to fade from later.
            self.forget_shown(output);
            return Vec::new();
        };
        self.poll_cards();
        if self.loaded.iter().any(|loaded| {
            loaded.uri == uri
                && loaded.size == Some(output)
                && !loaded.cards_prewarmed
                && loaded.pixels.is_some()
        }) {
            self.prewarm_cards(output, geometry, &uri);
            if let Some(loaded) = self
                .loaded
                .iter_mut()
                .find(|loaded| loaded.uri == uri && loaded.size == Some(output))
            {
                loaded.cards_prewarmed = true;
            }
        }
        let (current, paint) = match self
            .loaded
            .iter()
            .find(|loaded| loaded.uri == uri && loaded.size == Some(output))
        {
            Some(loaded) => match loaded.buffer.clone() {
                Some(buffer) => (Some(buffer), loaded.paint.clone()),
                // Unreadable: the clear shows, as before any picture.
                None => {
                    self.forget_shown(output);
                    return Vec::new();
                }
            },
            None => (None, None),
        };
        let now = self.now;
        let still = !self.policy.allows_fades();
        if present(
            &mut self.shown,
            output,
            &self.picture,
            &uri,
            current,
            now,
            still,
        ) {
            self.fades.started += 1;
        }
        let Some(shown) = self.shown.iter_mut().find(|s| s.size == output) else {
            return Vec::new();
        };
        // What is painted is the new picture once it is on screen.
        if shown.key == uri {
            self.paint_state = paint;
        }
        let fading = fading_at(shown, now, self.policy.slowdown());
        let buffer = shown.buffer.clone();
        self.fades.active = self.shown.iter().any(|s| s.fading.is_some());
        let mut elements = Vec::with_capacity(2 * at.len());
        self.fades.value = fading.as_ref().map(|(_, alpha)| *alpha);
        if fading.is_some() {
            self.fades.animated_frames += 1;
        }
        // One copy per workspace in view (`workspace_slide`).
        for &at in at {
            let at = Point::<f64, Physical>::from(at);
            if let Some((old, alpha)) = &fading {
                elements.extend(
                    MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        at,
                        old,
                        Some(*alpha),
                        None,
                        Some(output),
                        Kind::Unspecified,
                    )
                    .ok(),
                );
            }
            elements.extend(
                MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    at,
                    &buffer,
                    None,
                    None,
                    Some(output),
                    Kind::Unspecified,
                )
                .ok(),
            );
        }
        elements
    }

    /// `output` shows no picture any more. A fade running on it ends here:
    /// left active, it would keep the compositor drawing for good.
    fn forget_shown(&mut self, output: Size<i32, Logical>) {
        self.shown.retain(|shown| shown.size != output);
        self.fades.active = self.shown.iter().any(|s| s.fading.is_some());
        if !self.fades.active {
            self.fades.value = None;
        }
    }

    /// The picture `output` already shows, unchanged, at each of `at`.
    fn hold(
        &mut self,
        renderer: &mut GlesRenderer,
        output: Size<i32, Logical>,
        at: &[(f64, f64)],
    ) -> Vec<MemoryRenderBufferRenderElement<GlesRenderer>> {
        let Some(shown) = self.shown.iter().find(|s| s.size == output) else {
            return Vec::new();
        };
        at.iter()
            .filter_map(|&at| {
                MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    Point::<f64, Physical>::from(at),
                    &shown.buffer,
                    None,
                    None,
                    Some(output),
                    Kind::Unspecified,
                )
                .ok()
            })
            .collect()
    }

    /// GNOME's lock-screen background over a `w` x `h` output: the
    /// wallpaper blurred and dimmed (`tuna_wallpaper::LOCK_*`), cached
    /// per URI and size. `None` while the picture is still decoding or
    /// when there is none (the caller clears to the dimmed
    /// primary-color).
    ///
    /// `blur` is Blur my Shell's lockscreen look instead (`SetLockBlur`):
    /// sigma in logical pixels and brightness.
    ///
    /// `lift` raises it by that many physical pixels and `alpha` fades
    /// it: the lock curtain's slide (or, under reduced motion, fade).
    pub fn lock_element(
        &mut self,
        renderer: &mut GlesRenderer,
        (w, h): (i32, i32),
        geometry: Geometry,
        blur: Option<(f32, f32)>,
        lift: i32,
        alpha: f32,
    ) -> Option<MemoryRenderBufferRenderElement<GlesRenderer>> {
        let output = Size::<i32, Logical>::from((w, h));
        let uri = self.refresh_picture(output, true, geometry)?;
        self.blurred_element(
            renderer,
            output,
            uri,
            lock_look(
                blur.map(|(sigma, brightness)| (sigma * geometry.scale() as f32, brightness)),
                self.lock_effects,
            ),
            lift,
            alpha,
        )
    }

    /// Blur my Shell's overview backdrop over a `w` x `h` output: the
    /// desktop's wallpaper blurred with a gaussian of `sigma` physical
    /// pixels and multiplied by `brightness`, at `alpha` (the overview's
    /// progress), cached per URI, size and look like the lock's. `None`
    /// while it is being blurred, or without a picture: the overview's
    /// flat grey shows meanwhile.
    pub fn overview_element(
        &mut self,
        renderer: &mut GlesRenderer,
        (w, h): (i32, i32),
        geometry: Geometry,
        sigma: f32,
        brightness: f32,
        alpha: f32,
    ) -> Option<MemoryRenderBufferRenderElement<GlesRenderer>> {
        let output = Size::<i32, Logical>::from((w, h));
        let uri = self.refresh_picture(output, false, geometry)?;
        let key = format!(
            "overview:{}:{}",
            sigma.to_bits(),
            brightness.clamp(0.0, 1.0).to_bits()
        );
        self.blurred_element(
            renderer,
            output,
            uri,
            Blur {
                sigma,
                brightness: brightness.clamp(0.0, 1.0),
                effects: LockEffects::NEUTRAL,
                key: Some(key),
            },
            0,
            alpha,
        )
    }

    /// The static blur's looks on the output called `output`, of `w` x `h`
    /// pixels, now that [`element`](Self::element) drew it: copies of other
    /// pictures and looks go. The copies are of the picture on screen, so
    /// one still showing while its successor decodes keeps its own.
    pub(crate) fn keep_stills(&mut self, output: &str, (w, h): (i32, i32), looks: &[StillLook]) {
        let size = Size::<i32, Logical>::from((w, h));
        let picture = self
            .shown
            .iter()
            .find(|shown| shown.size == size)
            .map_or("", |shown| shown.key.as_str());
        self.stills.keep(output, picture, size, looks);
    }

    /// Drop the static blur's copies for outputs that are not `there`.
    #[cfg(feature = "drm")]
    pub(crate) fn keep_still_outputs(&mut self, there: impl Fn(&str) -> bool) {
        self.stills.keep_outputs(there);
    }

    /// The picture a `w` x `h` output shows, over all of it at `alpha` and
    /// blurred with `look` on a worker, and the copy's serial number.
    /// `None` without a picture, and until the copy is ready: the static
    /// blur is drawn live then. After [`keep_stills`](Self::keep_stills).
    pub(crate) fn still_element(
        &mut self,
        renderer: &mut GlesRenderer,
        (w, h): (i32, i32),
        look: StillLook,
        alpha: f32,
    ) -> Option<(MemoryRenderBufferRenderElement<GlesRenderer>, usize)> {
        let size = Size::<i32, Logical>::from((w, h));
        let shown = self.shown.iter().find(|shown| shown.size == size)?;
        let loaded = &self.loaded;
        let full = || {
            loaded
                .iter()
                .find(|l| l.uri == shown.key && l.size == Some(size))
                .and_then(|l| l.pixels.clone())
        };
        let (buffer, serial) = self.stills.get(
            &shown.key,
            size,
            look,
            full,
            &self.wake,
            move |full, size| {
                tuna_wallpaper::blur_dim_argb(
                    &full,
                    size.w as u32,
                    size.h as u32,
                    look.sigma,
                    look.brightness,
                )
            },
        )?;
        let element = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::<f64, Physical>::from((0.0, 0.0)),
            buffer,
            (alpha < 1.0).then_some(alpha),
            None,
            Some(size),
            Kind::Unspecified,
        )
        .ok()?;
        Some((element, serial))
    }

    /// `uri`'s picture over `output`, blurred and dimmed as `blur` says
    /// on a worker ([`LockBlurs`]), cached; `None` until it is ready.
    fn blurred_element(
        &mut self,
        renderer: &mut GlesRenderer,
        output: Size<i32, Logical>,
        uri: String,
        blur: Blur,
        lift: i32,
        alpha: f32,
    ) -> Option<MemoryRenderBufferRenderElement<GlesRenderer>> {
        let (w, h) = (output.w, output.h);
        // The lock's copies keep the bare URI; other looks add theirs.
        let cached = match &blur.key {
            Some(key) => format!("{uri}\n{key}"),
            None => uri.clone(),
        };
        if !self
            .locked
            .iter()
            .any(|(u, s, _)| *u == cached && *s == output)
        {
            let full = self
                .loaded
                .iter()
                .find(|l| l.uri == uri && l.size == Some(output))
                .and_then(|l| l.pixels.clone());
            let Blur {
                sigma,
                brightness,
                effects,
                ..
            } = blur;
            let pixels =
                self.lock_blurs
                    .poll(&cached, output, full, &self.wake, move |full, size| {
                        let mut pixels = tuna_wallpaper::blur_dim_argb(
                            &full,
                            size.w as u32,
                            size.h as u32,
                            sigma,
                            brightness,
                        )?;
                        draw_lock_effects(&mut pixels, size.w as usize, effects);
                        Some(pixels)
                    })?;
            if self.locked.len() >= MAX_CARDS {
                self.locked.remove(0);
            }
            self.locked.push((
                cached.clone(),
                output,
                MemoryRenderBuffer::from_slice(
                    &pixels,
                    Fourcc::Argb8888,
                    (w, h),
                    1,
                    Transform::Normal,
                    opaque_region(&pixels, (w, h)),
                ),
            ));
        }
        let (_, size, buffer) = self
            .locked
            .iter()
            .find(|(u, s, _)| *u == cached && *s == output)?;
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::<f64, Physical>::from((0.0, -f64::from(lift))),
            buffer,
            (alpha < 1.0).then_some(alpha),
            None,
            Some(*size),
            Kind::Unspecified,
        )
        .ok()
    }

    /// Read the drop file if it may have changed and start or collect the
    /// decode for `output`; the current URI when there is a picture to
    /// show.
    fn refresh(&mut self, output: Size<i32, Logical>, geometry: Geometry) -> Option<String> {
        self.refresh_picture(output, false, geometry)
    }

    fn refresh_picture(
        &mut self,
        output: Size<i32, Logical>,
        lock: bool,
        geometry: Geometry,
    ) -> Option<String> {
        self.refresh_stage = Some("output-area");
        let area = output.w.max(0) as u64 * output.h.max(0) as u64;
        if area == 0 || area > MAX_WALLPAPER_AREA {
            return None;
        }
        self.current_uris.clear();
        self.refresh_stage = Some("drop-open");
        let read = || crate::runtime_signal::read_bounded(&wallpaper_drop_path(), 16 * 1024).ok();
        // The text leaves the cache for the parse and returns after it.
        let (text, watched) = match std::mem::take(&mut self.drop_file) {
            DropFile::Unwatched => (read(), false),
            DropFile::Stale => (read(), true),
            DropFile::Read(text) => (text, true),
        };
        let key = text
            .as_deref()
            .and_then(|text| self.refresh_from_drop(text, output, lock, geometry));
        if watched {
            self.drop_file = DropFile::Read(text);
        }
        key
    }

    /// [`refresh_picture`](Self::refresh_picture) for the drop file's `text`.
    fn refresh_from_drop(
        &mut self,
        text: &str,
        output: Size<i32, Logical>,
        lock: bool,
        geometry: Geometry,
    ) -> Option<String> {
        self.refresh_stage = Some("drop-parse-metadata");
        let mut lines = text.lines();
        let mut uri = lines.next().unwrap_or_default().trim().to_owned();
        self.color = lines.next().and_then(parse_color);
        self.accent = lines.next().and_then(parse_color);
        let lock_uri = lines.next().unwrap_or_default().trim();
        let settings = if let Some(line) = lines.next() {
            // Present but malformed/version-mismatched metadata is an error,
            // never an apparent successful legacy zoom rendering.
            let metadata: BackgroundMetadata = serde_json::from_str(line).ok()?;
            if metadata.version != 1 || lines.next().is_some() {
                return None;
            }
            if lock {
                metadata.lock
            } else {
                metadata.desktop
            }
        } else {
            let primary = self
                .color
                .map(|rgb| rgb.map(|v| (v * 255.0).round() as u8))
                .unwrap_or([2, 60, 136]);
            PictureSettings {
                primary,
                ..PictureSettings::default()
            }
        };
        if lock && !lock_uri.is_empty() {
            uri = lock_uri.to_owned();
        }
        self.current_uris = vec![uri.clone()];
        let (identity, epoch, animation) = if settings.placement == tuna_background::Placement::None
        {
            // GNOME NONE has no source file. In particular, an ignored lock
            // URI must not schedule a network/FUSE identity task or delay its
            // pure color/gradient. Empty URI also makes every downstream cache
            // and render worker independent of the unused file.
            uri.clear();
            self.current_uris.clear();
            (None, None, None)
        } else {
            self.refresh_stage = Some("source-identity-pending");
            let observation = self.poll_source(&uri)?;
            self.refresh_stage = Some("source-observed");
            let identity = observation.identity.clone();
            let epoch = observation.timeline.as_ref().map(|_| {
                format!(
                    "{uri}\n{settings:?}\n{geometry:?}\n{}",
                    observation.generation
                )
            });
            let animation = if observation.xml
                && settings.placement != tuna_background::Placement::None
            {
                let timeline = observation.timeline.as_ref()?;
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_secs_f64();
                let sample_key = format!(
                    "{uri}\n{identity:?}\n{geometry:?}\n{}",
                    observation.generation
                );
                let index = self
                    .animation_samples
                    .iter()
                    .position(|s| s.key == sample_key);
                let previous = index.map(|i| &self.animation_samples[i]);
                let due = previous.is_none_or(|old| {
                    sample_due(
                        old.sampled_wall,
                        old.sampled_mono.elapsed().as_secs_f64(),
                        old.sample.interval,
                        now,
                    )
                });
                if due {
                    let logical = [
                        (f64::from(geometry.physical[0]) / geometry.scale()).round() as i32,
                        (f64::from(geometry.physical[1]) / geometry.scale()).round() as i32,
                    ];
                    let mut sample = timeline.sample(now, logical)?;
                    if sample.to.is_none() {
                        sample.progress = 0.0;
                    }
                    if let Some(index) = index {
                        self.animation_samples.remove(index);
                    }
                    if self.animation_samples.len() >= MAX_WALLPAPER_SLOTS {
                        self.animation_samples.remove(0);
                    }
                    self.animation_samples.push(AnimationSample {
                        key: sample_key.clone(),
                        sampled_wall: now,
                        sampled_mono: std::time::Instant::now(),
                        sample,
                    });
                }
                let sample = self
                    .animation_samples
                    .iter()
                    .find(|s| s.key == sample_key)?
                    .sample
                    .clone();
                let references = observation
                    .references
                    .iter()
                    .filter(|&(path, _)| *path == sample.from || sample.to.as_ref() == Some(path))
                    .cloned()
                    .collect::<Vec<_>>();
                Some((sample, references))
            } else {
                None
            };
            (identity, epoch, animation)
        };
        // XML epoch, selected keyframe identities and actual sampled progress
        // participate in the cache key. Old results cannot satisfy a new key.
        let key =
            format!("{uri}\n{settings:?}\n{geometry:?}\n{identity:?}\n{epoch:?}\n{animation:?}");
        if !lock {
            // An animated background's steps share one picture.
            self.picture = format!("{uri}\n{settings:?}\n{identity:?}");
        }

        if !self
            .loaded
            .iter()
            .any(|loaded| loaded.uri == key && loaded.size == Some(output))
        {
            self.poll_decode(
                &key,
                Paint {
                    epoch: epoch.clone(),
                    uri,
                    identity,
                    animation,
                },
                output,
                settings,
                geometry,
            );
        }
        if epoch.is_some()
            && !self
                .loaded
                .iter()
                .any(|loaded| loaded.uri == key && loaded.buffer.is_some())
        {
            // Retain a completed frame only within the exact same XML/settings/
            // geometry/source epoch while its next transition step is pending.
            // Source or calendar changes never reuse obsolete epoch pixels.
            if let Some(previous) = self.loaded.iter().rev().find(|loaded| {
                loaded.epoch == epoch
                    && loaded.buffer.is_some()
                    && loaded.paint.as_ref().is_some_and(|record| {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|t| t.as_secs_f64())
                            .unwrap_or(f64::INFINITY);
                        let age = now - record["sample_wall"].as_f64().unwrap_or(f64::NEG_INFINITY);
                        age >= 0.0 && age <= record["interval"].as_f64().unwrap_or(0.0) + 0.5
                    })
            }) {
                return Some(previous.uri.clone());
            }
        }
        self.refresh_stage = Some("request-accepted");
        Some(key)
    }

    /// GNOME's overview workspace card (`.workspace-background`): the
    /// desktop below the top bar (`work_top` pixels down an `output`-sized
    /// screen) scaled into `card`, corners rounded to 30px and a
    /// `0 4px 16px 4px` shadow at 20%, both scaled with the card as GNOME
    /// scales them. Without a picture it shows `primary-color`.
    ///
    /// The card is rendered on a bounded worker at its `settled` size only and
    /// drawn scaled to `card`: overview transition frames resize the card
    /// every frame, and re-rendering it per size cost a full crop, resize
    /// and shadow blur on the compositor thread each frame while evicting
    /// the settled cards from the cache. A frame that scales draws the
    /// largest render the cache holds of the picture ([`largest_render`]).
    #[allow(clippy::too_many_arguments)]
    pub fn card_element(
        &mut self,
        renderer: &mut GlesRenderer,
        output: Size<i32, Logical>,
        work_top: i32,
        card: Rectangle<i32, Physical>,
        settled: Size<i32, Physical>,
        alpha: f32,
        style: CardStyle,
        geometry: Geometry,
    ) -> Vec<BackdropElement> {
        if card.size.w <= 0 || card.size.h <= 0 {
            return Vec::new();
        }
        let rendered = if settled.w > 0 && settled.h > 0 {
            settled
        } else {
            card.size
        };
        let uri = self.refresh(output, geometry).unwrap_or_default();
        let Some(key) = self.request_card(&uri, output, work_top, rendered) else {
            return Vec::new();
        };
        let index = if card.size == rendered {
            self.cards.iter().position(|c| c.key == key)
        } else {
            largest_render(&self.cards, &key)
        };
        let Some(index) = index else {
            return Vec::new();
        };
        let index = touch(&mut self.cards, index);
        let program = crate::overview_card::program(renderer);
        self.card_clipped = program.is_some();
        let Some(program) = program else {
            // No shader: the baked card, its corner and shadow scaled
            // with it.
            return self.cards[index]
                .element(renderer, card, alpha)
                .map(BackdropElement::from)
                .into_iter()
                .collect();
        };
        let clip = Clip {
            program,
            radius: style.radius as f32,
            alpha,
        };
        let Some(picture) = self.cards[index].picture(renderer, card, clip) else {
            return Vec::new();
        };
        let scale = f64::from_bits(geometry.scale_bits);
        let shadow = ShadowBuffer::at(&mut self.card_shadows, scale);
        std::iter::once(picture)
            .chain(shadow.elements(renderer, card, style.factor, alpha))
            .collect()
    }

    /// Whether cards are drawn with a live clip radius and shadow.
    pub(crate) fn clips_cards(&self) -> bool {
        self.card_clipped
    }

    /// Prepare the common two-workspace picker during desktop painting, before
    /// the first overview keypress. Layout changes use the same async path on
    /// demand. Use logical geometry first so fractional-scale rounding matches
    /// the real overview; the card crop itself is in physical pixels.
    fn prewarm_cards(&mut self, output: Size<i32, Logical>, geometry: Geometry, uri: &str) {
        let scale = f64::from_bits(geometry.scale_bits);
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        let top = (f64::from(crate::windows::WORK_AREA_TOP) * scale).round() as i32;
        // Blurred here, once a scale, not on the first overview frame.
        ShadowBuffer::at(&mut self.card_shadows, scale);
        for rendered in picker_card_sizes(output, scale) {
            self.request_card(uri, output, top, rendered);
        }
    }

    /// Collect completed preparation even while the overview is closed, so the
    /// worker pixels do not sit in channels until the first keypress and the
    /// diagnostics distinguish prepared cache entries from unfinished work.
    fn poll_cards(&mut self) {
        let mut index = 0;
        while index < self.card_pending.len() {
            let result = match self.card_pending[index].result.try_recv() {
                Ok(card) => Some(card),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(None),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                let pending = self.card_pending.remove(index);
                if let Some(card) = result {
                    cache_card(&mut self.cards, CardCache::new(pending.key, &card));
                }
            } else {
                index += 1;
            }
        }
    }

    /// Poll only in-memory results on the compositor thread. Cropping, scaling,
    /// rounding and the shadow blur run on at most MAX_CARDS bounded workers.
    /// A cache miss never blocks input dispatch or renders a stale wallpaper.
    fn request_card(
        &mut self,
        uri: &str,
        output: Size<i32, Logical>,
        work_top: i32,
        rendered: Size<i32, Physical>,
    ) -> Option<CardKey> {
        if output.w <= 0
            || output.h <= 0
            || rendered.w <= 0
            || rendered.h <= 0
            || rendered.w as u64 * rendered.h as u64 > MAX_WALLPAPER_AREA
        {
            return None;
        }
        // The shadow extends with width/output scale. Area of the content
        // alone does not bound an extremely wide card's shadow allocation.
        let margin = (24.0 * f64::from(rendered.w) / f64::from(output.w)).ceil() as u64 + 2;
        let outer = (rendered.w as u64 + 2 * margin).checked_mul(rendered.h as u64 + 2 * margin);
        if outer.is_none_or(|area| area > MAX_WALLPAPER_AREA) {
            return None;
        }
        let color = self.color.map(|rgb| rgb.map(|v| (v * 255.0).round() as u8));
        let top = work_top.clamp(0, output.h - 1);
        // Crop origin is part of the image, even when output/card size stays fixed.
        let key = (uri.to_owned(), output, rendered.w, rendered.h, top, color);
        self.poll_cards();
        if let Some(index) = self.cards.iter().position(|card| card.key == key) {
            touch(&mut self.cards, index);
            return Some(key);
        }
        if self.card_pending.iter().any(|card| card.key == key)
            || self.card_pending.len() >= MAX_CARDS
        {
            return Some(key);
        }
        let full = self
            .loaded
            .iter()
            .find(|loaded| loaded.uri == uri && loaded.size == Some(output))
            .and_then(|loaded| loaded.pixels.clone());
        if !uri.is_empty() && full.is_none() {
            return None;
        }
        let (send, result) = std::sync::mpsc::channel();
        let completion = self.wake.completion();
        if std::thread::Builder::new()
            .name("tuna-wallpaper-card".into())
            .spawn(move || {
                let _completion = completion;
                // Drop the result sender before the completion wake, including unwind.
                let result_sender = send;
                let scale = rendered.w as f32 / output.w as f32;
                let card = tuna_wallpaper::card(
                    full.as_deref()
                        .map(|p| (p, output.w as u32, output.h as u32)),
                    (0, top as u32, output.w as u32, (output.h - top) as u32),
                    color.unwrap_or([0x14, 0x17, 0x1c]),
                    rendered.w as u32,
                    rendered.h as u32,
                    30.0 * scale,
                    tuna_wallpaper::Shadow {
                        corner: 0.0,
                        dy: 4.0 * scale,
                        blur: 16.0 * scale,
                        spread: 4.0 * scale,
                        alpha: 0.2,
                    },
                );
                let _ = result_sender.send(card);
            })
            .is_ok()
        {
            self.card_pending.push(PendingCard {
                key: key.clone(),
                result,
            });
        }
        Some(key)
    }
}

/// Sizes to prepare without needing a renderer or spawning a worker.
fn picker_card_sizes(output: Size<i32, Logical>, scale: f64) -> Vec<Size<i32, Physical>> {
    let logical = Rectangle::from_size(
        (
            (f64::from(output.w) / scale).round() as i32,
            (f64::from(output.h) / scale).round() as i32,
        )
            .into(),
    );
    let layout = crate::overview::layout(logical, crate::windows::WORK_AREA_TOP, &[0, 1], 0, &[]);
    let mut sizes = Vec::new();
    for card in layout.cards {
        let rendered = (
            (f64::from(card.settled.w) * scale).round() as i32,
            (f64::from(card.settled.h) * scale).round() as i32,
        )
            .into();
        sizes.push(rendered);
        // At rest runtime derives the size from both rounded physical edges.
        // This can differ from rounding width/height at fractional scale.
        let width = ((card.rect.loc.x + card.rect.size.w) as f64 * scale).round()
            - (card.rect.loc.x as f64 * scale).round();
        let height = ((card.rect.loc.y + card.rect.size.h) as f64 * scale).round()
            - (card.rect.loc.y as f64 * scale).round();
        let at_rest = (width as i32, height as i32).into();
        if at_rest != rendered {
            sizes.push(at_rest);
        }
    }
    sizes
}

/// Where a card rendered at `rendered` (plus `margin` shadow pixels on
/// each side) draws so that its rounded content exactly covers `card`,
/// and the scaled size of the whole buffer. At the rendered size the
/// buffer draws unscaled (`None`), pixel for pixel.
fn card_placement(
    card: Rectangle<i32, Physical>,
    rendered: Size<i32, Physical>,
    margin: i32,
) -> (Point<f64, Physical>, Option<Size<i32, Logical>>) {
    if card.size == rendered {
        let at = (
            f64::from(card.loc.x - margin),
            f64::from(card.loc.y - margin),
        );
        return (at.into(), None);
    }
    let kx = f64::from(card.size.w) / f64::from(rendered.w.max(1));
    let ky = f64::from(card.size.h) / f64::from(rendered.h.max(1));
    let m = f64::from(margin);
    let at = (
        f64::from(card.loc.x) - m * kx,
        f64::from(card.loc.y) - m * ky,
    );
    let size = (
        (f64::from(rendered.w + 2 * margin) * kx).round() as i32,
        (f64::from(rendered.h + 2 * margin) * ky).round() as i32,
    );
    (at.into(), Some(size.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
struct FileMetadata {
    dev: u64,
    ino: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
impl FileMetadata {
    fn from_metadata(m: &std::fs::Metadata) -> Option<Self> {
        if !m.is_file() || m.len() > MAX_SOURCE_BYTES {
            return None;
        }
        Some(Self {
            dev: m.dev(),
            ino: m.ino(),
            bytes: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileIdentity {
    path: PathBuf,
    metadata: FileMetadata,
    sha256: [u8; 32],
}
impl serde::Serialize for FileIdentity {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;

        let mut receipt = serializer.serialize_struct("FileIdentity", 3)?;
        // A native non-UTF8 path stays unrepresentable, never a lossy alias.
        // Such a receipt cannot qualify the UTF8 public proof fixtures.
        receipt.serialize_field("path", &self.path.to_str())?;
        receipt.serialize_field("metadata", &self.metadata)?;
        receipt.serialize_field("sha256", &self.sha256)?;
        receipt.end()
    }
}
impl FileIdentity {
    fn for_uri(uri: &str) -> Option<Self> {
        Self::for_path(&wallpaper_uri_to_path(uri)?)
    }
    fn for_path(path: &std::path::Path) -> Option<Self> {
        let path = path.canonicalize().ok()?;
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .ok()?;
        let metadata = FileMetadata::from_metadata(&file.metadata().ok()?)?;
        // Equal-size in-place writes can share even nanosecond mtime/ctime.
        // Hash on the bounded source worker, without retaining another image.
        let mut hash = Sha256::new();
        let mut buffer = [0; 16384];
        let mut reader = file.by_ref().take(metadata.bytes + 1);
        let mut bytes = 0;
        loop {
            let count = reader.read(&mut buffer).ok()?;
            if count == 0 {
                break;
            }
            bytes += count as u64;
            hash.update(&buffer[..count]);
        }
        if bytes != metadata.bytes
            || FileMetadata::from_metadata(&file.metadata().ok()?) != Some(metadata)
            || FileMetadata::from_metadata(&std::fs::metadata(&path).ok()?) != Some(metadata)
        {
            return None;
        }
        Some(Self {
            path,
            metadata,
            sha256: hash.finalize().into(),
        })
    }
}
/// This entire observer executes on a bounded worker, including timezone
/// calendar conversion and every referenced image's arbitrary-path metadata.
impl SourceObservation {
    #[cfg(test)]
    fn observe(uri: &str) -> Self {
        Self::observe_watched(uri, &mut |_| {})
    }

    /// Observe `uri`, handing `watch` every path before it is read: a
    /// change after that is reported by the watch, never lost (#503).
    fn observe_watched(uri: &str, watch: &mut dyn FnMut(&std::path::Path)) -> Self {
        if let Some(path) = wallpaper_uri_to_path(uri) {
            watch(&path);
        }
        let identity = FileIdentity::for_uri(uri);
        let mut observed = Self {
            identity: identity.clone(),
            ..Self::default()
        };
        let Some(identity) = identity else {
            return observed;
        };
        // GNOME slideshow descriptors use XML. Sniff their bounded content too,
        // rather than treating an XML descriptor as an undecodable static image.
        let Ok(mut file) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&identity.path)
        else {
            return observed;
        };
        let mut prefix = [0; 256];
        let count = file.read(&mut prefix).unwrap_or_default();
        observed.xml = identity.path.extension().is_some_and(|e| e == "xml");
        let markup = prefix[..count]
            .iter()
            .copied()
            .find(|v| !v.is_ascii_whitespace())
            == Some(b'<');
        if !observed.xml && !markup {
            return observed;
        }
        let Some(bytes) = read_identity(&identity, MAX_XML_BYTES as u64) else {
            return observed;
        };
        // SVG is an image XML vocabulary, not a GNOME slideshow. A successful
        // <background> parser is required before a non-.xml file becomes one.
        let timeline = Timeline::parse(&bytes);
        if timeline.is_some() {
            observed.xml = true;
        }
        let Some(timeline) = timeline else {
            return observed;
        };
        for path in timeline
            .slides
            .iter()
            .flat_map(|s| s.from.iter().chain(s.to.iter()))
            .map(|v| &v.path)
        {
            if !observed.references.iter().any(|(p, _)| p == path) {
                if observed.references.len() >= 128 {
                    return observed;
                }
                watch(path);
                observed
                    .references
                    .push((path.clone(), FileIdentity::for_path(path)));
            }
        }
        if FileIdentity::for_uri(uri) == observed.identity {
            observed.generation = format!(
                "{:?}\n{}\n{:?}",
                observed.identity,
                timeline.start.to_bits(),
                observed.references
            );
            observed.timeline = Some(timeline);
        }
        observed
    }
}
fn read_identity(expected: &FileIdentity, limit: u64) -> Option<Vec<u8>> {
    if expected.metadata.bytes > limit {
        return None;
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&expected.path)
        .ok()?;
    if FileMetadata::from_metadata(&file.metadata().ok()?) != Some(expected.metadata) {
        return None;
    }
    let mut bytes = Vec::with_capacity(expected.metadata.bytes as usize + 1);
    file.by_ref()
        .take(expected.metadata.bytes + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 == expected.metadata.bytes
        && FileMetadata::from_metadata(&file.metadata().ok()?) == Some(expected.metadata)
        && <[u8; 32]>::from(Sha256::digest(&bytes)) == expected.sha256)
        .then_some(bytes)
}
enum Keyframe {
    Placed(std::sync::Arc<tuna_wallpaper::background::PlacedImage>),
    Unreadable,
    TooLargeToCache,
}

fn load_animation_wallpaper(
    uri: &str,
    identity: Option<FileIdentity>,
    sample: Sample,
    references: Vec<(PathBuf, Option<FileIdentity>)>,
    settings: PictureSettings,
    geometry: Geometry,
    caches: &BackgroundCaches,
) -> Option<Vec<u8>> {
    let unchanged = || {
        FileIdentity::for_uri(uri) == identity
            && references
                .iter()
                .all(|(path, id)| FileIdentity::for_path(path) == *id)
    };
    let decode =
        |path: &PathBuf| -> Option<(std::sync::Arc<tuna_wallpaper::background::Picture>, bool)> {
            let identity = references.iter().find(|(p, _)| p == path)?.1.as_ref()?;
            if let Some(found) = caches
                .images
                .lock()
                .ok()?
                .iter()
                .find(|(key, _)| key == identity)
                .map(|(_, image)| image.clone())
            {
                return Some((found, false));
            }
            let bytes = read_identity(identity, MAX_SOURCE_BYTES)?;
            let raster = tuna_wallpaper::is_raster(&bytes);
            let image = std::sync::Arc::new(tuna_wallpaper::decode_picture(&bytes)?);
            let mut slots = caches.images.lock().ok()?;
            let mut bytes = slots
                .iter()
                .map(|(_, image)| image.pixels.as_raw().len())
                .sum::<usize>();
            if image.pixels.as_raw().len() <= 64 * 1024 * 1024 {
                while !slots.is_empty()
                    && (slots.len() >= MAX_WALLPAPER_SLOTS
                        || bytes + image.pixels.as_raw().len() > 64 * 1024 * 1024)
                {
                    bytes -= slots.remove(0).1.pixels.as_raw().len();
                }
                slots.push((identity.clone(), image.clone()));
            }
            Some((image, raster))
        };
    let progress = if sample.to.is_some() {
        sample.progress
    } else {
        0.0
    };
    let keyframe = |path: &PathBuf| -> Keyframe {
        let Some(source) = references
            .iter()
            .find(|(p, _)| p == path)
            .and_then(|(_, id)| id.clone())
        else {
            return Keyframe::Unreadable;
        };
        let key = (source, settings.placement, geometry);
        if let Some(found) = caches.placed.lock().ok().and_then(|slots| {
            slots
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, image)| image.clone())
        }) {
            return Keyframe::Placed(found);
        }
        let stored = caches
            .persistent_root
            .as_deref()
            .map(|root| crate::placed_cache::path(root, &key.0, settings.placement, geometry));
        let mut raster = false;
        let decodable = std::cell::Cell::new(true);
        let image = stored
            .as_deref()
            .and_then(|file| crate::placed_cache::load(file, geometry))
            .or_else(|| {
                let Some((picture, was_raster)) = decode(path) else {
                    decodable.set(false);
                    eprintln!(
                        "tuna-compositor: wallpaper picture {} unreadable; showing the background colour",
                        path.display()
                    );
                    return None;
                };
                raster = was_raster;
                tuna_wallpaper::background::place(&picture, settings.placement, geometry)
            });
        let Some(image) = image else {
            return if decodable.get() {
                Keyframe::TooLargeToCache
            } else {
                Keyframe::Unreadable
            };
        };
        if let Some(file) = stored.filter(|_| raster) {
            crate::placed_cache::store(&file, &image);
        }
        let image = std::sync::Arc::new(image);
        if let Ok(mut slots) = caches.placed.lock() {
            let mut bytes = slots.iter().map(|(_, image)| image.bytes()).sum::<usize>();
            while !slots.is_empty()
                && (bytes + image.bytes() > 64 * 1024 * 1024 || slots.len() >= MAX_WALLPAPER_SLOTS)
            {
                bytes -= slots.remove(0).1.bytes();
            }
            slots.push((key, image.clone()));
        }
        Keyframe::Placed(image)
    };
    let from = keyframe(&sample.from);
    let to = sample.to.as_ref().map(keyframe);
    let ready = |frame: &Keyframe| match frame {
        Keyframe::Placed(image) => Some(Some(image.clone())),
        Keyframe::Unreadable => Some(None),
        Keyframe::TooLargeToCache => None,
    };
    let pixels = if let (Some(placed_from), Some(placed_to)) =
        (ready(&from), to.as_ref().map_or(Some(None), ready))
    {
        tuna_wallpaper::background::render_placed_blend(
            placed_from.as_deref(),
            placed_to.as_deref(),
            progress,
            settings,
            geometry,
        )
    } else {
        // An output larger than the placement-cache byte budget still renders
        // faithfully on its bounded worker, without keeping large float planes.
        let picture = |path: Option<&PathBuf>| path.and_then(decode).map(|(picture, _)| picture);
        tuna_wallpaper::background::render_blend(
            picture(Some(&sample.from)).as_deref(),
            picture(sample.to.as_ref()).as_deref(),
            progress,
            settings,
            geometry,
        )
    }?;
    unchanged().then_some(pixels)
}

/// `cache_root` holds rendered raster decodes across sessions (`None`: no
/// persistent cache).
fn load_static_wallpaper(
    uri: &str,
    settings: PictureSettings,
    geometry: Geometry,
    expected: Option<FileIdentity>,
    cache_root: Option<&std::path::Path>,
) -> Option<Vec<u8>> {
    if !geometry.valid() {
        return None;
    }
    if settings.placement == tuna_background::Placement::None {
        // This request is a pure color/gradient, including for the lock screen.
        // Do not observe or decode its unused source, or consult an image cache.
        return tuna_wallpaper::background::render(None, settings, geometry);
    }
    let original_identity = expected.clone();
    let cache = cache_root.map(|root| static_cache_path(root, uri, settings, geometry, &expected));
    let want = geometry.physical[0] as usize * geometry.physical[1] as usize * 4;
    if let Some(path) = cache.as_ref() {
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            if file
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() == want as u64)
            {
                let mut bytes = Vec::new();
                if file
                    .by_ref()
                    .take(want as u64 + 1)
                    .read_to_end(&mut bytes)
                    .is_ok()
                    && bytes.len() == want
                    && FileIdentity::for_uri(uri) == original_identity
                {
                    return Some(bytes);
                }
            }
        }
    }
    let mut raster = true;
    let has_source = expected.is_some();
    let image = if let Some(expected) = expected {
        let bytes = read_identity(&expected, MAX_SOURCE_BYTES)?;
        // A native SVG render also depends on the installed loader and
        // fonts, which this source-file key does not identify.
        raster = tuna_wallpaper::is_raster(&bytes);
        tuna_wallpaper::decode_picture(&bytes)
    } else {
        None
    };
    if has_source && image.is_none() {
        eprintln!(
            "tuna-compositor: wallpaper picture {uri} unreadable; showing the background colour"
        );
    }
    let pixels = tuna_wallpaper::background::render(image.as_ref(), settings, geometry)?;
    if FileIdentity::for_uri(uri) != original_identity {
        return None;
    }
    // Persist only an actual raster decode. A failed decode renders the
    // colour fallback, which must never outlive the decoder that failed:
    // a later or repaired decoder for the same file would read it forever.
    if let Some(path) = cache.filter(|_| raster && image.is_some()) {
        let tmp = path.with_extension("tmp");
        if path
            .parent()
            .is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && std::fs::write(&tmp, &pixels).is_ok()
        {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    Some(pixels)
}

fn static_cache_root() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    Some(base.join("tuna/wallpaper"))
}

fn static_cache_path(
    root: &std::path::Path,
    uri: &str,
    settings: PictureSettings,
    geometry: Geometry,
    identity: &Option<FileIdentity>,
) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    // Version 6: earlier entries may hold colour fallbacks of failed
    // decodes (1.0.0-beta.1 stored them for SVGs it could not yet decode,
    // and version 5 for raster signatures that failed to decode).
    6u32.hash(&mut hash);
    uri.hash(&mut hash);
    settings.hash(&mut hash);
    geometry.hash(&mut hash);
    identity.hash(&mut hash);
    root.join(format!("static-{:016x}.argb", hash.finish()))
}

/// Decode `uri` and scale it to cover `output` exactly (center-crop),
/// returning ARGB8888 pixels. `None` on any failure: the caller
/// keeps the solid clear.
#[cfg(test)]
fn load_wallpaper(uri: &str, output: Size<i32, Logical>) -> Option<Vec<u8>> {
    let path = wallpaper_uri_to_path(uri)?;
    let bytes = std::fs::read(&path).ok()?;
    // Bound the decode: refuse absurd files before pixels exist.
    if bytes.len() > 64 * 1024 * 1024 || output.w <= 0 || output.h <= 0 {
        return None;
    }
    let (w, h) = (output.w as u32, output.h as u32);
    let cache = cache_path(&path, w, h);
    let want = w as usize * h as usize * 4;
    if let Some(cached) = cache.as_ref().and_then(|c| std::fs::read(c).ok()) {
        if cached.len() == want {
            return Some(cached);
        }
    }
    let pixels = tuna_wallpaper::decode_cover_argb(&bytes, w, h)?;
    if let Some(cache) = cache {
        let tmp = cache.with_extension("tmp");
        if cache
            .parent()
            .is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && std::fs::write(&tmp, &pixels).is_ok()
        {
            let _ = std::fs::rename(&tmp, &cache);
        }
    }
    Some(pixels)
}

/// Where the scaled pixels of `path` at `w` x `h` are cached: GNOME's
/// 4K JPEG XL defaults take seconds to decode, so only the first
/// session after a wallpaper or output change pays for it. Keyed by
/// path, size, modification time and output size.
#[cfg(test)]
fn cache_path(path: &std::path::Path, w: u32, h: u32) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    if cfg!(test) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    // Bumped whenever decoding changes what pixels come out (2: JPEG XL
    // converted to sRGB), so no session keeps showing stale ones.
    2u32.hash(&mut hasher);
    path.hash(&mut hasher);
    meta.len().hash(&mut hasher);
    meta.modified().ok()?.hash(&mut hasher);
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    Some(
        base.join("tuna")
            .join("wallpaper")
            .join(format!("{:016x}-{w}x{h}.argb", hasher.finish())),
    )
}

#[cfg(test)]
mod tests {
    /// The background swap gnome-shell 51.2 drew
    /// (`tests/gnome-reference/desktop-motion.js`).
    #[test]
    fn the_crossfade_matches_the_gnome_51_capture() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/desktop-motion-reference.json"
        ))
        .unwrap();
        let gnome = &reference["families"]["wallpaper"];
        let transitions = gnome["transitions"].as_array().unwrap();
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0]["actor"], "outgoing");
        assert_eq!(transitions[0]["property"], "opacity");
        assert_eq!(transitions[0]["mode"], "EASE_OUT_QUAD");
        assert_eq!(transitions[0]["delay_ms"].as_u64(), Some(0));
        assert_eq!(
            transitions[0]["duration_ms"].as_u64(),
            Some(tuna_wallpaper::CROSSFADE_MS)
        );
        let samples = gnome["samples"].as_array().unwrap();
        let times: Vec<_> = samples
            .iter()
            .map(|s| s["t_ms"].as_u64().unwrap())
            .collect();
        assert_eq!(times, [0, 250, 500, 750, 1000]);
        for (sample, t) in samples.iter().zip(times) {
            let alpha = f64::from(tuna_wallpaper::crossfade_old_alpha(t).unwrap_or(0.0));
            let expected = sample["outgoing"]["opacity"].as_f64().unwrap() / 255.0;
            // GNOME truncates opacity to 8 bits.
            assert!(
                (alpha - expected).abs() < 1.0 / 255.0 + 1e-4,
                "{t} ms: outgoing opacity {alpha}, GNOME {expected}"
            );
            // The new picture is opaque under it from the start, as here.
            assert_eq!(sample["incoming"]["opacity"].as_u64(), Some(255));
        }
    }

    #[test]
    fn file_identity_receipts_are_typed_metadata_and_content_digest() {
        let identity = FileIdentity {
            path: PathBuf::from("/out/light-timeline.xml"),
            metadata: FileMetadata {
                dev: 1,
                ino: 2,
                bytes: 3,
                modified: (4, 5),
                changed: (6, 7),
            },
            sha256: [8; 32],
        };
        let expected = serde_json::json!({
            "path": "/out/light-timeline.xml",
            "metadata": {"dev": 1, "ino": 2, "bytes": 3, "modified": [4, 5], "changed": [6, 7]},
            "sha256": vec![8u8; 32],
        });
        assert_eq!(serde_json::to_value(Some(&identity)).unwrap(), expected);
        assert!(serde_json::to_value(None::<&FileIdentity>)
            .unwrap()
            .is_null());
        let native_path = FileIdentity {
            path: PathBuf::from(OsString::from_vec(vec![0xff])),
            ..identity
        };
        assert!(serde_json::to_value(native_path).unwrap()["path"].is_null());
    }

    #[test]
    fn malformed_current_wallpaper_policy_retires_old_maintenance_eligibility() {
        let _serial = RUNTIME_DIR_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let _runtime = RuntimeDirGuard::point_at(dir.path());
        std::fs::write(wallpaper_drop_path(), "old\n\n\n\n{not-valid-json}").unwrap();
        let mut wallpaper = Wallpaper::new();
        wallpaper.current_uris.push("old".into());
        wallpaper.identities.push(IdentitySnapshot {
            uri: "old".into(),
            value: std::sync::Arc::new(SourceObservation::observe("old")),
            observed: std::time::Instant::now() - std::time::Duration::from_secs(3),
            watch: None,
        });
        assert!(wallpaper.refresh((8, 8).into(), test_geometry()).is_none());
        assert_eq!(wallpaper.maintenance_deadline(), None);
    }
    #[test]
    fn maintenance_deadlines_exclude_old_uri_and_inflight_identity_work() {
        let now = std::time::Instant::now();
        let mut wallpaper = super::Wallpaper::new();
        wallpaper.identities.push(super::IdentitySnapshot {
            uri: "old".into(),
            value: std::sync::Arc::new(super::SourceObservation::observe("old")),
            observed: now - std::time::Duration::from_secs(3),
            watch: None,
        });
        assert_eq!(wallpaper.maintenance_deadline(), None);
        wallpaper.current_uris.push("old".into());
        assert!(
            wallpaper.maintenance_deadline().unwrap() > now,
            "past due maintenance retains a bounded retry, never a zero spin"
        );
        let (_send, receive) = std::sync::mpsc::channel();
        wallpaper.identity_pending.push(("old".into(), receive));
        assert_eq!(wallpaper.maintenance_deadline(), None);
    }

    #[test]
    fn a_watched_slideshow_is_not_rechecked_on_a_timer() {
        let (stop, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let snapshot = |complete: bool| IdentitySnapshot {
            uri: "show".into(),
            value: std::sync::Arc::new(SourceObservation {
                timeline: Some(Timeline {
                    start: 0.0,
                    total: 2.0,
                    slides: vec![],
                }),
                ..Default::default()
            }),
            observed: std::time::Instant::now(),
            watch: Some(SourceWatch {
                changed: Default::default(),
                complete,
                _stop: stop.try_clone().unwrap(),
            }),
        };
        assert!(!snapshot(true).timed());
        assert!(snapshot(false).timed());
    }

    /// A 2x2 picture of one colour: every colour encodes to the same length.
    fn solid_png(path: &std::path::Path, rgb: [u8; 3]) {
        image::RgbaImage::from_pixel(2, 2, image::Rgba([rgb[0], rgb[1], rgb[2], 255]))
            .save(path)
            .expect("write test png");
    }

    /// The desktop key once it differs from `previous`, within `within`.
    fn key_within(
        wallpaper: &mut Wallpaper,
        previous: Option<&str>,
        within: std::time::Duration,
    ) -> Option<String> {
        let end = std::time::Instant::now() + within;
        loop {
            if let Some(key) = wallpaper.refresh((8, 8).into(), test_geometry()) {
                if previous != Some(key.as_str()) {
                    return Some(key);
                }
            }
            if std::time::Instant::now() >= end {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// A picture replaced, rewritten in place (same length, the old
    /// modification time put back), renamed over, or reached through a
    /// symbolic link that is pointed elsewhere, is observed again on the
    /// watch's report, within the second the old timed re-observation
    /// allowed; until then nothing is due on a timer (#503).
    #[test]
    fn watched_picture_changes_are_observed_on_their_event() {
        type Change = fn(&std::path::Path, &std::path::Path);
        let changes: [(&str, Change); 4] = [
            ("replaced", |dir, picture| {
                std::fs::remove_file(picture).unwrap();
                solid_png(&dir.join("wall.png"), [0, 0, 240]);
            }),
            ("rewritten in place", |_, picture| {
                let before = std::fs::metadata(picture).unwrap().modified().unwrap();
                let replacement = picture.with_file_name("staging.png");
                solid_png(&replacement, [0, 0, 240]);
                let bytes = std::fs::read(&replacement).unwrap();
                std::fs::remove_file(&replacement).unwrap();
                assert_eq!(
                    bytes.len() as u64,
                    std::fs::metadata(picture).unwrap().len()
                );
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .open(picture)
                    .unwrap();
                std::io::Write::write_all(&mut file, &bytes).unwrap();
                file.set_times(std::fs::FileTimes::new().set_modified(before))
                    .unwrap();
            }),
            ("renamed over", |dir, picture| {
                let replacement = dir.join("replacement.png");
                solid_png(&replacement, [0, 0, 240]);
                std::fs::rename(replacement, picture).unwrap();
            }),
            ("symlink retargeted", |dir, picture| {
                let other = dir.join("pictures/other.png");
                solid_png(&other, [0, 0, 240]);
                let link = dir.join("link.tmp");
                std::os::unix::fs::symlink(&other, &link).unwrap();
                std::fs::rename(link, picture).unwrap();
            }),
        ];
        let _lock = RUNTIME_DIR_LOCK.lock().expect("runtime lock");
        for (case, change) in changes {
            let dir = tempfile::TempDir::new().unwrap();
            if !crate::wake::inotify_reliable(dir.path()) {
                eprintln!(
                    "skipped: {} is not on a local filesystem",
                    dir.path().display()
                );
                return;
            }
            let _runtime = RuntimeDirGuard::point_at(dir.path());
            let picture = dir.path().join("wall.png");
            if case == "symlink retargeted" {
                std::fs::create_dir(dir.path().join("pictures")).unwrap();
                let first = dir.path().join("pictures/first.png");
                solid_png(&first, [240, 0, 0]);
                std::os::unix::fs::symlink(&first, &picture).unwrap();
            } else {
                solid_png(&picture, [240, 0, 0]);
            }
            std::fs::write(
                wallpaper_drop_path(),
                format!("file://{}\n#023c88\n", picture.display()),
            )
            .unwrap();
            let mut wallpaper = Wallpaper::new();
            let initial = key_within(&mut wallpaper, None, std::time::Duration::from_secs(3))
                .unwrap_or_else(|| panic!("{case}: the first observation never completed"));
            assert_eq!(
                wallpaper.maintenance_deadline(),
                None,
                "{case}: a watched picture is observed again on events only"
            );
            change(dir.path(), &picture);
            assert!(
                key_within(
                    &mut wallpaper,
                    Some(&initial),
                    std::time::Duration::from_secs(1)
                )
                .is_some(),
                "{case}: the change was not observed within a second"
            );
        }
    }

    /// An unchanged watched picture is never read again: no observation
    /// worker starts over three of the old one-second periods.
    #[test]
    fn an_unchanged_watched_picture_is_not_observed_again() {
        let _lock = RUNTIME_DIR_LOCK.lock().expect("runtime lock");
        let dir = tempfile::TempDir::new().unwrap();
        if !crate::wake::inotify_reliable(dir.path()) {
            eprintln!(
                "skipped: {} is not on a local filesystem",
                dir.path().display()
            );
            return;
        }
        let _runtime = RuntimeDirGuard::point_at(dir.path());
        let picture = dir.path().join("wall.png");
        solid_png(&picture, [240, 0, 0]);
        std::fs::write(
            wallpaper_drop_path(),
            format!("file://{}\n#023c88\n", picture.display()),
        )
        .unwrap();
        let mut wallpaper = Wallpaper::new();
        let key = key_within(&mut wallpaper, None, std::time::Duration::from_secs(3))
            .expect("the first observation never completed");
        let observed = wallpaper.identities[0].observed;
        // An unrelated file in the same directory is not the picture.
        std::fs::write(dir.path().join("notes.txt"), "unrelated").unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < end {
            assert_eq!(
                wallpaper.refresh((8, 8).into(), test_geometry()).as_deref(),
                Some(key.as_str())
            );
            assert!(wallpaper.identity_pending.is_empty(), "observed again");
            assert_eq!(wallpaper.identities[0].observed, observed);
            assert_eq!(wallpaper.maintenance_deadline(), None);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Without a watch (a URI no file stands behind, or a filesystem
    /// inotify cannot vouch for) the source is observed again on the
    /// safety timer, not every second.
    #[test]
    fn an_unwatched_source_is_observed_again_on_the_safety_timer() {
        let now = std::time::Instant::now();
        let mut wallpaper = Wallpaper::new();
        wallpaper.current_uris.push("old".into());
        wallpaper.identities.push(IdentitySnapshot {
            uri: "old".into(),
            value: std::sync::Arc::new(SourceObservation::observe("old")),
            observed: now,
            watch: None,
        });
        let deadline = wallpaper.maintenance_deadline().unwrap();
        assert!(deadline >= now + SAFETY_RECHECK);
        assert!(deadline <= std::time::Instant::now() + SAFETY_RECHECK);
    }
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    /// `XDG_RUNTIME_DIR` is process-global: every test that points it
    /// at a temp dir holds this lock and restores the prior value, so
    /// parallel tests never observe a borrowed runtime dir.
    static RUNTIME_DIR_LOCK: Mutex<()> = Mutex::new(());

    /// Point `XDG_RUNTIME_DIR` at `dir` while held; restores the prior
    /// value (or unsets) on drop.
    struct RuntimeDirGuard {
        prior: Option<std::ffi::OsString>,
    }

    impl RuntimeDirGuard {
        fn point_at(dir: &std::path::Path) -> Self {
            let prior = std::env::var_os("XDG_RUNTIME_DIR");
            std::env::set_var("XDG_RUNTIME_DIR", dir);
            Self { prior }
        }
    }

    impl Drop for RuntimeDirGuard {
        fn drop(&mut self) {
            match &self.prior {
                Some(value) => std::env::set_var("XDG_RUNTIME_DIR", value),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
        }
    }

    #[test]
    fn the_lock_blur_runs_off_the_loop_and_is_collected_once_ready() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut blurs = LockBlurs::default();
        let wake = crate::wake::Wake::default();
        let size = Size::<i32, Logical>::from((4, 2));
        let full: std::sync::Arc<[u8]> = vec![9u8; 4 * 2 * 4].into();
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(Some(gate));
        let started = std::sync::Arc::new(AtomicUsize::new(0));
        let blocking = |started: std::sync::Arc<AtomicUsize>,
                        gate: std::sync::mpsc::Receiver<()>| {
            move |full: std::sync::Arc<[u8]>, _: Size<i32, Logical>| {
                started.fetch_add(1, Ordering::SeqCst);
                gate.recv().ok()?;
                Some(full.iter().map(|b| b / 3).collect::<Vec<u8>>())
            }
        };
        // The blur blocks until released: the poll must still return at
        // once (an inline blur would hang this test).
        let begun = std::time::Instant::now();
        let first = blurs.poll(
            "file:///a.png",
            size,
            Some(full.clone()),
            &wake,
            blocking(started.clone(), gate.lock().unwrap().take().unwrap()),
        );
        assert!(first.is_none());
        assert!(begun.elapsed() < Duration::from_secs(1));
        // A frame while it runs neither waits nor starts a second blur.
        let (_unused, idle) = std::sync::mpsc::channel::<()>();
        assert!(blurs
            .poll(
                "file:///a.png",
                size,
                Some(full.clone()),
                &wake,
                blocking(started.clone(), idle)
            )
            .is_none());
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let ready = loop {
            let (_unused, idle) = std::sync::mpsc::channel::<()>();
            if let Some(pixels) = blurs.poll(
                "file:///a.png",
                size,
                Some(full.clone()),
                &wake,
                blocking(started.clone(), idle),
            ) {
                break pixels;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "lock blur never finished"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(ready, vec![3u8; 4 * 2 * 4]);
        assert_eq!(started.load(Ordering::SeqCst), 1, "one blur per picture");
        assert!(blurs.jobs.is_empty());
        // No decoded picture yet: nothing to blur, nothing started.
        assert!(blurs
            .poll("file:///b.png", size, None, &wake, |_, _| unreachable!())
            .is_none());
        assert!(blurs.jobs.is_empty());
    }

    /// Poll `stills` for a copy whose blur is instant, until it is there;
    /// `blurs` counts the workers started.
    fn still(
        stills: &mut Stills,
        picture: &str,
        look: StillLook,
        blurs: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> Option<usize> {
        use std::sync::atomic::Ordering;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let started = blurs.clone();
            let before = stills.copies.len();
            let got = stills.get(
                picture,
                (2, 2).into(),
                look,
                || Some(vec![7u8; 16].into()),
                &crate::wake::Wake::default(),
                move |full, _| {
                    started.fetch_add(1, Ordering::SeqCst);
                    Some(full.to_vec())
                },
            );
            if let Some((_, serial)) = got {
                return Some(serial);
            }
            let refused = before >= MAX_STILLS
                && !stills
                    .copies
                    .iter()
                    .any(|c| c.picture == picture && c.look == look);
            if refused {
                return None;
            }
            assert!(std::time::Instant::now() < deadline, "blur never finished");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn static_blur_copies_are_bounded_and_blurred_once_while_in_use() {
        use std::sync::atomic::Ordering;
        let blurs = std::sync::Arc::default();
        let mut stills = Stills::default();
        let look = |sigma| StillLook {
            sigma,
            brightness: 0.6,
        };
        let (bar, dock) = (look(12.0), look(30.0));
        let size: Size<i32, Logical> = (2, 2).into();
        // More outputs than copies fit, each with two looks.
        let outputs: Vec<String> = (0..MAX_STILLS).map(|i| format!("DP-{i}")).collect();
        let mut serials = Vec::new();
        for frame in 0..3 {
            let mut drawn = Vec::new();
            for output in &outputs {
                stills.keep(output, output, size, &[bar, dock]);
                for look in [bar, dock] {
                    drawn.push(still(&mut stills, output, look, &blurs));
                }
                assert!(stills.copies.len() <= MAX_STILLS);
            }
            // The first ones keep their copies; the rest stay live.
            assert_eq!(drawn.iter().flatten().count(), MAX_STILLS);
            assert!(drawn[..MAX_STILLS].iter().all(Option::is_some));
            if frame == 0 {
                serials = drawn;
            } else {
                assert_eq!(drawn, serials, "frame {frame}");
            }
        }
        assert_eq!(blurs.load(Ordering::SeqCst), MAX_STILLS);
        // An output gone makes room for another's.
        stills.keep_outputs(|name| name != "DP-0");
        assert_eq!(stills.copies.len(), MAX_STILLS - 2);
        assert!(still(&mut stills, &outputs[4], bar, &blurs).is_some());
        // The settings' other look takes the old one's place at once.
        stills.keep("DP-1", "DP-1", size, &[bar]);
        assert!(!stills
            .copies
            .iter()
            .any(|c| c.picture == "DP-1" && c.look == dock));
        // So does a new picture; the same picture and look share a copy.
        for output in &outputs {
            stills.keep(output, "new", size, &[bar, bar]);
        }
        assert!(stills.copies.is_empty());
        let shared = still(&mut stills, "new", bar, &blurs);
        assert_eq!(shared, still(&mut stills, "new", bar, &blurs));
        assert_eq!(stills.copies.len(), 1);
        assert!(!serials.contains(&shared));
    }

    #[test]
    fn a_static_blur_copy_never_blocks_and_a_failed_one_is_not_retried() {
        let mut stills = Stills::default();
        let wake = crate::wake::Wake::default();
        let size: Size<i32, Logical> = (2, 2).into();
        let look = StillLook {
            sigma: 12.0,
            brightness: 1.0,
        };
        let full = || Some(std::sync::Arc::from(vec![7u8; 16]));
        // Not decoded yet: nothing starts, and nothing is remembered.
        let none = stills.get("a", size, look, || None, &wake, |_, _| unreachable!());
        assert!(none.is_none());
        assert!(stills.copies.is_empty());
        // The worker blocks until released; the poll returns at once. Were
        // the blur inline this would hang.
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let blocked = stills.get("a", size, look, full, &wake, move |_, _| {
            let _ = gate.recv();
            None
        });
        assert!(blocked.is_none());
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !matches!(stills.copies[0].state, StillState::Failed) {
            let again = stills.get("a", size, look, full, &wake, |_, _| unreachable!());
            assert!(again.is_none());
            assert!(std::time::Instant::now() < deadline, "blur never finished");
            std::thread::sleep(Duration::from_millis(2));
        }
        let retry = stills.get("a", size, look, full, &wake, |_, _| unreachable!());
        assert!(retry.is_none());
    }

    /// A plain colour chosen while a picture still fades in: the fade ends
    /// with the picture, or the compositor would never rest again.
    #[test]
    fn a_fade_ends_when_its_output_stops_showing_a_picture() {
        let buffer = || {
            MemoryRenderBuffer::from_slice(
                &[0; 4],
                Fourcc::Argb8888,
                (1, 1),
                1,
                Transform::Normal,
                None,
            )
        };
        let shown = |size: (i32, i32)| Shown {
            size: size.into(),
            picture: "new".into(),
            key: "new".into(),
            buffer: buffer(),
            fading: Some((buffer(), Duration::ZERO)),
        };
        let mut wallpaper = Wallpaper::new();
        wallpaper.shown = vec![shown((8, 8)), shown((16, 8))];
        wallpaper.fades.active = true;
        wallpaper.fades.value = Some(0.9);
        wallpaper.forget_shown((8, 8).into());
        assert!(
            wallpaper.fade_stats().active,
            "the other output still fades"
        );
        wallpaper.forget_shown((16, 8).into());
        assert!(!wallpaper.fade_stats().active);
        assert_eq!(wallpaper.fade_stats().value, None);
    }

    /// The static blur on the GPU: the wallpaper's stripes smooth and
    /// dimmed in the surface's blur region, and nothing outside it.
    #[cfg(feature = "drm")]
    #[test]
    fn a_static_blur_draws_the_wallpaper_smooth_inside_its_region_alone() {
        use smithay::backend::renderer::gles::GlesTexture;
        use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame, Offscreen, Renderer};
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("no EGL here: skipped");
            return;
        };
        let size: Size<i32, Logical> = (64, 64).into();
        let stripes: Vec<u8> = (0..64 * 64)
            .flat_map(|i| if i % 2 == 0 { [0, 0, 0, 255] } else { [255; 4] })
            .collect();
        let buffer = |pixels: &[u8]| {
            MemoryRenderBuffer::from_slice(
                pixels,
                Fourcc::Argb8888,
                (64, 64),
                1,
                Transform::Normal,
                None,
            )
        };
        let mut wallpaper = Wallpaper::new();
        let look = StillLook {
            sigma: 6.0,
            brightness: 0.6,
        };
        // No picture on this output: nothing to draw, so it blurs live.
        wallpaper.keep_stills("DP-1", (64, 64), &[look]);
        assert!(wallpaper
            .still_element(&mut renderer, (64, 64), look, 1.0)
            .is_none());
        wallpaper.shown.push(Shown {
            size,
            picture: "stripes".into(),
            key: "stripes".into(),
            buffer: buffer(&stripes),
            fading: None,
        });
        wallpaper.loaded.push(Loaded {
            paint: None,
            epoch: None,
            uri: "stripes".into(),
            size: Some(size),
            pixels: Some(stripes.clone().into()),
            buffer: Some(buffer(&stripes)),
            cards_prewarmed: true,
        });
        wallpaper.keep_stills("DP-1", (64, 64), &[look]);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let (element, serial) = loop {
            let still = wallpaper.still_element(&mut renderer, (64, 64), look, 1.0);
            if let Some(still) = still {
                break still;
            }
            assert!(std::time::Instant::now() < deadline, "blur never finished");
            std::thread::sleep(Duration::from_millis(2));
        };
        // The next frame draws the same copy.
        wallpaper.keep_stills("DP-1", (64, 64), &[look]);
        let next = wallpaper.still_element(&mut renderer, (64, 64), look, 1.0);
        assert_eq!(next.unwrap().1, serial);

        let frame_size: Size<i32, Physical> = (64, 64).into();
        let mut target: GlesTexture = renderer
            .create_buffer(Fourcc::Abgr8888, (64, 64).into())
            .unwrap();
        let mut bound = renderer.bind(&mut target).unwrap();
        {
            let mut frame = renderer
                .render(&mut bound, frame_size, Transform::Normal)
                .unwrap();
            let green = Color32F::new(0.0, 1.0, 0.0, 1.0);
            frame
                .clear(green, &[Rectangle::from_size(frame_size)])
                .unwrap();
            let region = vec![Rectangle::new((8, 0).into(), (40, 16).into())];
            crate::occlusion::draw_planned::<GlesRenderer, _>(
                &mut frame,
                1.0,
                &[element],
                &[region],
                false,
            )
            .unwrap();
            let _ = frame.finish().unwrap();
        }
        let mapping = renderer
            .copy_framebuffer(
                &bound,
                Rectangle::from_size((64, 64).into()),
                Fourcc::Abgr8888,
            )
            .unwrap();
        let pixels = renderer.map_texture(&mapping).unwrap();
        for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i % 64, i / 64);
            if (8..48).contains(&x) && y < 16 {
                // Half of white, times 0.6; the edges extend one stripe.
                let grey = 255.0 * 0.5 * 0.6;
                assert!(
                    pixel[..3]
                        .iter()
                        .all(|c| (f32::from(*c) - grey).abs() < 8.0),
                    "({x}, {y}): {pixel:?}"
                );
            } else {
                assert_eq!(*pixel, [0, 255, 0, 255], "({x}, {y})");
            }
        }
    }

    #[test]
    fn the_locks_configured_blur_has_a_cache_key_of_its_own() {
        // GNOME's look: the constants, under the bare URI.
        let gnome = lock_look(None, LockEffects::NEUTRAL);
        assert_eq!(
            (gnome.sigma, gnome.brightness, gnome.key),
            (
                tuna_wallpaper::LOCK_BLUR_SIGMA,
                tuna_wallpaper::LOCK_BRIGHTNESS,
                None
            )
        );
        let dim = lock_look(Some((15.0, 0.3)), LockEffects::NEUTRAL);
        assert_eq!((dim.sigma, dim.brightness), (15.0, 0.3));
        let key = dim.key.unwrap();
        assert!(key.starts_with("lock:"), "{key}");
        assert_ne!(
            Some(&key),
            lock_look(Some((30.0, 0.3)), LockEffects::NEUTRAL)
                .key
                .as_ref()
        );
        assert_ne!(
            Some(&key),
            lock_look(Some((15.0, 0.4)), LockEffects::NEUTRAL)
                .key
                .as_ref()
        );
    }

    #[test]
    fn lock_effects_tint_within_gnomes_brightness() {
        // B, G, R, A: a dark grey, and GNOME's white at 0.65.
        let source = [40, 40, 40, 255, 166, 166, 166, 255];
        let drawn = |effects| {
            let mut pixels = source;
            draw_lock_effects(&mut pixels, 2, effects);
            pixels
        };
        assert_eq!(drawn(LockEffects::NEUTRAL), source);
        // A mode alone, or a clear colour, changes nothing either.
        let clear = LockEffects {
            color_rgba_milli: [1000, 1000, 1000, 0],
            blend_mode: 2,
            ..LockEffects::NEUTRAL
        };
        assert_eq!(drawn(clear), source);
        let red = LockEffects {
            color_rgba_milli: [1000, 0, 0, 500],
            ..LockEffects::NEUTRAL
        };
        assert_eq!(drawn(red), [20, 20, 148, 255, 83, 83, 166, 255]);
        // White, Normal or Screen, never passes the cap.
        for blend_mode in [0, 2] {
            let white = LockEffects {
                color_rgba_milli: [1000; 4],
                blend_mode,
                ..LockEffects::NEUTRAL
            };
            assert_eq!(drawn(white), [166, 166, 166, 255, 166, 166, 166, 255]);
        }
    }

    #[test]
    fn lock_effects_saturate_and_grain_the_same_way_every_time() {
        let grey = LockEffects {
            saturation_milli: 0,
            ..LockEffects::NEUTRAL
        };
        let mut pixels = [0, 0, 100, 255];
        draw_lock_effects(&mut pixels, 1, grey);
        assert_eq!(pixels, [30, 30, 30, 255], "BT.601 luma of red");
        let noisy = LockEffects {
            noise_milli: 500,
            ..LockEffects::NEUTRAL
        };
        let draw = || {
            let mut pixels = [100u8; 16 * 4];
            draw_lock_effects(&mut pixels, 4, noisy);
            pixels
        };
        let first = draw();
        assert_eq!(first, draw());
        assert!(first.chunks(4).any(|p| p[0] != 100), "{first:?}");
        assert!(first
            .chunks(4)
            .all(|p| p[0] <= 166 && p[0] == p[2] && p[3] == 100));
    }

    #[test]
    fn the_locks_effects_have_a_cache_key_of_their_own() {
        let tint = LockEffects {
            color_rgba_milli: [1000, 0, 0, 500],
            ..LockEffects::NEUTRAL
        };
        let key = |effects| lock_look(Some((15.0, 0.3)), effects).key.unwrap();
        let plain = key(LockEffects::NEUTRAL);
        assert_eq!(
            plain,
            format!("lock:{}:{}", 15f32.to_bits(), 0.3f32.to_bits())
        );
        for other in [
            tint,
            LockEffects {
                blend_mode: 2,
                ..tint
            },
            LockEffects {
                noise_milli: 1,
                ..tint
            },
            LockEffects {
                saturation_milli: 999,
                ..tint
            },
        ] {
            assert_ne!(key(other), plain);
            assert_eq!(key(other) == key(tint), other == tint);
        }
        // GNOME's own look takes none.
        assert_eq!(lock_look(None, tint).key, None);
    }

    #[test]
    fn lock_element_never_blurs_on_the_calling_thread() {
        // The render path asks LockBlurs, which spawns; the blur itself
        // must not appear inline in lock_element (or the overview's, which
        // shares it) again.
        let source = include_str!("wallpaper.rs");
        let start = source.find("fn blurred_element(").unwrap();
        let end = start + source[start..].find("\n    }\n").unwrap();
        let body = &source[start..end];
        assert!(body.contains(".lock_blurs") && body.contains(".poll(&cached, output, full"));
        assert_eq!(body.matches("blur_dim_argb(").count(), 1);
        let closure = body.find("|full, size|").unwrap();
        assert!(body.find("blur_dim_argb(").unwrap() > closure);
    }

    #[test]
    fn card_workers_are_bounded_and_never_block_on_stalled_results() {
        let mut wallpaper = Wallpaper::new();
        let mut senders = Vec::new();
        for index in 0..MAX_CARDS {
            let (send, result) = std::sync::mpsc::channel();
            senders.push(send);
            wallpaper.card_pending.push(PendingCard {
                key: (
                    format!("stalled-{index}"),
                    (1280, 800).into(),
                    922,
                    553,
                    32,
                    None,
                ),
                result,
            });
        }
        for _ in 0..100 {
            assert!(wallpaper
                .request_card("", (1280, 800).into(), 32, (922, 553).into())
                .is_some());
        }
        assert_eq!(wallpaper.card_pending.len(), MAX_CARDS);
        assert!(wallpaper.cards.is_empty());
        assert_eq!(senders.len(), MAX_CARDS);
    }

    #[test]
    fn failed_and_disconnected_card_workers_release_their_budget_for_retry() {
        let mut wallpaper = Wallpaper::new();
        let key: CardKey = ("".into(), (64, 48).into(), 46, 28, 4, None);
        let (send, result) = std::sync::mpsc::channel();
        send.send(None).unwrap();
        wallpaper.card_pending.push(PendingCard {
            key: key.clone(),
            result,
        });
        for index in 1..MAX_CARDS {
            let (send, result) = std::sync::mpsc::channel();
            drop(send);
            wallpaper.card_pending.push(PendingCard {
                key: (
                    format!("disconnected-{index}"),
                    (64, 48).into(),
                    46,
                    28,
                    4,
                    None,
                ),
                result,
            });
        }
        assert_eq!(
            wallpaper.request_card("", (64, 48).into(), 4, (46, 28).into()),
            Some(key)
        );
        assert_eq!(
            wallpaper.card_pending.len(),
            1,
            "failed slots permit one deduplicated retry"
        );
        assert!(wallpaper.cards.is_empty());
    }

    #[test]
    fn async_card_result_reuses_cache_and_keys_the_crop() {
        let mut wallpaper = Wallpaper::new();
        let output = (64, 48).into();
        let rendered = (46, 28).into();
        let key = wallpaper.request_card("", output, 4, rendered).unwrap();
        assert_eq!(wallpaper.card_pending.len(), 1);
        assert!(
            wallpaper.cards.is_empty(),
            "first request schedules instead of rendering inline"
        );
        assert_eq!(
            wallpaper.request_card("", output, 4, rendered),
            Some(key.clone())
        );
        assert_eq!(
            wallpaper.card_pending.len() + wallpaper.cards.len(),
            1,
            "duplicate requests share a job or its completed cache entry"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !wallpaper.cards.iter().any(|card| card.key == key) {
            wallpaper.poll_cards();
            assert!(
                std::time::Instant::now() < deadline,
                "card worker did not complete"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        for _ in 0..20 {
            wallpaper.request_card("", output, 4, rendered);
        }
        assert!(
            wallpaper.card_pending.is_empty(),
            "settled/transition frames reuse the upload"
        );
        let changed = wallpaper.request_card("", output, 8, rendered).unwrap();
        assert_ne!(key, changed, "moving the panel changes the wallpaper crop");
        assert_eq!(wallpaper.card_pending.len(), 1);
    }

    #[test]
    fn card_worker_preserves_the_synchronous_card_pixels() {
        let mut wallpaper = Wallpaper::new();
        let output = (64, 48).into();
        let mut pixels = vec![0u8; 64 * 48 * 4];
        for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pixel.copy_from_slice(&[(index % 256) as u8, 40, 120, 255]);
        }
        let pixels: std::sync::Arc<[u8]> = pixels.into();
        wallpaper.loaded.push(Loaded {
            paint: None,
            epoch: None,
            uri: "test-image".into(),
            size: Some(output),
            pixels: Some(pixels.clone()),
            buffer: None,
            cards_prewarmed: false,
        });
        wallpaper
            .request_card("test-image", output, 4, (46, 28).into())
            .unwrap();
        let job = wallpaper.card_pending.pop().unwrap();
        let actual = job
            .result
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap()
            .unwrap();
        let scale = 46.0 / 64.0;
        let expected = tuna_wallpaper::card(
            Some((&pixels, 64, 48)),
            (0, 4, 64, 44),
            [0x14, 0x17, 0x1c],
            46,
            28,
            30.0 * scale,
            tuna_wallpaper::Shadow {
                corner: 0.0,
                dy: 4.0 * scale,
                blur: 16.0 * scale,
                spread: 4.0 * scale,
                alpha: 0.2,
            },
        )
        .unwrap();
        assert_eq!(actual.pixels, expected.pixels);
        assert_eq!(
            (actual.width, actual.height, actual.margin),
            (expected.width, expected.height, expected.margin)
        );
    }

    #[test]
    #[ignore = "manual host timing, not a GNOME performance qualification"]
    fn measure_cold_card_thread_occupancy() {
        let output = (1280, 800).into();
        let pixels: std::sync::Arc<[u8]> = vec![80u8; 1280 * 800 * 4].into();
        let scale = 922.0 / 1280.0;
        let started = std::time::Instant::now();
        let synchronous = tuna_wallpaper::card(
            Some((&pixels, 1280, 800)),
            (0, 32, 1280, 768),
            [20, 23, 28],
            922,
            553,
            30.0 * scale,
            tuna_wallpaper::Shadow {
                corner: 0.0,
                dy: 4.0 * scale,
                blur: 16.0 * scale,
                spread: 4.0 * scale,
                alpha: 0.2,
            },
        )
        .unwrap();
        let synchronous_ms = started.elapsed().as_secs_f64() * 1000.0;
        let mut wallpaper = Wallpaper::new();
        wallpaper.loaded.push(Loaded {
            paint: None,
            epoch: None,
            uri: "timing-image".into(),
            size: Some(output),
            pixels: Some(pixels),
            buffer: None,
            cards_prewarmed: false,
        });
        let started = std::time::Instant::now();
        wallpaper
            .request_card("timing-image", output, 32, (922, 553).into())
            .unwrap();
        let dispatch_ms = started.elapsed().as_secs_f64() * 1000.0;
        let job = wallpaper.card_pending.pop().unwrap();
        let asynchronous = job
            .result
            .recv_timeout(std::time::Duration::from_secs(30))
            .unwrap()
            .unwrap();
        let ready_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(synchronous.pixels, asynchronous.pixels);
        println!("cold card: synchronous_event_thread_ms={synchronous_ms:.3} async_dispatch_event_thread_ms={dispatch_ms:.3} async_pixels_ready_ms={ready_ms:.3} card_bytes={}", asynchronous.pixels.len());
    }

    #[test]
    fn desktop_prewarms_picker_sizes_at_native_and_fractional_scale() {
        for (scale, physical, expected) in [
            (1.0f64, [1280, 800], vec![(922, 553), (867, 520)]),
            (
                1.25,
                [1600, 1000],
                vec![(1153, 691), (1152, 691), (1084, 650)],
            ),
        ] {
            let actual: std::collections::HashSet<_> =
                picker_card_sizes((physical[0], physical[1]).into(), scale)
                    .into_iter()
                    .map(|size| (size.w, size.h))
                    .collect();
            assert_eq!(actual, expected.into_iter().collect(), "scale {scale}");
        }
    }

    #[test]
    fn card_requests_reject_oversized_layouts_before_spawning() {
        let mut wallpaper = Wallpaper::new();
        assert!(wallpaper
            .request_card("", (1280, 800).into(), 32, (i32::MAX, i32::MAX).into())
            .is_none());
        assert!(wallpaper
            .request_card("", (0, 800).into(), 32, (922, 553).into())
            .is_none());
        assert!(
            wallpaper
                .request_card("", (1, 800).into(), 32, (30_000_000, 1).into())
                .is_none(),
            "shadow area also stays bounded for extreme aspect ratios"
        );
        assert!(wallpaper.card_pending.is_empty());
    }

    #[test]
    fn settled_card_draws_unscaled_and_transition_frames_scale_it() {
        let rendered = Size::from((922, 553));
        let settled = Rectangle::new((179, 108).into(), rendered);
        let (at, size) = card_placement(settled, rendered, 22);
        assert_eq!((at.x, at.y), (157.0, 86.0));
        assert_eq!(size, None, "the settled card stays pixel for pixel");
        // A larger rectangle, as transition frames have: the content and
        // its shadow margin scaled by the same factors.
        let grown = Rectangle::from_size((1280, 800).into());
        let (at, size) = card_placement(grown, rendered, 22);
        let (kx, ky) = (1280.0 / 922.0, 800.0 / 553.0);
        assert!((at.x + 22.0 * kx).abs() < 1e-9 && (at.y + 22.0 * ky).abs() < 1e-9);
        let size = size.unwrap();
        assert_eq!(
            (size.w, size.h),
            ((966.0 * kx).round() as i32, (597.0 * ky).round() as i32)
        );
    }

    /// Headless GL harness: surfaceless EGL, or `None` when this
    /// machine has no EGL (the test skips instead of failing).
    #[cfg(feature = "drm")]
    fn headless_renderer() -> Option<GlesRenderer> {
        use smithay::backend::egl::native::EGLSurfacelessDisplay;
        use smithay::backend::egl::{EGLContext, EGLDisplay};
        let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.ok()?;
        let context = EGLContext::new(&display).ok()?;
        unsafe { GlesRenderer::new(context) }.ok()
    }

    /// The quarters of the test desktop, as RGB: top-left, top-right,
    /// bottom-left, bottom-right.
    #[cfg(feature = "drm")]
    const QUARTERS: [[u8; 3]; 4] = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
    #[cfg(feature = "drm")]
    const BACKDROP: [u8; 3] = [34, 34, 38];

    /// The card of an `output` desktop painted in [`QUARTERS`], rendered
    /// with its content `rendered` pixels large, as the worker caches it.
    #[cfg(feature = "drm")]
    fn quartered_card(output: (u32, u32), rendered: Size<i32, Physical>) -> CardCache {
        let (w, h) = output;
        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = QUARTERS[usize::from(x >= w / 2) + 2 * usize::from(y >= h / 2)];
                pixels.extend([b, g, r, 255]);
            }
        }
        let scale = rendered.w as f32 / w as f32;
        let card = tuna_wallpaper::card(
            Some((&pixels, w, h)),
            (0, 0, w, h),
            [0; 3],
            rendered.w as u32,
            rendered.h as u32,
            30.0 * scale,
            tuna_wallpaper::Shadow {
                corner: 0.0,
                dy: 4.0 * scale,
                blur: 16.0 * scale,
                spread: 4.0 * scale,
                alpha: 0.2,
            },
        )
        .unwrap();
        let key = (
            String::new(),
            (w as i32, h as i32).into(),
            rendered.w,
            rendered.h,
            0,
            None,
        );
        CardCache::new(key, &card)
    }

    /// One `size` frame of the overview's backdrop and `cards`, as RGBA
    /// rows. `culled` paints it as `draw_scene` does: the backdrop only
    /// where no card names itself opaque, and what a card drawn pixel for
    /// pixel names opaque without blending. Otherwise the backdrop is
    /// painted everywhere and every card blended over it. The target
    /// starts green, as a last frame nothing may show through.
    #[cfg(feature = "drm")]
    fn paint<E: smithay::backend::renderer::element::RenderElement<GlesRenderer>>(
        renderer: &mut GlesRenderer,
        size: Size<i32, Physical>,
        cards: &[E],
        culled: bool,
    ) -> Vec<u8> {
        use crate::occlusion::{draw_planned, Occlusion};
        use smithay::backend::renderer::gles::GlesTexture;
        use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame, Offscreen, Renderer};
        let whole = Rectangle::from_size(size);
        let [r, g, b] = BACKDROP.map(|v| f32::from(v) / 255.0);
        let mut target: GlesTexture = renderer
            .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
            .expect("frame texture");
        let mut bound = renderer.bind(&mut target).expect("bind");
        {
            let mut frame = renderer
                .render(&mut bound, size, Transform::Normal)
                .expect("frame");
            frame
                .clear(Color32F::new(0.0, 1.0, 0.0, 1.0), &[whole])
                .expect("last frame");
            let mut occlusion = Occlusion::new(whole, &[whole]);
            let plan = occlusion.plan(1.0, cards);
            let backdrop = if culled {
                occlusion.uncovered()
            } else {
                vec![whole]
            };
            frame
                .clear(Color32F::new(r, g, b, 1.0), &backdrop)
                .expect("backdrop");
            draw_planned::<GlesRenderer, _>(&mut frame, 1.0, cards, &plan, culled).expect("cards");
            let _ = frame.finish().expect("finish");
        }
        let mapping = renderer
            .copy_framebuffer(
                &bound,
                Rectangle::from_size((size.w, size.h).into()),
                Fourcc::Abgr8888,
            )
            .expect("read back");
        renderer.map_texture(&mapping).expect("map").to_vec()
    }

    /// A flat card of `uri` rendered `w` x `h`, cropped `top` down a
    /// 1280x800 output.
    fn flat_card(uri: &str, w: i32, h: i32, top: i32) -> CardCache {
        let shadow = tuna_wallpaper::Shadow {
            corner: 0.0,
            dy: 1.0,
            blur: 2.0,
            spread: 1.0,
            alpha: 0.2,
        };
        let rendered = tuna_wallpaper::card(
            None,
            (0, 0, 0, 0),
            [1, 2, 3],
            w as u32,
            h as u32,
            2.0,
            shadow,
        )
        .unwrap();
        let key = (uri.to_owned(), (1280, 800).into(), w, h, top, None);
        CardCache::new(key, &rendered)
    }

    /// What the cache holds follows from what was drawn, not from the
    /// order the workers finish in. At a fractional scale the picker alone
    /// has four sizes (each card as the transition rounds it and as it
    /// rests): prepared in either order, drawn through an open, a rest
    /// and a morph to the app grid, the cache keeps the render the morph
    /// scales when the grid's two small renders arrive.
    #[test]
    fn the_cache_gives_up_the_render_unused_longest_whatever_order_workers_finish() {
        let size = |c: &CardCache| (c.rendered().w, c.rendered().h);
        let draw = |cards: &mut Vec<CardCache>, w: i32, h: i32| {
            let index = cards.iter().position(|c| size(c) == (w, h)).unwrap();
            touch(cards, index);
        };
        let grid = flat_card("a", 19, 11, 40).key;
        let mut held = Vec::new();
        for prepared in [
            [(92, 55), (87, 52), (91, 55), (86, 52)],
            [(86, 52), (91, 55), (87, 52), (92, 55)],
        ] {
            let mut cards = Vec::new();
            for (w, h) in prepared {
                cache_card(&mut cards, flat_card("a", w, h, 40));
            }
            // Opening: both cards at their transition sizes; at rest.
            draw(&mut cards, 92, 55);
            draw(&mut cards, 87, 52);
            draw(&mut cards, 91, 55);
            draw(&mut cards, 86, 52);
            // Into the app grid: both cards scale the largest render.
            for _ in 0..2 {
                let largest = largest_render(&cards, &grid).unwrap();
                assert_eq!(size(&cards[largest]), (92, 55));
                touch(&mut cards, largest);
            }
            cache_card(&mut cards, flat_card("a", 19, 11, 40));
            cache_card(&mut cards, flat_card("a", 18, 10, 40));
            let largest = largest_render(&cards, &grid).unwrap();
            assert_eq!(size(&cards[largest]), (92, 55), "{prepared:?}");
            let mut sizes: Vec<_> = cards.iter().map(size).collect();
            sizes.sort_unstable();
            held.push(sizes);
        }
        assert_eq!(held[0], held[1]);
        assert_eq!(held[0], [(18, 10), (19, 11), (86, 52), (92, 55)]);
    }

    /// A card whose settled size is small (the app grid's) is drawn,
    /// while it shrinks or grows, from the picker-sized render the cache
    /// already holds of the same picture.
    #[test]
    fn transition_frames_scale_the_largest_render_cached_of_the_picture() {
        let cards = [
            flat_card("a", 92, 55, 32),
            flat_card("a", 19, 11, 32),
            flat_card("a", 120, 72, 40),
            flat_card("b", 200, 120, 32),
        ];
        let small = cards[1].key.clone();
        let size = |index: usize, cards: &[CardCache]| {
            (cards[index].rendered().w, cards[index].rendered().h)
        };
        let chosen = largest_render(&cards, &small).unwrap();
        assert_eq!(size(chosen, &cards), (92, 55));
        // Alone in the cache, the card's own render.
        let chosen = largest_render(&cards[1..], &small).unwrap();
        assert_eq!(size(chosen, &cards[1..]), (19, 11));
        // Never another picture's, or another crop of this one.
        let key = ("c".to_owned(), (1280, 800).into(), 19, 11, 32, None);
        assert!(largest_render(&cards, &key).is_none());
        let key = ("a".to_owned(), (1280, 800).into(), 19, 11, 24, None);
        assert!(largest_render(&cards, &key).is_none());
    }

    /// #1106: a transition frame draws the whole settled card scaled into
    /// the card's rectangle of that frame, so each quarter of the desktop
    /// fills its quarter of the card out to the card's far corner. Drawn
    /// unscaled from the buffer's top-left corner, a grown card ended
    /// short of its rectangle and a shrunk one showed only the corner.
    #[cfg(feature = "drm")]
    #[test]
    fn a_transition_frame_scales_the_whole_card_into_its_rectangle() {
        use smithay::backend::renderer::element::Element;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("card GL test skipped: no surfaceless EGL");
            return;
        };
        let frame = Size::<i32, Physical>::from((400, 240));
        let rendered = Size::<i32, Physical>::from((240, 144));
        let cache = quartered_card((400, 240), rendered);
        let whole = Rectangle::from_size(
            (
                f64::from(rendered.w + 2 * cache.margin),
                f64::from(rendered.h + 2 * cache.margin),
            )
                .into(),
        );
        for card in [
            // Settled, grown toward the desktop (the overview opening or
            // closing) and shrunk.
            Rectangle::new((80, 48).into(), rendered),
            Rectangle::new((20, 12).into(), (360, 216).into()),
            Rectangle::new((140, 84).into(), (120, 72).into()),
        ] {
            let cards = [cache.element(&mut renderer, card, 1.0).unwrap()];
            let pixels = paint(&mut renderer, frame, &cards, true);
            let at = |x: i32, y: i32| {
                let i = ((y * frame.w + x) * 4) as usize;
                [pixels[i], pixels[i + 1], pixels[i + 2]]
            };
            let (w, h) = (card.size.w, card.size.h);
            // Within each quarter: beside the card's corner (inside its
            // rounding) and beside the card's middle.
            let (dx, dy) = (w / 16, h / 16);
            for (quarter, colour) in QUARTERS.iter().enumerate() {
                let (right, low) = (quarter % 2 == 1, quarter / 2 == 1);
                let xs = if right {
                    [w - 1 - dx, w / 2 + dx]
                } else {
                    [dx, w / 2 - 1 - dx]
                };
                let ys = if low {
                    [h - 1 - dy, h / 2 + dy]
                } else {
                    [dy, h / 2 - 1 - dy]
                };
                for (x, y) in xs.into_iter().zip(ys) {
                    let got = at(card.loc.x + x, card.loc.y + y);
                    assert!(
                        got.iter().zip(colour).all(|(a, b)| a.abs_diff(*b) <= 2),
                        "{card:?}: quarter {quarter} at +{x},+{y} is {got:?}, not {colour:?}"
                    );
                }
            }
            // The card ends where its rectangle does: only its shadow
            // darkens the backdrop beside it.
            for (x, y) in [(-2, h / 2), (w + 1, h / 2), (w / 2, -2), (w / 2, h + 1)] {
                let got = at(card.loc.x + x, card.loc.y + y);
                assert!(
                    got.iter().zip(BACKDROP).all(|(a, b)| *a <= b),
                    "{card:?}: beside the card at +{x},+{y} is {got:?}"
                );
            }
            assert_eq!(cards[0].src(), whole, "{card:?} samples the whole buffer");
        }
    }

    /// #1111: the card's corner is clipped to the frame's radius, in
    /// output pixels whatever size the card is drawn, over a shadow of
    /// its own size, and what it names opaque hides only what it covers.
    #[cfg(feature = "drm")]
    #[test]
    fn cards_clip_to_the_frames_radius_over_an_unscaled_shadow() {
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("card GL test skipped: no surfaceless EGL");
            return;
        };
        let program = crate::overview_card::program(&mut renderer).expect("clip shader compiles");
        let gains = crate::night_light::ColorGains {
            red: 1.0,
            green: 1.0,
            blue: 1.0,
        };
        let tint = crate::wellbeing_effects::FrameColor::night_light(&mut renderer, Some(gains))
            .expect("tint");
        assert!(tint.clip_program.is_some(), "tinted clip shader compiles");
        let frame = Size::<i32, Physical>::from((400, 300));
        let cache = quartered_card((400, 240), (240, 144).into());
        let mut shadow = Vec::new();
        for (w, h) in [(240, 144), (320, 192)] {
            let card = Rectangle::new((40, 50).into(), (w, h).into());
            for radius in [0.0, 30.0] {
                let clip = Clip {
                    program: program.clone(),
                    radius,
                    alpha: 1.0,
                };
                let mut elements = vec![cache.picture(&mut renderer, card, clip).unwrap()];
                let template = ShadowBuffer::at(&mut shadow, 1.0);
                elements.extend(template.elements(&mut renderer, card, 1.0, 1.0));
                let culled = paint(&mut renderer, frame, &elements, true);
                let blended = paint(&mut renderer, frame, &elements, false);
                assert!(
                    culled == blended,
                    "{card:?} radius {radius}: opaque regions"
                );
                let at = |x: i32, y: i32| {
                    let i = ((y * frame.w + x) * 4) as usize;
                    [culled[i], culled[i + 1], culled[i + 2]]
                };
                // 5 px in from the corner: the picture square, the
                // shadowed backdrop rounded by 30.
                let corner = at(45, 55);
                if radius == 0.0 {
                    assert_eq!(corner, QUARTERS[0], "{card:?}");
                } else {
                    assert!(corner[0] < BACKDROP[0], "{card:?}: {corner:?}");
                }
                // 9 px in from the corner along the diagonal is inside
                // a 30 px arc.
                assert_eq!(at(40 + 10, 50 + 10), QUARTERS[0], "{card:?}");
                // The shadow darkens 10 px below the card and is gone
                // past its 25 px margin, at either size.
                assert!(at(40 + w / 2, 50 + h + 10)[0] < BACKDROP[0], "{card:?}");
                assert_eq!(at(40 + w / 2, 50 + h + 26), BACKDROP, "{card:?}");
                assert_eq!(at(40 - 27, 50 + h / 2), BACKDROP, "{card:?}");
            }
        }
    }

    /// Outputs at different scales take turns on the one cache: each
    /// keeps its template, so its shadow elements keep their identity
    /// and a settled overview stays undamaged.
    #[cfg(feature = "drm")]
    #[test]
    fn each_output_scale_keeps_its_shadow_template() {
        use smithay::backend::renderer::element::Element as _;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("card GL test skipped: no surfaceless EGL");
            return;
        };
        let card = Rectangle::new((40, 50).into(), (240, 144).into());
        let mut shadows = Vec::new();
        let mut ids = |scale: f64| {
            ShadowBuffer::at(&mut shadows, scale)
                .elements(&mut renderer, card, scale, 1.0)
                .iter()
                .map(|element| element.id().clone())
                .collect::<Vec<_>>()
        };
        let one = ids(1.0);
        let two = ids(2.0);
        assert_eq!(one.len(), 8);
        assert_ne!(one, two);
        assert_eq!(ids(1.0), one, "scale 1 was rebuilt");
        assert_eq!(ids(2.0), two, "scale 2 was rebuilt");
        // Scales that come and go do not pile up.
        for step in 0..40 {
            ShadowBuffer::at(&mut shadows, 1.0 + f64::from(step) * 0.05);
        }
        assert!(shadows.len() <= 8, "{} templates", shadows.len());
    }

    /// #503's opaque rectangles hold for a scaled card: a frame painted
    /// with the backdrop left out under them is, pixel for pixel, the
    /// frame with the backdrop everywhere and the card blended over it,
    /// at every size from under the app grid's small card (a fifth of the
    /// picker's, whose render it is scaled from) to the whole desktop.
    #[cfg(feature = "drm")]
    #[test]
    fn a_scaled_card_hides_only_backdrop_it_covers() {
        use smithay::backend::renderer::element::Element;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("card GL test skipped: no surfaceless EGL");
            return;
        };
        let frame = Size::<i32, Physical>::from((400, 240));
        let rendered = Size::<i32, Physical>::from((240, 144));
        let cache = quartered_card((400, 240), rendered);
        for step in 0..=36 {
            // 40x24 (a sixth of the rendered size) up to 400x240, at
            // origins that leave the scaled shadow margin off whole pixels.
            let (w, h) = (40 + 10 * step, 24 + 6 * step);
            let card = Rectangle::new(((400 - w) / 2, (240 - h) / 3).into(), (w, h).into());
            let element = cache.element(&mut renderer, card, 1.0).unwrap();
            let named: i32 = element
                .opaque_regions(1.0.into())
                .iter()
                .map(|r| r.size.w * r.size.h)
                .sum();
            assert!(
                named > w * h / 2,
                "{card:?} names most of itself opaque: {named}"
            );
            let cards = [element];
            let culled = paint(&mut renderer, frame, &cards, true);
            let blended = paint(&mut renderer, frame, &cards, false);
            let differing = culled
                .as_chunks::<4>()
                .0
                .iter()
                .zip(blended.as_chunks::<4>().0)
                .position(|(a, b)| a != b);
            assert_eq!(
                differing.map(|i| (i as i32 % frame.w, i as i32 / frame.w)),
                None,
                "{card:?} differs at this pixel"
            );
        }
    }

    /// The same at the sizes of a 1280x800 output: the picker's render
    /// at scales 1, 1.25 and 1.5 (the bar is 32, 40 and 48 output pixels,
    /// so the card is 553, 548 and 541 tall) scaled to the app grid's
    /// small cards, to frames of the morph between them and to the whole
    /// work area, at the odd origins a fractional scale rounds to.
    #[cfg(feature = "drm")]
    #[test]
    fn a_picker_render_scaled_to_the_app_grid_hides_only_backdrop_it_covers() {
        use smithay::backend::renderer::element::Element;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("card GL test skipped: no surfaceless EGL");
            return;
        };
        let frame = Size::<i32, Physical>::from((1280, 800));
        for rendered in [(922, 553), (921, 548), (922, 541)] {
            let cache = quartered_card((1280, 800), rendered.into());
            for (x, y, w, h) in [
                (436, 102, 192, 115),
                (431, 103, 195, 115),
                (661, 106, 183, 108),
                (296, 83, 535, 317),
                (450, 112, 463, 274),
                (144, 66, 940, 564),
                (0, 40, 1280, 760),
            ] {
                let card = Rectangle::new((x, y).into(), (w, h).into());
                let cards = [cache.element(&mut renderer, card, 1.0).unwrap()];
                assert!(
                    !cards[0].opaque_regions(1.0.into()).is_empty(),
                    "{rendered:?} at {card:?} names something opaque"
                );
                let culled = paint(&mut renderer, frame, &cards, true);
                let blended = paint(&mut renderer, frame, &cards, false);
                let differing = culled
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(blended.as_chunks::<4>().0)
                    .position(|(a, b)| a != b);
                assert_eq!(
                    differing.map(|i| (i as i32 % frame.w, i as i32 / frame.w)),
                    None,
                    "{rendered:?} at {card:?} differs at this pixel"
                );
            }
        }
    }

    #[test]
    fn uri_to_path_accepts_absolute_file_uris() {
        assert_eq!(
            wallpaper_uri_to_path("file:///tmp/wall.png"),
            Some(PathBuf::from("/tmp/wall.png"))
        );
        // The drop file carries a trailing newline; URIs trim clean.
        assert_eq!(
            wallpaper_uri_to_path("  file:///tmp/wall.png\n"),
            Some(PathBuf::from("/tmp/wall.png"))
        );
    }

    #[test]
    fn file_uris_decode_filename_bytes_once() {
        assert_eq!(
            wallpaper_uri_to_path("file:///tmp/my%20caf%C3%A9%20%2520.png"),
            Some(PathBuf::from("/tmp/my café %20.png"))
        );
        assert_eq!(
            wallpaper_uri_to_path("file://localhost/tmp/my%23photo%3F.png"),
            Some(PathBuf::from("/tmp/my#photo?.png"))
        );
        assert_eq!(
            wallpaper_uri_to_path("file:///tmp/image.png?query#fragment"),
            Some(PathBuf::from("/tmp/image.png"))
        );
        assert_eq!(
            wallpaper_uri_to_path("file:///tmp/image%FF.png"),
            Some(PathBuf::from(OsString::from_vec(
                b"/tmp/image\xff.png".to_vec()
            )))
        );
    }

    #[test]
    fn file_uris_reject_invalid_escapes_and_foreign_authorities() {
        for uri in [
            "file:///tmp/invalid%.png",
            "file:///tmp/invalid%2.png",
            "file:///tmp/invalid%GG.png",
            "file:///tmp/null%00.png",
            "file:///tmp/escaped%2fseparator.png",
            "file://remote/tmp/image.png",
            "file://user@localhost/tmp/image.png",
        ] {
            assert_eq!(wallpaper_uri_to_path(uri), None, "{uri}");
        }
    }

    #[test]
    fn uri_to_path_rejects_non_file_uris() {
        for uri in [
            "",
            "   ",
            "garbage",
            "http://example.com/wall.png",
            "resource:///org/example/wall.png",
            "file://relative/path.png",
            "file://",
        ] {
            assert_eq!(
                wallpaper_uri_to_path(uri),
                None,
                "uri {uri:?} is not a file"
            );
        }
    }

    #[test]
    fn primary_colors_parse_like_gnome() {
        assert_eq!(
            parse_color("#023c88"),
            Some([2.0 / 255.0, 60.0 / 255.0, 136.0 / 255.0])
        );
        assert_eq!(parse_color(" #FFFFFF\n"), Some([1.0, 1.0, 1.0]));
        assert_eq!(parse_color("023c88"), None);
        assert_eq!(parse_color("#023c8"), None);
        assert_eq!(parse_color("#zz3c88"), None);
    }

    #[test]
    fn load_wallpaper_is_none_for_missing_or_undecodable_files() {
        let output = Size::<i32, Logical>::from((64, 64));
        assert!(load_wallpaper("", output).is_none());
        assert!(load_wallpaper("http://example.com/wall.png", output).is_none());
        assert!(
            load_wallpaper("file:///definitely/missing/tuna-test-wallpaper.png", output).is_none()
        );
        let dir = tempfile::TempDir::new().expect("tempdir");
        let junk = dir.path().join("junk.png");
        std::fs::write(&junk, b"not an image at all").expect("write junk");
        let uri = format!("file://{}", junk.display());
        assert!(load_wallpaper(&uri, output).is_none());
    }

    /// Checkerboard PNG so the decode path sees real pixels, not a
    /// solid fill that could hide a broken scale.
    fn checker_png(path: &std::path::Path, w: u32, h: u32) {
        let mut image = image::RgbaImage::new(w, h);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let on = (x / 8 + y / 8) % 2 == 0;
            *pixel = image::Rgba(if on {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            });
        }
        image.save(path).expect("write test png");
    }

    #[test]
    fn drop_file_round_trip_decodes_to_exact_output_size() {
        let _lock = RUNTIME_DIR_LOCK.lock().expect("test lock");
        let dir = tempfile::TempDir::new().expect("tempdir");
        let _runtime = RuntimeDirGuard::point_at(dir.path());
        assert_eq!(
            wallpaper_drop_path(),
            dir.path().join(WALLPAPER_FILE),
            "drop path follows XDG_RUNTIME_DIR"
        );

        let png = dir.path().join("wall.png");
        checker_png(&png, 96, 64);
        let uri = format!("file://{}", png.display());
        std::fs::write(dir.path().join(WALLPAPER_FILE), format!("{uri}\n")).expect("drop uri");

        // `element` re-reads this same one-line file every frame; read
        // it back the same way and decode for a small output.
        let read_back = std::fs::read_to_string(wallpaper_drop_path())
            .map(|text| text.trim().to_owned())
            .expect("drop file reads back");
        assert_eq!(read_back, uri);
        let output = Size::<i32, Logical>::from((48, 32));
        let pixels = load_wallpaper(&read_back, output).expect("real png decodes");
        assert_eq!(pixels.len(), 48 * 32 * 4, "ARGB8888 pixels at output size");
        // A red/blue checker scaled to 48x32 cannot be a flat fill.
        let (chunks, _) = pixels.as_chunks::<4>();
        let distinct: std::collections::HashSet<&[u8]> =
            chunks.iter().map(|px| px.as_slice()).collect();
        assert!(
            distinct.len() > 1,
            "decoded pixels vary with the source checker"
        );
    }

    #[test]
    fn escaped_wallpaper_selects_real_pixels_without_double_decoding() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let picture = dir.path().join("my café %20.png");
        checker_png(&picture, 32, 32);
        image::RgbaImage::from_pixel(32, 32, image::Rgba([0, 255, 0, 255]))
            .save(dir.path().join("my café  .png"))
            .expect("write double-decode decoy");
        let uri = format!("file://{}/my%20caf%C3%A9%20%2520.png", dir.path().display());
        let pixels = load_wallpaper(&uri, (32, 32).into()).expect("escaped real image decodes");
        assert_eq!(
            &pixels[..4],
            &[0, 0, 255, 255],
            "first checker pixel is red, not decoy green"
        );
        assert_eq!(
            &pixels[8 * 4..9 * 4],
            &[255, 0, 0, 255],
            "second checker tile is blue"
        );
    }

    /// One source image covers two output sizes (multi-monitor): each
    /// crop fills its own output exactly — cover, never stretch — so a
    /// 1280x800 panel and a 1920x1080 sibling each get full-bleed
    /// ARGB8888 pixels at their own dimensions.
    #[test]
    fn load_wallpaper_covers_two_output_sizes_with_exact_dims() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let png = dir.path().join("wall.png");
        checker_png(&png, 96, 64);
        let uri = format!("file://{}", png.display());
        for (w, h) in [(48, 32), (64, 64)] {
            let output = Size::<i32, Logical>::from((w, h));
            let pixels = load_wallpaper(&uri, output).expect("real png decodes");
            assert_eq!(
                pixels.len(),
                (w * h * 4) as usize,
                "cover fills {w}x{h} exactly"
            );
            // A red/blue checker at any cover size cannot be a flat
            // fill: bars would mean stretch, one tone would mean crop
            // failure.
            let (chunks, _) = pixels.as_chunks::<4>();
            let distinct: std::collections::HashSet<&[u8]> =
                chunks.iter().map(|px| px.as_slice()).collect();
            assert!(
                distinct.len() > 1,
                "decoded pixels vary with the source checker at {w}x{h}"
            );
        }
    }
    fn test_geometry() -> Geometry {
        Geometry {
            physical: [8, 8],
            origin: [0, 0],
            desktop: [0, 0, 8, 8],
            scale_bits: 1.0f64.to_bits(),
        }
    }
    #[test]
    fn no_picture_desktop_and_lock_do_not_schedule_ignored_source_observations() {
        let _lock = RUNTIME_DIR_LOCK.lock().expect("runtime lock");
        let dir = tempfile::TempDir::new().unwrap();
        let _runtime = RuntimeDirGuard::point_at(dir.path());
        let picture = PictureSettings {
            placement: tuna_background::Placement::None,
            shading: tuna_background::Shading::Horizontal,
            primary: [240, 0, 0],
            secondary: [0, 0, 240],
        };
        let metadata = serde_json::to_string(&BackgroundMetadata {
            version: 1,
            desktop: picture,
            lock: picture,
        })
        .unwrap();
        let mut wallpaper = Wallpaper::new();
        let mut previous = None;
        for uri in [
            "file:///ignored-source-a.png",
            "file:///ignored-source-b.xml",
        ] {
            std::fs::write(
                wallpaper_drop_path(),
                format!("{uri}\n#023c88\n#3584e4\n{uri}\n{metadata}\n"),
            )
            .unwrap();
            for lock in [false, true] {
                let key = wallpaper
                    .refresh_picture((8, 8).into(), lock, test_geometry())
                    .expect("NONE accepts metadata immediately without a source observation");
                assert!(wallpaper.identity_pending.is_empty());
                assert!(wallpaper.identities.is_empty());
                assert!(!key.contains("ignored-source"));
                if let Some(previous) = previous.as_ref() {
                    assert_eq!(&key, previous);
                }
                previous = Some(key);
            }
        }
    }

    /// #503: a watched drop file is read when its change is reported, not
    /// at every refresh; without a watch every refresh still reads it.
    #[test]
    fn a_watched_drop_file_is_read_again_only_when_it_changes() {
        let _lock = RUNTIME_DIR_LOCK.lock().expect("runtime lock");
        let dir = tempfile::TempDir::new().unwrap();
        let _runtime = RuntimeDirGuard::point_at(dir.path());
        let publish = |primary: [u8; 3]| {
            let picture = PictureSettings {
                placement: tuna_background::Placement::None,
                shading: tuna_background::Shading::Horizontal,
                primary,
                secondary: [0, 0, 240],
            };
            let metadata = serde_json::to_string(&BackgroundMetadata {
                version: 1,
                desktop: picture,
                lock: picture,
            })
            .unwrap();
            std::fs::write(
                wallpaper_drop_path(),
                format!("\n#023c88\n#3584e4\n\n{metadata}\n"),
            )
            .unwrap();
        };
        let refresh = |wallpaper: &mut Wallpaper| wallpaper.refresh((8, 8).into(), test_geometry());

        // Unwatched (no inotify, or a state document in the runtime dir):
        // every refresh reads the file, as it always did.
        let mut unwatched = Wallpaper::new();
        publish([240, 0, 0]);
        let red = refresh(&mut unwatched).expect("the drop names a colour");
        publish([0, 240, 0]);
        let green = refresh(&mut unwatched).expect("the drop names a colour");
        assert_ne!(red, green, "an unwatched drop is read at every refresh");

        // Watched: the first refresh reads it. A rewrite nobody reported
        // shows that later refreshes do not touch the file.
        let mut watched = Wallpaper::new();
        watched.watch_drop();
        assert_eq!(refresh(&mut watched).as_ref(), Some(&green));
        publish([0, 0, 240]);
        for _ in 0..3 {
            assert_eq!(
                refresh(&mut watched).as_ref(),
                Some(&green),
                "no change was reported, so the file is not read"
            );
        }
        // The reported change is read at the next refresh.
        watched.drop_changed();
        let blue = refresh(&mut watched).expect("the drop names a colour");
        assert_ne!(blue, green);

        // A removed drop is no picture once its removal is reported, and a
        // new one shows once that is.
        std::fs::remove_file(wallpaper_drop_path()).unwrap();
        assert_eq!(refresh(&mut watched).as_ref(), Some(&blue));
        watched.drop_changed();
        assert!(refresh(&mut watched).is_none());
        publish([240, 0, 0]);
        assert!(refresh(&mut watched).is_none());
        watched.drop_changed();
        assert_eq!(refresh(&mut watched), Some(red));
    }

    #[test]
    fn no_picture_render_cache_tracks_real_color_shading_and_geometry() {
        let _lock = RUNTIME_DIR_LOCK.lock().expect("runtime lock");
        let dir = tempfile::TempDir::new().unwrap();
        let _runtime = RuntimeDirGuard::point_at(dir.path());
        let mut picture = PictureSettings {
            placement: tuna_background::Placement::None,
            shading: tuna_background::Shading::Horizontal,
            primary: [240, 0, 0],
            secondary: [0, 0, 240],
        };
        let mut wallpaper = Wallpaper::new();
        let publish = |picture: PictureSettings| {
            let metadata = serde_json::to_string(&BackgroundMetadata {
                version: 1,
                desktop: picture,
                lock: picture,
            })
            .unwrap();
            std::fs::write(
                wallpaper_drop_path(),
                format!(
                    "file:///ignored.png\n#023c88\n#3584e4\nfile:///ignored-lock.png\n{metadata}\n"
                ),
            )
            .unwrap();
        };
        let render = |wallpaper: &mut Wallpaper, geometry: Geometry| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                let key = wallpaper
                    .refresh_picture((8, 8).into(), true, geometry)
                    .unwrap();
                assert!(wallpaper.identity_pending.is_empty());
                if let Some(pixels) = wallpaper
                    .loaded
                    .iter()
                    .find(|item| item.uri == key)
                    .and_then(|item| item.pixels.clone())
                {
                    return (key, pixels);
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "pure gradient worker did not complete"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        publish(picture);
        let (horizontal_key, horizontal) = render(&mut wallpaper, test_geometry());
        assert_eq!(&horizontal[..4], &[0, 0, 240, 255]);
        assert_eq!(&horizontal[7 * 4..8 * 4], &[240, 0, 0, 255]);
        picture.shading = tuna_background::Shading::Vertical;
        publish(picture);
        let (vertical_key, vertical) = render(&mut wallpaper, test_geometry());
        assert_ne!(horizontal_key, vertical_key);
        assert_eq!(&vertical[7 * 4..8 * 4], &[0, 0, 240, 255]);
        assert_eq!(&vertical[56 * 4..57 * 4], &[240, 0, 0, 255]);
        picture.primary = [0, 240, 0];
        publish(picture);
        let (color_key, color) = render(&mut wallpaper, test_geometry());
        assert_ne!(vertical_key, color_key);
        assert_eq!(&color[..4], &[0, 240, 0, 255]);
        let mut geometry = test_geometry();
        geometry.origin = [8, 0];
        geometry.desktop = [0, 0, 16, 8];
        let (geometry_key, _) = render(&mut wallpaper, geometry);
        assert_ne!(color_key, geometry_key);
    }

    /// #365: the lock screen draws `org.gnome.desktop.screensaver`'s
    /// placement, shading and colours, whatever the desktop's are.
    #[test]
    fn the_lock_background_paints_its_own_settings_not_the_desktops() {
        let _lock = RUNTIME_DIR_LOCK.lock().expect("runtime lock");
        let dir = tempfile::TempDir::new().unwrap();
        let _runtime = RuntimeDirGuard::point_at(dir.path());
        let metadata = serde_json::to_string(&BackgroundMetadata {
            version: 1,
            desktop: PictureSettings {
                placement: tuna_background::Placement::Zoom,
                shading: tuna_background::Shading::Solid,
                primary: [255, 0, 255],
                secondary: [255, 0, 255],
            },
            lock: PictureSettings {
                placement: tuna_background::Placement::None,
                shading: tuna_background::Shading::Horizontal,
                primary: [255, 0, 0],
                secondary: [0, 0, 255],
            },
        })
        .unwrap();
        std::fs::write(
            wallpaper_drop_path(),
            format!("file:///desktop.png\n#ff00ff\n#3584e4\nfile:///lock.png\n{metadata}\n"),
        )
        .unwrap();
        let mut wallpaper = Wallpaper::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let pixels = loop {
            let ready = wallpaper
                .refresh_picture((8, 8).into(), true, test_geometry())
                .and_then(|key| wallpaper.loaded.iter().find(|item| item.uri == key))
                .and_then(|item| item.pixels.clone());
            if let Some(pixels) = ready {
                break pixels;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the lock background was not drawn"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        // ARGB8888 is blue first: red on the left, blue on the right.
        assert_eq!(&pixels[..4], &[0, 0, 255, 255]);
        assert_eq!(&pixels[7 * 4..8 * 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn invalid_metadata_never_selects_the_legacy_zoom_path() {
        let _lock = RUNTIME_DIR_LOCK.lock().expect("runtime lock");
        let dir = tempfile::TempDir::new().unwrap();
        let _runtime = RuntimeDirGuard::point_at(dir.path());
        for metadata in [
            "{}",
            "{not-json}",
            "{\"version\":2,\"desktop\":{},\"lock\":{}}",
        ] {
            std::fs::write(
                wallpaper_drop_path(),
                format!("file:///tmp/image.png\n#023c88\n#3584e4\n\n{metadata}\n"),
            )
            .unwrap();
            assert!(Wallpaper::new()
                .refresh((8, 8).into(), test_geometry())
                .is_none());
        }
    }
    #[test]
    fn static_metadata_and_file_replacement_change_all_render_keys() {
        let _lock = RUNTIME_DIR_LOCK.lock().expect("runtime lock");
        let dir = tempfile::TempDir::new().unwrap();
        let _runtime = RuntimeDirGuard::point_at(dir.path());
        let path = dir.path().join("source.png");
        checker_png(&path, 16, 16);
        let uri = format!("file://{}", path.display());
        let mut m = BackgroundMetadata {
            version: 1,
            desktop: PictureSettings::default(),
            lock: PictureSettings {
                placement: tuna_background::Placement::Centered,
                ..PictureSettings::default()
            },
        };
        let publish = |m: &BackgroundMetadata| {
            std::fs::write(
                wallpaper_drop_path(),
                format!(
                    "{uri}\n#023c88\n#3584e4\n{uri}\n{}\n",
                    serde_json::to_string(m).unwrap()
                ),
            )
            .unwrap()
        };
        publish(&m);
        let mut wallpaper = Wallpaper::new();
        let wait_key = |wallpaper: &mut Wallpaper, previous: Option<&str>| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                if let Some(key) = wallpaper.refresh((8, 8).into(), test_geometry()) {
                    if previous != Some(key.as_str()) {
                        break key;
                    }
                }
                assert!(
                    std::time::Instant::now() < end,
                    "asynchronous identity observation did not complete"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let initial = wait_key(&mut wallpaper, None);
        let locked = wallpaper
            .refresh_picture((8, 8).into(), true, test_geometry())
            .unwrap();
        assert_ne!(
            initial, locked,
            "independent lock placement must not reuse desktop pixels"
        );
        m.desktop.shading = tuna_background::Shading::Horizontal;
        publish(&m);
        let changed = wallpaper.refresh((8, 8).into(), test_geometry()).unwrap();
        assert_ne!(
            initial, changed,
            "same URI and dimensions cannot mask metadata changes"
        );
        let replacement = dir.path().join("replacement.png");
        checker_png(&replacement, 16, 16);
        std::fs::rename(replacement, &path).unwrap();
        assert_ne!(
            changed,
            wait_key(&mut wallpaper, Some(&changed)),
            "replacement inode must invalidate cached pixels even for same dimensions/content"
        );
    }
    #[test]
    fn static_cache_persists_raster_decodes_but_never_failed_fallbacks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cache");
        let load = |path: &std::path::Path| {
            let uri = format!("file://{}", path.display());
            let identity = FileIdentity::for_uri(&uri);
            load_static_wallpaper(
                &uri,
                PictureSettings::default(),
                test_geometry(),
                identity,
                Some(&root),
            )
            .expect("a failed decode still renders the colour fallback")
        };
        // A raster signature with no image, and malformed vector markup.
        let broken = dir.path().join("broken.png");
        std::fs::write(&broken, b"\x89PNG\r\n\x1a\n").unwrap();
        let vector = dir.path().join("vector.svg");
        std::fs::write(&vector, "<svg xmlns='http://www.w3.org/2000/svg'").unwrap();
        for path in [&broken, &vector] {
            assert_eq!(load(path).len(), 8 * 8 * 4);
            assert!(
                !root.exists() || std::fs::read_dir(&root).unwrap().next().is_none(),
                "{} fallback must not outlive its failed decode",
                path.display()
            );
        }
        let good = dir.path().join("good.png");
        checker_png(&good, 16, 16);
        let first = load(&good);
        let entries = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 1, "an actual raster decode is persisted");
        // A later session reads the persisted render instead of decoding.
        let marker = vec![7u8; first.len()];
        std::fs::write(&entries[0], &marker).unwrap();
        assert_eq!(load(&good), marker);
    }

    #[test]
    fn xml_reference_replacement_changes_epoch_and_rejects_stale_worker() {
        let dir = tempfile::tempdir().unwrap();
        let picture = dir.path().join("frame.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([240, 0, 0, 255]))
            .save(&picture)
            .unwrap();
        let xml = dir.path().join("timeline.xml");
        let document = format!(
            "<background><static><duration>4</duration><file>{}</file></static></background>",
            picture.display()
        );
        std::fs::write(&xml, &document).unwrap();
        let uri = format!("file://{}", xml.display());
        let original = SourceObservation::observe(&uri);
        let sample = original
            .timeline
            .as_ref()
            .unwrap()
            .sample(100.0, [8, 8])
            .unwrap();
        // Replace owned fixture files so identity changes even within one timestamp tick.
        let replacement_picture = dir.path().join("replacement.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 240, 255]))
            .save(&replacement_picture)
            .unwrap();
        std::fs::rename(&replacement_picture, &picture).unwrap();
        let changed = SourceObservation::observe(&uri);
        assert_eq!(original.identity, changed.identity);
        assert_ne!(
            original.generation, changed.generation,
            "same XML URI must observe changed referenced-image identity"
        );
        assert!(
            load_animation_wallpaper(
                &uri,
                original.identity.clone(),
                sample.clone(),
                original.references.clone(),
                PictureSettings::default(),
                test_geometry(),
                &BackgroundCaches::default()
            )
            .is_none(),
            "stale source worker cannot publish old image identity"
        );
        let replacement_xml = dir.path().join("replacement.xml");
        std::fs::write(
            &replacement_xml,
            document.replace("<duration>4", "<duration>8"),
        )
        .unwrap();
        std::fs::rename(&replacement_xml, &xml).unwrap();
        assert!(
            load_animation_wallpaper(
                &uri,
                changed.identity,
                sample,
                changed.references,
                PictureSettings::default(),
                test_geometry(),
                &BackgroundCaches::default()
            )
            .is_none(),
            "stale XML worker cannot publish after descriptor replacement"
        );
        let svg = dir.path().join("image.svg");
        std::fs::write(&svg, "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        assert!(
            !SourceObservation::observe(&format!("file://{}", svg.display())).xml,
            "SVG must not claim slideshow support"
        );
        std::fs::write(&xml, "<!DOCTYPE background [<!ENTITY a 'x'>]><background/>").unwrap();
        let invalid = SourceObservation::observe(&uri);
        assert!(invalid.xml && invalid.timeline.is_none());
    }

    #[test]
    fn slideshow_sample_due_on_interval_resume_and_clock_step_only() {
        // Same wall and monotonic progress inside the step: retained.
        assert!(!sample_due(1000.0, 10.0, 56.0, 1010.0));
        // Sub-second slew is not a clock step.
        assert!(!sample_due(1000.0, 10.0, 56.0, 1010.9));
        // The GNOME step interval elapsed.
        assert!(sample_due(1000.0, 56.0, 56.0, 1056.0));
        // Suspend: an hour of wall time, CLOCK_MONOTONIC stood still.
        assert!(sample_due(1000.0, 0.5, 56.0, 4600.5));
        // Wall clock stepped backwards.
        assert!(sample_due(1000.0, 0.5, 56.0, 400.5));
    }

    #[test]
    fn slideshow_refresh_resamples_after_suspend_and_clock_steps() {
        let _lock = RUNTIME_DIR_LOCK.lock().expect("runtime lock");
        let dir = tempfile::TempDir::new().unwrap();
        let _runtime = RuntimeDirGuard::point_at(dir.path());
        let frame = dir.path().join("frame.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([240, 0, 0, 255]))
            .save(&frame)
            .unwrap();
        let xml = dir.path().join("timeline.xml");
        // Without a start time the slides count from the Unix epoch: end the
        // first one half an hour from now, whatever the time of day.
        let first = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 1800;
        std::fs::write(
            &xml,
            format!(
                "<background><static><duration>{first}</duration><file>{0}</file></static>\
                 <static><duration>3600</duration><file>{0}</file></static></background>",
                frame.display()
            ),
        )
        .unwrap();
        std::fs::write(
            wallpaper_drop_path(),
            format!("file://{}\n#023c88\n#3584e4\n", xml.display()),
        )
        .unwrap();
        let mut wallpaper = Wallpaper::new();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while wallpaper.animation_samples.is_empty() {
            wallpaper.refresh((8, 8).into(), test_geometry());
            assert!(
                std::time::Instant::now() < end,
                "slideshow observation did not complete"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // A sentinel marks the retained sample; only a re-sample replaces it.
        let mark = |wallpaper: &mut Wallpaper, wall_shift: f64| {
            let retained = &mut wallpaper.animation_samples[0];
            retained.sample.slide = usize::MAX;
            retained.sampled_wall += wall_shift;
        };
        let resampled = |wallpaper: &mut Wallpaper| {
            wallpaper
                .refresh((8, 8).into(), test_geometry())
                .expect("observed slideshow");
            assert_eq!(wallpaper.animation_samples.len(), 1);
            wallpaper.animation_samples[0].sample.slide != usize::MAX
        };
        mark(&mut wallpaper, 0.0);
        assert!(
            !resampled(&mut wallpaper),
            "inside its 56 s step the sample is retained"
        );
        // Suspend: an hour of wall time passed while CLOCK_MONOTONIC stood still.
        mark(&mut wallpaper, -3600.0);
        assert!(resampled(&mut wallpaper), "resume re-samples immediately");
        // The wall clock stepped back ten minutes.
        mark(&mut wallpaper, 600.0);
        assert!(
            resampled(&mut wallpaper),
            "a wall-clock step re-samples immediately"
        );
        // Such a picture changes with the clock, which no event reports,
        // so the loop keeps drawing it; a still picture does not.
        // Still slides: the next look is the end of the slide, not a
        // tick every half second.
        let deadline = wallpaper.clock_deadline().expect("slideshow deadline");
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(left > std::time::Duration::from_secs(60), "{left:?}");
        assert!(left <= std::time::Duration::from_secs(3600), "{left:?}");
        assert_eq!(wallpaper.maintenance_deadline(), Some(deadline));
        // A past-due slide end is a bounded retry, and the draw it asks
        // for re-samples the slideshow, which clears the deadline: no spin.
        let interval = wallpaper.animation_samples[0].sample.interval;
        wallpaper.animation_samples[0].sampled_mono -=
            std::time::Duration::from_secs_f64(interval + 1.0);
        let retry = wallpaper.maintenance_deadline().expect("past-due retry");
        assert!(
            retry.saturating_duration_since(std::time::Instant::now())
                <= std::time::Duration::from_millis(16)
        );
        wallpaper.refresh((8, 8).into(), test_geometry());
        let next = wallpaper.maintenance_deadline().expect("next slide end");
        assert!(
            next.saturating_duration_since(std::time::Instant::now())
                > std::time::Duration::from_secs(60),
            "the re-sample cleared the due deadline"
        );
        std::fs::write(
            wallpaper_drop_path(),
            "file:///no-such-still-picture.png\n#023c88\n#3584e4\n",
        )
        .unwrap();
        wallpaper.refresh((8, 8).into(), test_geometry());
        assert!(wallpaper.clock_deadline().is_none());
    }

    #[test]
    fn xml_observation_follows_a_live_timezone_change() {
        // `TZ` is process-global: run the body in a single-threaded
        // child of this test binary so no sibling test sees it.
        const CHILD: &str = "TUNA_WALLPAPER_TZ_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "wallpaper::tests::xml_observation_follows_a_live_timezone_change",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success(), "child failed: {status}");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let xml = dir.path().join("timeline.xml");
        std::fs::write(
            &xml,
            "<background><starttime><year>2026</year><month>1</month><day>1</day>\
             <hour>0</hour><minute>0</minute><second>0</second></starttime>\
             <static><duration>3600</duration><file>/day.png</file></static>\
             <static><duration>3600</duration><file>/night.png</file></static></background>",
        )
        .unwrap();
        let uri = format!("file://{}", xml.display());
        // POSIX zones need no tzdata. Each observation's mktime runs tzset,
        // so the running process follows the new zone without a restart.
        std::env::set_var("TZ", "UTC0");
        let utc = SourceObservation::observe(&uri);
        std::env::set_var("TZ", "JST-9");
        let tokyo = SourceObservation::observe(&uri);
        let (a, b) = (utc.timeline.unwrap(), tokyo.timeline.unwrap());
        assert_eq!(a.start, 1_767_225_600.0);
        assert_eq!(a.start - b.start, 9.0 * 3600.0);
        assert_ne!(
            utc.generation, tokyo.generation,
            "a zone change must start a new render epoch"
        );
        let now = a.start + 1800.0;
        assert_eq!(
            a.sample(now, [8, 8]).unwrap().from,
            PathBuf::from("/day.png")
        );
        assert_eq!(
            b.sample(now, [8, 8]).unwrap().from,
            PathBuf::from("/night.png")
        );
    }

    #[test]
    fn same_metadata_content_change_rejects_stale_cached_workers() {
        let dir = tempfile::tempdir().unwrap();
        let picture = dir.path().join("frame.png");
        let red = std::sync::Arc::new(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([240, 0, 0, 255]),
        ));
        red.save(&picture).unwrap();
        let original = FileIdentity::for_path(&picture).unwrap();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 240, 255]))
            .save(&picture)
            .unwrap();
        let current = FileIdentity::for_path(&picture).unwrap();
        assert_eq!(original.metadata.bytes, current.metadata.bytes);
        // Simulate a filesystem returning every old metadata field for new
        // bytes, independently of this machine's timestamp resolution.
        let stale = FileIdentity {
            metadata: current.metadata,
            ..original
        };
        assert_eq!(stale.metadata, current.metadata);
        assert_ne!(stale, current);
        assert!(read_identity(&stale, MAX_SOURCE_BYTES).is_none());
        assert!(read_identity(&current, MAX_SOURCE_BYTES).is_some());
        let picture_uri = format!("file://{}", picture.display());
        assert!(load_static_wallpaper(
            &picture_uri,
            PictureSettings::default(),
            test_geometry(),
            Some(stale.clone()),
            None,
        )
        .is_none());

        let xml = dir.path().join("timeline.xml");
        std::fs::write(
            &xml,
            format!(
                "<background><static><duration>4</duration><file>{}</file></static></background>",
                picture.display()
            ),
        )
        .unwrap();
        let uri = format!("file://{}", xml.display());
        let observed = SourceObservation::observe(&uri);
        let sample = observed
            .timeline
            .as_ref()
            .unwrap()
            .sample(100.0, [8, 8])
            .unwrap();
        let caches = BackgroundCaches::default();
        caches.images.lock().unwrap().push((
            stale.clone(),
            std::sync::Arc::new(tuna_wallpaper::background::Picture::from((*red).clone())),
        ));
        assert!(load_animation_wallpaper(
            &uri,
            observed.identity.clone(),
            sample.clone(),
            vec![(picture.clone(), Some(stale))],
            PictureSettings::default(),
            test_geometry(),
            &caches,
        )
        .is_none());
        assert!(load_animation_wallpaper(
            &uri,
            observed.identity,
            sample,
            observed.references,
            PictureSettings::default(),
            test_geometry(),
            &caches,
        )
        .is_some());
    }

    #[test]
    fn animated_keyframes_persist_so_a_later_session_skips_the_decode() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let picture = dir.path().join("day.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 20, 20, 255]))
            .save(&picture)
            .unwrap();
        let xml = dir.path().join("timeline.xml");
        std::fs::write(
            &xml,
            format!(
                "<background><static><duration>4</duration><file>{}</file></static></background>",
                picture.display()
            ),
        )
        .unwrap();
        let uri = format!("file://{}", xml.display());
        let observed = SourceObservation::observe(&uri);
        let sample = observed
            .timeline
            .as_ref()
            .unwrap()
            .sample(100.0, [8, 8])
            .unwrap();
        let render = |caches: &BackgroundCaches| {
            load_animation_wallpaper(
                &uri,
                observed.identity.clone(),
                sample.clone(),
                observed.references.clone(),
                PictureSettings::default(),
                test_geometry(),
                caches,
            )
            .unwrap()
        };
        let persistent = || BackgroundCaches {
            persistent_root: Some(cache.clone()),
            ..Default::default()
        };
        let first = render(&persistent());
        let stored: Vec<_> = std::fs::read_dir(&cache).unwrap().flatten().collect();
        assert_eq!(stored.len(), 1);
        assert_eq!(render(&persistent()), first);

        std::fs::write(stored[0].path(), vec![0u8; 8 * 8 * 4]).unwrap();
        let from_disk = render(&persistent());
        assert_ne!(
            from_disk, first,
            "the second session read the cache file, not the picture"
        );
    }

    #[test]
    fn stalled_identity_observation_does_not_block_frames_or_spawn_unbounded_jobs() {
        let mut wallpaper = Wallpaper::new();
        let mut senders = Vec::new();
        for index in 0..MAX_WALLPAPER_SLOTS {
            let (send, result) = std::sync::mpsc::channel();
            senders.push(send);
            wallpaper
                .identity_pending
                .push((format!("stalled-{index}"), result));
        }
        // Four still-live workers exhaust the independent identity budget.
        // Polling another source must return immediately without filesystem I/O.
        let start = std::time::Instant::now();
        assert!(wallpaper
            .poll_identity("file:///another-source.png")
            .is_none());
        assert!(start.elapsed() < std::time::Duration::from_millis(100));
        assert_eq!(wallpaper.identity_pending.len(), MAX_WALLPAPER_SLOTS);
        assert_eq!(senders.len(), MAX_WALLPAPER_SLOTS);
    }

    #[test]
    fn a_new_picture_crossfades_from_the_old_and_then_holds_one_texture() {
        use std::time::Duration;
        let size = Size::from((1280, 800));
        let start = Duration::ZERO;
        let mut shown = Vec::new();
        // The first picture just appears: there is nothing to fade from.
        assert!(!present(
            &mut shown,
            size,
            "a",
            "a",
            Some(1u32),
            start,
            false
        ));
        assert!(fading_at(&mut shown[0], start, 1.0).is_none());
        // The same picture again changes nothing.
        assert!(!present(&mut shown, size, "a", "a", Some(1), start, false));
        // A new picture still decoding keeps the old one on screen.
        assert!(!present(&mut shown, size, "b", "b", None, start, false));
        assert_eq!(shown[0].buffer, 1);
        // Once decoded it swaps in, the old one fading over it.
        assert!(present(&mut shown, size, "b", "b", Some(2), start, false));
        assert_eq!(shown[0].buffer, 2);
        assert_eq!(fading_at(&mut shown[0], start, 1.0), Some((1, 1.0)));
        let (_, half) = fading_at(&mut shown[0], start + Duration::from_millis(500), 1.0).unwrap();
        assert_eq!(half, 0.25);
        // GNOME's slow-down factor stretches it: factor 2, half way at 1 s.
        let (_, slow) = fading_at(&mut shown[0], start + Duration::from_millis(1000), 2.0).unwrap();
        assert_eq!(slow, 0.25);
        // Over after 1000 ms: the old texture is released.
        assert!(fading_at(&mut shown[0], start + Duration::from_millis(1000), 1.0).is_none());
        assert!(shown[0].fading.is_none());
        // With animations off the swap is instant.
        assert!(present(&mut shown, size, "c", "c", Some(3), start, true));
        assert!(fading_at(&mut shown[0], start, 1.0).is_none());
        // An animated background's next step is the same picture: it
        // replaces the frame at once, without a crossfade.
        assert!(!present(
            &mut shown,
            size,
            "c",
            "c+1",
            Some(4),
            start,
            false
        ));
        assert_eq!(shown[0].buffer, 4);
        assert!(fading_at(&mut shown[0], start, 1.0).is_none());
        // Other output sizes are independent slots.
        assert!(!present(
            &mut shown,
            Size::from((800, 600)),
            "c",
            "c",
            Some(3),
            start,
            false
        ));
        assert_eq!(shown.len(), 2);
    }

    #[test]
    fn a_crossfade_nothing_draws_still_ends() {
        use std::time::Duration;
        let size = Size::from((1280, 800));
        let start = Duration::ZERO;
        let mut shown = Vec::new();
        present(&mut shown, size, "a", "a", Some(1u32), start, false);
        present(&mut shown, size, "b", "b", Some(2), start, false);
        assert!(retire_finished(&mut shown, Duration::from_millis(500), 1.0));
        assert!(!retire_finished(
            &mut shown,
            Duration::from_millis(1000),
            1.0
        ));
        assert!(shown[0].fading.is_none());
    }

    /// The same capture against a swap through the slots that are drawn.
    #[test]
    fn a_wallpaper_swap_matches_the_gnome_51_capture() {
        use std::time::Duration;
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/desktop-motion-reference.json"
        ))
        .unwrap();
        let family = &reference["families"]["wallpaper"];
        let transitions = family["transitions"].as_array().unwrap();
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0]["actor"], "outgoing");
        assert_eq!(transitions[0]["property"], "opacity");
        assert_eq!(transitions[0]["delay_ms"], 0);
        assert_eq!(transitions[0]["duration_ms"], tuna_wallpaper::CROSSFADE_MS);

        let start = Duration::from_secs(5);
        let size = Size::from((1280, 800));
        let mut shown = Vec::new();
        present(&mut shown, size, "a", "a", Some(1), start, false);
        assert!(present(&mut shown, size, "b", "b", Some(2), start, false));
        let samples = family["samples"].as_array().unwrap();
        assert_eq!(samples.len(), 5);
        for sample in samples {
            let t = sample["t_ms"].as_u64().unwrap();
            let ours = fading_at(&mut shown[0], start + Duration::from_millis(t), 1.0)
                .map_or(0.0, |(_, alpha)| f64::from(alpha));
            let gnome = sample["outgoing"]["opacity"].as_f64().unwrap() / 255.0;
            // GNOME cuts an opacity to a whole step of 255.
            assert!(
                (ours - gnome).abs() < 1.0 / 255.0 + 1e-4,
                "at {t} ms: {ours}, GNOME {gnome}"
            );
        }
    }

    /// A picture that is missing, unreadable (EACCES) or undecodable
    /// shows the background color and shading GNOME's settings give,
    /// never a panic, a blank or a stale picture (Mutter draws
    /// `primary-color`/`color-shading-type` when its image fails).
    #[test]
    fn missing_unreadable_and_undecodable_pictures_fall_back_to_the_color() {
        use std::os::unix::fs::PermissionsExt;
        let settings = PictureSettings {
            placement: tuna_background::Placement::Zoom,
            shading: tuna_background::Shading::Vertical,
            primary: [240, 0, 0],
            secondary: [0, 0, 240],
        };
        let g = test_geometry();
        let color = tuna_wallpaper::background::render(None, settings, g).unwrap();
        let load =
            |uri: &str| load_static_wallpaper(uri, settings, g, FileIdentity::for_uri(uri), None);
        let dir = tempfile::TempDir::new().unwrap();
        let uri = |name: &str| format!("file://{}", dir.path().join(name).display());

        assert_eq!(load(&uri("missing.png")), Some(color.clone()), "missing");
        std::fs::write(dir.path().join("junk.png"), b"not an image").unwrap();
        assert_eq!(load(&uri("junk.png")), Some(color.clone()), "undecodable");
        std::fs::write(dir.path().join("empty.png"), b"").unwrap();
        assert_eq!(load(&uri("empty.png")), Some(color.clone()), "empty");

        let png = dir.path().join("wall.png");
        checker_png(&png, 16, 16);
        let picture = load(&uri("wall.png")).expect("readable picture decodes");
        assert_ne!(picture, color, "the picture itself, not the color");
        std::fs::set_permissions(&png, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&png).is_ok() {
            // root / CAP_DAC_OVERRIDE reads anything: nothing to test.
            eprintln!("skipping unreadable-file case: running with DAC override");
            return;
        }
        assert_eq!(load(&uri("wall.png")), Some(color.clone()), "unreadable");
        // Readable again: the picture returns (chmod changed its identity).
        std::fs::set_permissions(&png, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(load(&uri("wall.png")), Some(picture));
    }

    #[test]
    fn a_monitor_change_drops_the_old_layouts_pictures_but_not_the_one_on_screen() {
        let output: Size<i32, Logical> = (64, 48).into();
        let picture = |shade: u8| {
            MemoryRenderBuffer::from_slice(
                &[shade; 64 * 48 * 4],
                Fourcc::Argb8888,
                (64, 48),
                1,
                Transform::Normal,
                None,
            )
        };
        let mut wallpaper = Wallpaper::new();
        // A scale storm: one decoded picture per layout it went through.
        for (shade, scale) in [(10u8, "1.25"), (20, "1.5"), (30, "1.75"), (40, "1")] {
            wallpaper.loaded.push(Loaded {
                paint: None,
                epoch: None,
                uri: format!("test-image\n{scale}"),
                size: Some(output),
                pixels: Some(vec![shade; 64 * 48 * 4].into()),
                buffer: Some(picture(shade)),
                cards_prewarmed: true,
            });
        }
        wallpaper
            .locked
            .push(("test-image\n1".into(), output, picture(5)));
        present(
            &mut wallpaper.shown,
            output,
            "test-image",
            "test-image\n1",
            Some(picture(40)),
            std::time::Duration::ZERO,
            true,
        );
        wallpaper.monitors_changed();
        assert!(
            wallpaper.loaded.is_empty() && wallpaper.locked.is_empty(),
            "nothing drawn for an old layout is kept"
        );
        assert_eq!(
            wallpaper.shown.len(),
            1,
            "the picture on screen stays until the new layout's is ready"
        );
    }
}
