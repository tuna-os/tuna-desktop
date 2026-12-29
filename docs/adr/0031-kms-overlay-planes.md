# ADR 0031: KMS overlay planes extend the `GbmBufferedSurface` path

- Status: Accepted for the first slice (#3503); revisable. The decision is by
  reading the pinned Smithay and the direct-scanout code. No overlay frame's cost
  has been measured; drm-smoke's `D-OVERLAY-PLANES` shows placement on vkms.
- Date: 2026-12-28
- Owner: project
- Related: [#3503](https://github.com/tuna-os/tuna-desktop/issues/3503),
  [#1045](https://github.com/tuna-os/tuna-desktop/issues/1045),
  [ADR 0015](0015-off-main-loop-hardware-cursor.md) (rejected `DrmCompositor`
  "for now" and named overlay planes as what might reopen it),
  [measuring direct scanout on a physical GPU](../testing/nested-proofs.md#measuring-direct-scanout-on-a-physical-gpu)

## Context

The DRM backend composites every non-fullscreen frame with GLES into the
output's `GbmBufferedSurface`, which commits to the primary plane
(`crates/compositor/src/drm.rs`). Direct scanout
(`crates/compositor/src/drm/direct_scanout.rs`, `TUNA_DIRECT_SCANOUT=1`) covers
one opaque fullscreen buffer. A window that does not fill the output never
reaches an overlay plane, so each such frame costs a full composite.

Two ways to change that:

1. Extend the existing path: decide per element which overlay plane may read
   it, test the placement with the kernel's atomic test, and commit the extra
   planes together with the primary plane's framebuffer.
2. Migrate each output to Smithay's `DrmCompositor`, which assigns elements to
   overlay planes itself.

## Decision

Extend the `GbmBufferedSurface` path, behind `TUNA_OVERLAY_PLANES=1`, off by
default.

- The decision is a pure function, `drm::overlay_planes::assign`: frame
  conditions, scene elements front to back and the CRTC's overlay planes in,
  placements and the reason for every composited element out. Unit tests cover
  it without a GPU.
- The frame-wide exclusions are `direct_scanout::frame_blocker`, shared with
  `direct_scanout::plan`: unlit CRTC, lock screen, magnifier, HDR composition,
  tint, blanking and rotation. `assign` adds two more frame-wide refusals: any
  dimmed element (modal dim, size-change snapshots), and anything the renderer
  draws in front of the scene (a later pass, or the tile preview between its
  elements), because an overlay plane would hide it. `decor` lies beneath the
  windows and the Night Light `effects` are `tinted`, so neither refuses. The
  caller passes the index of the scene's pass and each element's alpha and
  buffer transform. An element is also kept in the composite when it
  is colour managed, is not fully opaque, has a buffer transform, has no whole
  dmabuf, is cropped, scaled, upside down, of an
  unnamed or YUV layout, reaches outside the output, is covered by a composited
  element in front of it, is in a layout no overlay plane lists, is left
  without a plane, or is turned down by the atomic test. Each has its own
  reason in the result, so that a later state-file report can name it.
- The atomic test has the last word, on the whole placement and not on one
  element: `assign` hands its callback the placements made so far, because
  bandwidth, scaler and `zpos` limits are joint. An element the test turns
  down with those placements stays composited.
- Order: the primary plane lies beneath every
  overlay, so an element leaves the composite only when no composited element in
  front of it overlaps it, and a nearer element takes a higher plane.

## Evidence

- The pinned Smithay (`third-party/smithay`) gives `DrmSurface::planes()` (the
  overlay planes with their formats and `zpos`), `claim_plane`, `test_state`
  and `commit`/`page_flip`, each taking a list of `PlaneState`. The overlay
  commit is the same call direct scanout makes through
  `DIRECT-SCANOUT-API-PATCH.diff`, with more planes in the list.
- Direct scanout has shown that a client framebuffer can ride the surface's
  flip, presentation feedback and frame callbacks unchanged, so those need no
  second implementation.
- `DrmCompositor` would own damage tracking, the element list and the commit.
  Frame signatures, HDR composition, capture and the colour passes
  ([ADR 0015](0015-off-main-loop-hardware-cursor.md), Alternatives) would each
  move onto it. That is the cost ADR 0015 declined, and an opt-in flag that is
  off by default does not justify it before there is a measurement.

## Alternatives

- **`DrmCompositor`.** It gives the full plane-assignment search, including
  underlay planes and plane-scaled elements. Rejected for this slice for the
  rewrite above. Reopen it if the extended path needs the search it has: more
  than a handful of overlay candidates per frame, or scaled and cropped
  buffers.
- **Place nothing, keep compositing.** Costs every non-fullscreen frame a
  composite, which is what #3503 sets out to reduce.

## Consequences

- Planes read only unscaled, whole, upright dmabufs of a layout the plane
  lists. Plane scaling and cropping are left out of the first slice.
- Delivery: the assignment module and its tests (this ADR's slice); then the
  commit of placed framebuffers and the `TUNA_COMPOSITOR_STATE` report; then a
  vkms drm-smoke assertion in the manner of `D-DIRECT-SCANOUT`, with the
  performance lane's check; then the dmabuf feedback tranche for overlay
  formats.
- No flag's default changes. That waits on the physical-GPU run.
