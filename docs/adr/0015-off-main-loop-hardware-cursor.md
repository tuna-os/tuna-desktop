# ADR 0015: Move the hardware cursor off the main loop

- Status: Accepted. A maintainer decided on
  [#1931](https://github.com/tuna-os/tuna-desktop/issues/1931#issuecomment-7930801314)
  to go ahead with moving the hardware cursor off the main loop. That covers
  the direction; the mechanism choices below are revisable as evidence
  arrives.
- Date: 2026-12-22
- Owner: project
- Related: [#1931](https://github.com/tuna-os/tuna-desktop/issues/1931),
  [#1045](https://github.com/tuna-os/tuna-desktop/issues/1045) (step 1 is
  slice (a) below),
  [ADR 0001](0001-nested-backend-smithay-pin.md) (the vendored Smithay)

## Context

The pointer moves only when the compositor's main loop runs. The DRM backend
reads libinput on that loop, and the loop draws the pointer into every frame
(`crate::cursor::draw`), so a page-in from swap, a blocking read or a long
frame freezes the cursor. On 2026-12-15, two `cargo` builds filled a laptop's
RAM and swap (memory PSI about 70%, I/O PSI about 60%). `tuna-compositor`
sat in state `D` between frames, libinput reported event processing lagging
by 275 to 431 ms, and the owner saw the mouse "frozen frequently". Mutter
moves its cursor plane from a KMS thread and keeps moving through such stalls.

Before this change `main` had the composited cursor and two preparations:
`drm::cursor_thread::SharedPointer`, a position mirror a second thread can
advance, and `Runtime::sync_drm_pointer`, which hands the DRM backend the
authoritative position and whether a lock, constraint or capture owns the
motion.

## Decision

**Plane.** Show the pointer on the CRTC's KMS cursor plane with the legacy
cursor ioctls (`set_cursor2`, falling back to `set_cursor`, and
`move_cursor`) on a clone of the DRM fd. They fit beside
`GbmBufferedSurface`, which owns only the primary plane, and a separate
thread can issue them without sharing Smithay's atomic surface state.
`set_cursor2` also carries the hotspot that virtual GPUs need.

**Input.** The input thread will own the libinput context. It moves the plane
and forwards every event to the main loop. A main loop that only fed deltas
to a cursor thread would still have to read them, and so could not survive its
own stall.

**Rules.**

- The main loop stays authoritative for focus, enter and leave, buttons and
  the cursor image. It resyncs the position; the thread only moves the plane
  between resyncs.
- While the session is locked, a pointer constraint applies or input is
  captured, motion goes back to the main loop.
- The composited cursor is the fallback for whatever the plane cannot show:
  client cursor surfaces, animated or enlarged cursors, the magnifier, HDR,
  a tint in the shader, the lock screen, a scale other than 1, rotation,
  mirroring, an image that needs scaling or does not fit, and any output
  whose driver refused a plane call. Changing between the two may double the
  pointer for a frame, never for longer, and never leaves it missing. A plane
  the driver refuses to hide is moved off the CRTC, and hiding it is retried
  with each frame.
- `TUNA_HW_CURSOR=1` turns the plane on. Unset, nothing changes.

**Slices.**

- (a) The plane behind the flag, moved from the main loop
  (`crates/compositor/src/drm/cursor_plane.rs`). This is step 1 of #1045: a
  pointer move is a plane update, not a repaint and page flip. It does **not**
  yet survive a main-loop stall.
- (b) The input and cursor thread, behind the same flag.
- (c) A test hook that stalls the main loop for 500 ms, and a vkms proof that
  the plane follows injected motion during the stall.
- (d) On by default, once the performance, pointer and lock lanes show no
  regression and the cursor stays responsive on a physical device under
  memory pressure.

## Alternatives

- **Atomic cursor commits from a second thread.** The modern interface, but
  each commit contends with the main loop's pending flip on the same CRTC
  (`EBUSY`), and the two threads would have to share Smithay's atomic state.
  Rejected for now.
- **Smithay's `DrmCompositor`.** It manages cursor and overlay planes itself,
  but adopting it rewrites the render path (damage, frame signatures, HDR,
  captures), and it would still commit from the main loop. Rejected for now;
  #1045's later steps may reopen it.
- **Keep compositing and make stalls rarer.** Resource protection helps, but
  any blocking wait on the main loop still freezes the pointer.

## Consequences

- Some drivers may block a legacy cursor call behind a pending commit. On the
  main loop that would stall a frame, which is one reason the calls later
  move to the thread and the flag starts off.
- The cursor is no longer in the scanout framebuffer when the plane is in
  use, so a `kmsgrab` of the primary plane shows no pointer. Screenshots and
  casts draw their own cursor and do not change.
- The plane must be hidden before its CRTC is switched off, and restored
  after a VT switch, resume or mode change.

## Evidence

- Unit tests in `crates/compositor/src/drm/cursor_plane.rs`: eligibility, the
  switches between plane and composited cursor, refusals (including a refused
  hide) and VT loss.
- `D-CURSOR-PLANE` in `scripts/tuna-drm-smoke`: the kernel's debugfs state on
  vkms shows the cursor plane with a framebuffer, following injected motion.
- Open: slices (b) to (d), including the stall proof and the physical-device
  check.
