//! Which client buffers a KMS overlay plane may show instead of the renderer
//! (#3503, ADR 0031), behind `TUNA_OVERLAY_PLANES=1`.
//!
//! [`assign`] is the decision alone: it takes the frame's conditions, the
//! scene's elements front to back and the planes the CRTC offers, and says
//! which element goes on which plane. Whatever it does not place is
//! composited into the primary plane as before. The same conditions that rule
//! out direct scanout rule this out for the whole frame
//! ([`direct_scanout::frame_blocker`]), as do a dimmed element and anything
//! the renderer draws in front of the scene, and the kernel's atomic test has
//! the last word on every placement.
//!
//! Nothing calls it from the render path yet: the commit of the placed
//! framebuffers follows in a later slice.

// Until then only the tests call it. `expect` fails the build once the render
// path does, so that this line is removed with the slice that wires it.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "the render path does not call it yet")
)]

use std::ffi::OsStr;

use smithay::backend::allocator::{format::FormatSet, Format};
use smithay::utils::{Buffer as BufferSpace, Physical, Rectangle, Transform};

use super::direct_scanout::{frame_blocker, scannable, Conditions, Fallback};
use crate::native_repaint::FrameSignature;

/// Set to `1` to offer client buffers to the KMS overlay planes.
pub const ENV: &str = "TUNA_OVERLAY_PLANES";

/// Whether [`ENV`]'s value turns overlay planes on: only exactly `1`.
pub(crate) fn enabled(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

/// An overlay plane of the CRTC.
#[derive(Debug, Clone)]
pub(crate) struct Plane {
    /// Which plane, for the caller to map back to its handle.
    pub id: u32,
    pub formats: FormatSet,
}

/// A client's whole dmabuf, as an element shows it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Dmabuf {
    pub format: Format,
    pub size: (i32, i32),
    /// The part of the buffer shown.
    pub source: Rectangle<f64, BufferSpace>,
    pub y_inverted: bool,
}

/// One element of the scene.
#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub geometry: Rectangle<i32, Physical>,
    /// `None` for what has no whole client dmabuf: shared memory, or dimmed
    /// or clipped by the renderer.
    pub dmabuf: Option<Dmabuf>,
    /// The surface's colours are converted for the output.
    pub color_managed: bool,
    /// How opaque the renderer draws it: an overlay plane shows the buffer
    /// as it is, so only `1.0` may leave the composite.
    pub alpha: f32,
    /// The buffer transform the renderer applies, which a plane may only
    /// apply as `Normal` here.
    pub transform: Transform,
}

/// Why an element is composited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    /// The frame, or this element, is one that [`Fallback`] names.
    Fallback(Fallback),
    /// Every plane that reads its format is taken, or lies above the plane a
    /// nearer element has, or the CRTC has no overlay plane.
    NoFreePlane,
    /// The CRTC has overlay planes, but none lists the buffer's format and
    /// modifier. The kernel was not asked.
    NoPlaneReadsFormat,
    /// The element reaches outside the output, which a plane cannot show
    /// (its CRTC position would be negative or past the mode). The kernel
    /// was not asked.
    OffOutput,
    /// A composited element in front of it overlaps it, and the primary
    /// plane lies beneath every overlay.
    Covered,
}

/// An element given a plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Placement {
    /// Its place in the candidates.
    pub element: usize,
    /// The [`Plane::id`].
    pub plane: u32,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Assignment {
    pub placed: Vec<Placement>,
    /// The elements that stay composited, each with its reason.
    pub composited: Vec<(usize, Reason)>,
}

/// Whether `candidate` is a buffer an overlay plane may read, as it is.
fn eligible(candidate: &Candidate) -> Result<Dmabuf, Fallback> {
    if candidate.color_managed {
        return Err(Fallback::ColorManaged);
    }
    let dmabuf = candidate.dmabuf.ok_or(Fallback::NoDmabuf)?;
    if candidate.alpha < 1.0 {
        return Err(Fallback::Translucent);
    }
    let whole = Rectangle::from_size((f64::from(dmabuf.size.0), f64::from(dmabuf.size.1)).into());
    let unscaled = dmabuf.size == (candidate.geometry.size.w, candidate.geometry.size.h);
    if candidate.transform != Transform::Normal
        || dmabuf.y_inverted
        || dmabuf.source != whole
        || !unscaled
        || !scannable(dmabuf.format)
    {
        return Err(Fallback::Buffer);
    }
    Ok(dmabuf)
}

/// What keeps the renderer from leaving any of `signature`'s scene to a
/// plane: the frame-wide conditions of direct scanout, and what the renderer
/// draws in a way an overlay plane would hide or cannot do. Overlay planes
/// lie above the primary plane, so a window on one is drawn over whatever the
/// renderer puts in front of it.
///
/// - `dimmed` (modal dim, size-change snapshots, overview thumbnails) is the
///   renderer's brightness.
/// - A pass after `scene`, or the tile preview between the scene's elements
///   (`under_tile`), is drawn in front of windows.
///
/// `decor` is drawn beneath the windows, on the primary plane, and `effects`
/// are the Night Light gains that `conditions.tinted` already refuses, so
/// neither stops a placement.
fn frame_refusal(
    conditions: Conditions,
    signature: &FrameSignature,
    scene: usize,
) -> Option<Fallback> {
    frame_blocker(conditions, signature).or_else(|| {
        if !signature.dimmed.is_empty() {
            Some(Fallback::Dimmed)
        } else if signature.under_tile != 0 || !signature.nothing_over(scene) {
            Some(Fallback::DrawnOver)
        } else {
            None
        }
    })
}

/// Give the elements of `candidates` (front to back) planes out of `planes`
/// (lowest first), as far as the frame and `accepts`, the kernel's atomic
/// test, allow. `accepts` is given the element, the plane it is offered and
/// the placements made so far, because the kernel's limits on bandwidth,
/// scalers and `zpos` are joint: the test has to cover the primary plane and
/// every overlay already chosen, not the element alone.
///
/// `scene` is the index of the pass in `signature.groups` that the candidates
/// are the elements of. The caller, which builds both, supplies it.
///
/// Every overlay lies above the primary plane, so an element may only leave
/// the composite if no composited element in front of it overlaps it, and a
/// nearer element takes a higher plane than a farther one.
pub(crate) fn assign(
    conditions: Conditions,
    signature: &FrameSignature,
    scene: usize,
    planes: &[Plane],
    candidates: &[Candidate],
    mut accepts: impl FnMut(&Candidate, &Plane, &[Placement]) -> bool,
) -> Assignment {
    let mut out = Assignment::default();
    if let Some(blocker) = frame_refusal(conditions, signature, scene) {
        out.composited = (0..candidates.len())
            .map(|element| (element, Reason::Fallback(blocker)))
            .collect();
        return out;
    }
    // Planes below this index are still free.
    let mut ceiling = planes.len();
    let mut composited_above: Vec<Rectangle<i32, Physical>> = Vec::new();
    for (element, candidate) in candidates.iter().enumerate() {
        let placed = place(
            candidate,
            signature,
            planes,
            ceiling,
            &Placed {
                above: &composited_above,
                placements: &out.placed,
            },
            &mut accepts,
        );
        match placed {
            Ok(index) => {
                ceiling = index;
                out.placed.push(Placement {
                    element,
                    plane: planes[index].id,
                });
            }
            Err(reason) => {
                composited_above.push(candidate.geometry);
                out.composited.push((element, reason));
            }
        }
    }
    out
}

/// What the elements in front of the one being placed have come to.
struct Placed<'a> {
    /// The geometry of every composited element so far.
    above: &'a [Rectangle<i32, Physical>],
    placements: &'a [Placement],
}

/// The index in `planes` of the highest plane below `ceiling` that takes
/// `candidate`.
fn place(
    candidate: &Candidate,
    signature: &FrameSignature,
    planes: &[Plane],
    ceiling: usize,
    placed: &Placed<'_>,
    accepts: &mut impl FnMut(&Candidate, &Plane, &[Placement]) -> bool,
) -> Result<usize, Reason> {
    let dmabuf = eligible(candidate).map_err(Reason::Fallback)?;
    if !Rectangle::from_size(signature.size.into()).contains_rect(candidate.geometry) {
        return Err(Reason::OffOutput);
    }
    if placed
        .above
        .iter()
        .any(|above| above.overlaps(candidate.geometry))
    {
        return Err(Reason::Covered);
    }
    let reads = |plane: &Plane| plane.formats.contains(&dmabuf.format);
    if !planes.is_empty() && !planes.iter().any(reads) {
        return Err(Reason::NoPlaneReadsFormat);
    }
    if !planes[..ceiling].iter().any(reads) {
        return Err(Reason::NoFreePlane);
    }
    planes[..ceiling]
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, plane)| reads(plane))
        .find(|(_, plane)| accepts(candidate, plane, placed.placements))
        .map(|(index, _)| index)
        .ok_or(Reason::Fallback(Fallback::Refused))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drm::direct_scanout::Conditions;
    use smithay::backend::allocator::{Fourcc, Modifier};
    use smithay::backend::renderer::element::Id;
    use smithay::backend::renderer::Color32F;

    const LIT: Conditions = Conditions {
        crtc_lit: true,
        magnifier: false,
        hdr: false,
        tinted: false,
    };
    /// The pass of the signature's groups that holds the candidates.
    const SCENE: usize = 0;
    const ARGB: Format = Format {
        code: Fourcc::Argb8888,
        modifier: Modifier::Linear,
    };

    fn signature() -> FrameSignature {
        FrameSignature {
            effects: Vec::new(),
            size: (1280, 800),
            location: (0, 0),
            scale: 1.0,
            transform: 0,
            locked: false,
            background: Color32F::BLACK,
            blank_alpha: 0.0,
            accent: [0.0; 3],
            decor: Vec::new(),
            under_tile: 0,
            dimmed: Vec::<(Id, u32)>::new(),
            groups: Vec::new(),
        }
    }

    fn plane(id: u32, formats: &[Format]) -> Plane {
        Plane {
            id,
            formats: formats.iter().copied().collect(),
        }
    }

    /// A window of `w` by `h` at `x`, 0 on a buffer that fits it.
    fn window(x: i32, w: i32, h: i32) -> Candidate {
        Candidate {
            geometry: Rectangle::new((x, 0).into(), (w, h).into()),
            dmabuf: Some(Dmabuf {
                format: ARGB,
                size: (w, h),
                source: Rectangle::from_size((f64::from(w), f64::from(h)).into()),
                y_inverted: false,
            }),
            color_managed: false,
            alpha: 1.0,
            transform: Transform::Normal,
        }
    }

    fn run(planes: &[Plane], candidates: &[Candidate]) -> Assignment {
        assign(LIT, &signature(), SCENE, planes, candidates, |_, _, _| true)
    }

    #[test]
    fn only_exactly_one_turns_overlay_planes_on() {
        assert!(enabled(Some(OsStr::new("1"))));
        for value in [None, Some(""), Some("0"), Some("true"), Some("11")] {
            assert!(!enabled(value.map(OsStr::new)), "{value:?}");
        }
    }

    #[test]
    fn windows_take_planes_nearest_on_the_highest() {
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB])];
        let found = run(&planes, &[window(0, 300, 200), window(400, 300, 200)]);
        assert_eq!(
            found.placed,
            [
                Placement {
                    element: 0,
                    plane: 11
                },
                Placement {
                    element: 1,
                    plane: 10
                }
            ]
        );
        assert!(found.composited.is_empty());
    }

    #[test]
    fn what_no_plane_is_left_for_is_composited() {
        let found = run(
            &[plane(10, &[ARGB])],
            &[window(0, 300, 200), window(400, 300, 200)],
        );
        assert_eq!(found.placed.len(), 1);
        assert_eq!(found.composited, [(1, Reason::NoFreePlane)]);
        // And none at all, as on a CRTC without overlays.
        let none = run(&[], &[window(0, 300, 200)]);
        assert_eq!(none.composited, [(0, Reason::NoFreePlane)]);
    }

    #[test]
    fn a_composited_element_in_front_covers_what_lies_behind() {
        let mut shm = window(100, 300, 200);
        shm.dmabuf = None;
        let planes = [plane(10, &[ARGB])];
        let found = run(&planes, &[shm.clone(), window(0, 300, 200)]);
        assert!(found.placed.is_empty());
        assert_eq!(
            found.composited,
            [
                (0, Reason::Fallback(Fallback::NoDmabuf)),
                (1, Reason::Covered)
            ]
        );
        // Beside it, the window does not need the primary plane's order.
        let beside = run(&planes, &[shm, window(600, 300, 200)]);
        assert_eq!(beside.placed.len(), 1);
    }

    #[test]
    fn a_plane_that_does_not_read_the_format_is_not_used() {
        let xrgb = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        let found = run(&[plane(10, &[xrgb])], &[window(0, 300, 200)]);
        assert_eq!(found.composited, [(0, Reason::NoPlaneReadsFormat)]);
        // A plane that does is found below one that does not.
        let found = run(
            &[plane(10, &[ARGB]), plane(11, &[xrgb])],
            &[window(0, 300, 200)],
        );
        assert_eq!(found.placed[0].plane, 10);
    }

    #[test]
    fn a_nearer_element_on_a_lower_plane_leaves_the_farther_one_composited() {
        let xrgb = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        // Plane 11 is free but does not read the format, and lies above the
        // plane the nearer window took: the farther window may not use it.
        let planes = [plane(10, &[ARGB]), plane(11, &[xrgb])];
        let found = run(&planes, &[window(0, 300, 200), window(400, 300, 200)]);
        assert_eq!(
            found.placed,
            [Placement {
                element: 0,
                plane: 10
            }]
        );
        assert_eq!(found.composited, [(1, Reason::NoFreePlane)]);
    }

    #[test]
    fn an_element_reaching_outside_the_output_stays_composited() {
        let planes = [plane(10, &[ARGB])];
        let mut asked = 0;
        for x in [-100, 1280 - 299, 1280] {
            let found = assign(
                LIT,
                &signature(),
                SCENE,
                &planes,
                &[window(x, 300, 200)],
                |_, _, _| {
                    asked += 1;
                    true
                },
            );
            assert!(found.placed.is_empty(), "{x}");
            assert_eq!(found.composited, [(0, Reason::OffOutput)], "{x}");
        }
        let mut tall = window(0, 300, 200);
        tall.geometry.loc.y = 700;
        let found = run(&planes, &[tall]);
        assert_eq!(found.composited, [(0, Reason::OffOutput)]);
        assert_eq!(asked, 0);
        // Flush against both edges is inside.
        let found = run(&planes, &[window(1280 - 300, 300, 200)]);
        assert_eq!(found.placed.len(), 1);
    }

    #[test]
    fn the_kernel_is_asked_with_the_placements_made_before() {
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB]), plane(12, &[ARGB])];
        let candidates = [window(0, 300, 200), window(400, 300, 200)];
        let mut seen = Vec::new();
        let found = assign(
            LIT,
            &signature(),
            SCENE,
            &planes,
            &candidates,
            |candidate, plane, placed| {
                seen.push((candidate.geometry.loc.x, plane.id, placed.len()));
                true
            },
        );
        assert_eq!(found.placed.len(), 2);
        assert_eq!(seen, [(0, 12, 0), (400, 11, 1)]);
    }

    #[test]
    fn what_passes_alone_but_not_with_the_placements_before_is_composited() {
        // A joint limit: the kernel takes one overlay, as a single scaler or
        // a bandwidth budget would allow, however many planes are offered.
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB])];
        let candidates = [window(0, 300, 200), window(400, 300, 200)];
        let found = assign(
            LIT,
            &signature(),
            SCENE,
            &planes,
            &candidates,
            |_, _, placed| placed.is_empty(),
        );
        assert_eq!(
            found.placed,
            [Placement {
                element: 0,
                plane: 11
            }]
        );
        assert_eq!(found.composited, [(1, Reason::Fallback(Fallback::Refused))]);
    }

    #[test]
    fn the_kernels_refusal_composites_the_element_or_tries_a_lower_plane() {
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB])];
        let refused = assign(
            LIT,
            &signature(),
            SCENE,
            &planes,
            &[window(0, 300, 200)],
            |_, _, _| false,
        );
        assert!(refused.placed.is_empty());
        assert_eq!(
            refused.composited,
            [(0, Reason::Fallback(Fallback::Refused))]
        );
        let lower = assign(
            LIT,
            &signature(),
            SCENE,
            &planes,
            &[window(0, 300, 200)],
            |_, plane, _| plane.id == 10,
        );
        assert_eq!(lower.placed[0].plane, 10);
    }

    #[test]
    fn a_buffer_the_plane_cannot_read_as_it_is_stays_composited() {
        let planes = [plane(10, &[ARGB])];
        let mut cases = Vec::new();
        let mut color = window(0, 300, 200);
        color.color_managed = true;
        cases.push((color, Fallback::ColorManaged));
        let mut shm = window(0, 300, 200);
        shm.dmabuf = None;
        cases.push((shm, Fallback::NoDmabuf));
        let mut upside_down = window(0, 300, 200);
        upside_down.dmabuf.as_mut().unwrap().y_inverted = true;
        cases.push((upside_down, Fallback::Buffer));
        let mut cropped = window(0, 300, 200);
        cropped.dmabuf.as_mut().unwrap().source = Rectangle::from_size((150.0, 200.0).into());
        cases.push((cropped, Fallback::Buffer));
        let mut scaled = window(0, 300, 200);
        scaled.geometry.size = (600, 400).into();
        cases.push((scaled, Fallback::Buffer));
        let mut implicit = window(0, 300, 200);
        implicit.dmabuf.as_mut().unwrap().format.modifier = Modifier::Invalid;
        cases.push((implicit, Fallback::Buffer));
        let mut yuv = window(0, 300, 200);
        yuv.dmabuf.as_mut().unwrap().format.code = Fourcc::Nv12;
        cases.push((yuv, Fallback::Buffer));
        let mut fading = window(0, 300, 200);
        fading.alpha = 0.5;
        cases.push((fading, Fallback::Translucent));
        for transform in [
            Transform::_90,
            Transform::_180,
            Transform::_270,
            Transform::Flipped,
            Transform::Flipped180,
        ] {
            // A 180 degree buffer is as large as the window: only the
            // transform tells it from a plain one.
            let mut turned = window(0, 300, 200);
            turned.transform = transform;
            cases.push((turned, Fallback::Buffer));
        }
        for (case, (candidate, reason)) in cases.into_iter().enumerate() {
            let found = run(&planes, &[candidate]);
            assert!(found.placed.is_empty(), "{case}");
            assert_eq!(found.composited, [(0, Reason::Fallback(reason))], "{case}");
        }
    }

    #[test]
    fn a_frame_only_the_renderer_can_draw_is_composited_whole() {
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB])];
        let candidates = [window(0, 300, 200), window(400, 300, 200)];
        let mut locked = signature();
        locked.locked = true;
        let mut blanking = signature();
        blanking.blank_alpha = 0.1;
        let mut rotated = signature();
        rotated.transform = 2;
        let cases = [
            (
                Conditions {
                    crtc_lit: false,
                    ..LIT
                },
                signature(),
                Fallback::CrtcUnlit,
            ),
            (
                Conditions {
                    magnifier: true,
                    ..LIT
                },
                signature(),
                Fallback::Magnifier,
            ),
            (Conditions { hdr: true, ..LIT }, signature(), Fallback::Hdr),
            (
                Conditions {
                    tinted: true,
                    ..LIT
                },
                signature(),
                Fallback::Tinted,
            ),
            (LIT, locked, Fallback::Locked),
            (LIT, blanking, Fallback::Blanking),
            (LIT, rotated, Fallback::Transform),
        ];
        for (conditions, signature, reason) in cases {
            // The test says yes to anything: the frame decides.
            let found = assign(
                conditions,
                &signature,
                SCENE,
                &planes,
                &candidates,
                |_, _, _| true,
            );
            assert!(found.placed.is_empty(), "{reason:?}");
            assert_eq!(
                found.composited,
                [(0, Reason::Fallback(reason)), (1, Reason::Fallback(reason))]
            );
        }
    }

    #[test]
    fn the_kernel_is_asked_only_about_what_can_be_placed() {
        let planes = [plane(10, &[ARGB])];
        let mut shm = window(0, 300, 200);
        shm.dmabuf = None;
        let mut asked = 0;
        assign(LIT, &signature(), SCENE, &planes, &[shm], |_, _, _| {
            asked += 1;
            true
        });
        assert_eq!(asked, 0);
    }

    /// A placed window on a plane, in a frame whose signature `change` alters.
    fn frame_with(change: impl FnOnce(&mut FrameSignature)) -> Assignment {
        let mut frame = signature();
        change(&mut frame);
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB])];
        let candidates = [window(0, 300, 200), window(400, 300, 200)];
        // The kernel says yes to anything: the frame decides.
        assign(LIT, &frame, SCENE, &planes, &candidates, |_, _, _| true)
    }

    fn element() -> crate::native_repaint::ElementSignature {
        use crate::native_repaint::{ElementSignature, Tracked};
        use smithay::backend::renderer::element::solid::SolidColorBuffer;
        use smithay::backend::renderer::element::solid::SolidColorRenderElement;
        use smithay::backend::renderer::element::Kind;
        let buffer = SolidColorBuffer::new((10, 10), Color32F::BLACK);
        let element =
            SolidColorRenderElement::from_buffer(&buffer, (0, 0), 1.0, 1.0, Kind::Unspecified);
        ElementSignature::capture(&Tracked::new(&element, 1.0))
    }

    #[test]
    fn a_dimmed_element_composites_the_whole_frame() {
        let found = frame_with(|frame| frame.dimmed = vec![(Id::new(), 0.5f32.to_bits())]);
        assert!(found.placed.is_empty());
        assert_eq!(
            found.composited,
            [
                (0, Reason::Fallback(Fallback::Dimmed)),
                (1, Reason::Fallback(Fallback::Dimmed))
            ]
        );
    }

    #[test]
    fn what_the_renderer_draws_in_front_of_the_scene_composites_the_whole_frame() {
        // A pass after the scene (the top layer, a flash, the effects).
        let over = frame_with(|frame| frame.groups = vec![Vec::new(), vec![element()]]);
        // The tile preview between the scene's elements.
        let tile = frame_with(|frame| frame.under_tile = 1);
        for found in [over, tile] {
            assert!(found.placed.is_empty());
            assert_eq!(
                found.composited,
                [
                    (0, Reason::Fallback(Fallback::DrawnOver)),
                    (1, Reason::Fallback(Fallback::DrawnOver))
                ]
            );
        }
        // The scene's own pass and empty passes after it stop nothing.
        let scene = frame_with(|frame| frame.groups = vec![vec![element()], Vec::new()]);
        assert_eq!(scene.placed.len(), 2);
        // A pass beneath the scene lies under the planes too.
        let mut beneath = signature();
        beneath.groups = vec![vec![element()], vec![element()]];
        let planes = [plane(10, &[ARGB])];
        let found = assign(
            LIT,
            &beneath,
            1,
            &planes,
            &[window(0, 300, 200)],
            |_, _, _| true,
        );
        assert_eq!(found.placed.len(), 1);
    }
}
