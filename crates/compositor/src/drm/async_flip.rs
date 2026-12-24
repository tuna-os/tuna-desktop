//! Async page flips of direct scanout (#2660): a client buffer whose surface
//! asks for it ([`crate::tearing_control`]) goes on screen without waiting
//! for a vblank.
//!
//! Only [`super::direct_scanout`]'s frames come here; a composited frame
//! always waits. The kernel takes an async flip only when nothing but the
//! framebuffer changes, and drivers add rules of their own (the same format
//! modifier as before, for one), so the first direct frame after a
//! composited one is often refused and the next one is not. Each frame
//! therefore asks anew, and a refused one is queued as a normal flip.

use std::any::Any;

use smithay::backend::drm::gbm::GbmFramebuffer;
use smithay::backend::renderer::utils::Buffer;
use smithay::reexports::wayland_protocols::wp::tearing_control::v1::server::wp_tearing_control_v1::PresentationHint;

use crate::frame_timing::QueuedFlip;

/// How a frame replaces the one on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flip {
    /// At the next vblank.
    Vsync,
    /// At once, which may tear.
    Async,
}

/// The flip to try for a client's directly scanned-out buffer: async if the
/// protocol is `offered` and the buffer's surface has the `hint`.
pub(crate) fn choose(offered: bool, hint: PresentationHint) -> Flip {
    if offered && hint == PresentationHint::Async {
        Flip::Async
    } else {
        Flip::Vsync
    }
}

/// Submit `frame` to `surface` by the `wanted` flip. `tear` hands back a
/// frame the kernel refused to flip async; `queue` then takes it, as it does
/// any other. Returns the flip that was used.
pub(crate) fn submit<S, T, E>(
    surface: &mut S,
    wanted: Flip,
    frame: T,
    tear: impl FnOnce(&mut S, T) -> Result<(), Box<T>>,
    queue: impl FnOnce(&mut S, T) -> Result<(), E>,
) -> Result<Flip, E> {
    let frame = match wanted {
        Flip::Vsync => frame,
        Flip::Async => match tear(surface, frame) {
            Ok(()) => return Ok(Flip::Async),
            Err(frame) => *frame,
        },
    };
    queue(surface, frame).map(|()| Flip::Vsync)
}

/// Show a client's framebuffer on `surface` by the `wanted` flip, or by a
/// normal one if the kernel refuses that. `buffer` is released once another
/// frame replaced it.
pub(crate) fn queue(
    surface: &mut super::ScanoutSurface,
    wanted: Flip,
    fb: GbmFramebuffer,
    buffer: Buffer,
    flip: QueuedFlip,
) -> Result<Flip, String> {
    let keep_alive: Box<dyn Any + Send> = Box::new(buffer);
    submit(
        surface,
        wanted,
        (fb, keep_alive, flip),
        |surface, (fb, keep_alive, mut flip)| {
            flip.tearing = true;
            surface
                .flip_framebuffer_async(fb, keep_alive, flip)
                .map_err(|refused| {
                    let mut flip = refused.user_data;
                    flip.tearing = false;
                    Box::new((refused.fb, refused.keep_alive, flip))
                })
        },
        |surface, (fb, keep_alive, flip)| {
            surface
                .queue_framebuffer(fb, keep_alive, flip)
                .map_err(|error| error.to_string())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_flip_needs_the_offered_protocol_and_the_surfaces_hint() {
        assert_eq!(choose(true, PresentationHint::Async), Flip::Async);
        assert_eq!(choose(true, PresentationHint::Vsync), Flip::Vsync);
        assert_eq!(choose(false, PresentationHint::Async), Flip::Vsync);
        assert_eq!(choose(false, PresentationHint::Vsync), Flip::Vsync);
    }

    /// Submit a frame to a kernel that does or does not take each flip;
    /// the outcome and the calls made.
    fn submitted(
        wanted: Flip,
        async_works: bool,
        queue_works: bool,
    ) -> (Result<Flip, &'static str>, Vec<(Flip, u32)>) {
        let mut calls = Vec::new();
        let used = submit(
            &mut calls,
            wanted,
            7,
            |calls, frame| {
                calls.push((Flip::Async, frame));
                if async_works {
                    Ok(())
                } else {
                    Err(Box::new(frame))
                }
            },
            |calls, frame| {
                calls.push((Flip::Vsync, frame));
                if queue_works {
                    Ok(())
                } else {
                    Err("EINVAL")
                }
            },
        );
        (used, calls)
    }

    #[test]
    fn a_refused_async_flip_falls_back_to_a_normal_one_with_the_same_frame() {
        use Flip::{Async, Vsync};
        assert_eq!(
            submitted(Async, true, true),
            (Ok(Async), vec![(Async, 7)]),
            "taken: the frame is not queued twice"
        );
        assert_eq!(
            submitted(Async, false, true),
            (Ok(Vsync), vec![(Async, 7), (Vsync, 7)])
        );
        assert_eq!(
            submitted(Async, false, false),
            (Err("EINVAL"), vec![(Async, 7), (Vsync, 7)])
        );
        assert_eq!(
            submitted(Vsync, true, true),
            (Ok(Vsync), vec![(Vsync, 7)]),
            "never async unasked"
        );
    }
}
