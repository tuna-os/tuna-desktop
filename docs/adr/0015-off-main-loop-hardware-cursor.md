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
own stall. The [amendment](#amendment-2026-12-23-the-thread-boundary) says where
the thread's boundary runs.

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
- (b) The input and cursor thread, behind the same flag, in two steps:
  - (b1) Convert libinput events and device handling to owned data at the DRM
    backend's boundary, still on the main loop, with no behaviour change.
    - Done: every event leaves the input source as an owned, `Send` record
      (`InputRecord`, and `ToolRecord` and `PadRecord` for tablets), naming
      its device by a `DeviceId`
      (`crates/compositor/src/drm/input_event.rs`). An arrival describes its
      device in an owned `DeviceInfo`, and a removal names it. Pointer and
      touchpad settings and keyboard LEDs go to the device table as owned
      `DeviceCommand`s (`crates/compositor/src/drm/devices.rs`). Tablets and
      pads arrive with an owned `TabletInfo`, which names their device group
      by a `GroupId`. The table keeps the tool in proximity of each tablet,
      and its proximity-in record names it by a `ToolId`. Tablet, pad and
      tool settings are `DeviceCommand`s too, so
      `crates/compositor/src/drm/tablet.rs` holds no libinput handle and
      `SourceEvent` is `Send`.
  - (b2) The thread itself, behind `TUNA_HW_CURSOR=1`, in two parts:
    - The thread owns the libinput context and sends the main loop its
      events. Done (`crates/compositor/src/drm/input_thread.rs`,
      `D-INPUT-THREAD`). The live-state readback (`input_device_states` and
      the tablet calibration in the state file) comes from snapshots the
      thread sends. Unset, libinput stays on the main loop as before.
    - Left: the thread moves the plane through `SharedPointer` and leaves
      motion to the main loop while that is constrained. `D-CURSOR-STALL`
      replaces the control gate of (c). Until then the cursor still freezes
      with the main loop.
- (c) A test hook that stalls the main loop, and a vkms proof that the plane
  follows injected motion during the stall. Done: the hook
  (`TUNA_PROOF_STALL_FILE`) and `D-CURSOR-STALL-CONTROL`, which shows that the
  plane freezes today. The proof itself, `D-CURSOR-STALL`, comes with the
  rest of (b2).
- (d) On by default, once the performance, pointer and lock lanes show no
  regression and the cursor stays responsive on a physical device under
  memory pressure.

## Amendment (2026-12-23): the thread boundary

The code sets two constraints on slice (b):

- The vendored `LibSeatSession` holds a `Weak` to an `Rc` with `RefCell`s
  (`third-party/smithay/src/backend/session/libseat.rs`), so the input thread
  must not use it. libinput opens and closes devices through it, at startup
  and on every hotplug.
- libinput contexts, and the devices, tools and events that belong to them,
  are not thread-safe and must not cross threads. The main loop holds devices
  and reads events today. A mutex around the context would not fix the
  libseat side.

Decision, revisable as evidence arrives:

- The input thread creates and owns the libinput context. Nothing of
  libinput's leaves it.
- Its open and close interface asks the main loop by message, and the main
  loop calls libseat. The thread waits for the answer to an open; the main
  loop never blocks waiting on the thread, so the two cannot deadlock. A
  device plugged in during a stall therefore holds the cursor until the main
  loop answers.
- The thread sends the main loop owned, `Send` event data.
- Device settings, keyboard LEDs, suspend and resume go to the thread as
  commands.

As built in the first part of (b2):

- **Batches.** All events of one libinput dispatch cross in one message, and
  the main loop hands them over in one dispatch. A VT switch makes libinput
  release the held buttons and remove the device in one dispatch, and the
  runtime cancels a strip move or resize only if it sees both together.
- **Startup is the exception to never waiting.** The backend's constructor
  waits until the thread has assigned the seat, so that a failure is still a
  startup error. It answers the thread's open and close requests meanwhile,
  so the two cannot deadlock, and a thread that dies is an error too. At
  shutdown nothing joins the thread; it ends when its channels close, and an
  open left without an answer fails with an errno.
- **Settings arrive a little later.** On the main loop a new device was
  configured before its next event was read. The thread may read events
  before the settings command arrives, and those use libinput's defaults.
- **Readback.** After an arrival, a removal or commands, the thread sends the
  libinput state of every device present. The main loop keeps the latest, and
  its message wakes the loop, which rewrites the state file.

## Alternatives

- **Atomic cursor commits from a second thread.** The modern interface, but
  each commit contends with the main loop's pending flip on the same CRTC
  (`EBUSY`), and the two threads would have to share Smithay's atomic state.
  Rejected for now.
- **Smithay's `DrmCompositor`.** It manages cursor and overlay planes itself,
  but adopting it rewrites the render path (damage, frame signatures, HDR,
  captures), and it would still commit from the main loop. Rejected for now;
  #1045's later steps may reopen it. Its step 2 did not: direct scanout
  queues a client's framebuffer on the same `GbmBufferedSurface`
  (`crates/compositor/src/drm/direct_scanout.rs`). Overlay planes still might.
  They wait for the direct-scanout measurement on a physical GPU
  ([how to take it](../testing/nested-proofs.md#measuring-direct-scanout-on-a-physical-gpu)),
  because rewriting the render path needs evidence that plane offload pays.
  This order is revisable.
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
- `D-CURSOR-STALL-CONTROL` in the same session: with the main loop held for
  3 s the kernel's plane does not follow injected motion, and it reaches the
  exact position afterwards. It is the control, not the stall proof.
- Unit tests in `crates/compositor/src/drm/input_event.rs` and `touch.rs`:
  records give the same manager inputs as the libinput events did. The
  drm-smoke input gates run the conversion on real libinput events.
- Unit tests in `crates/compositor/src/drm/devices.rs`: device ids are stable
  and never reused, a command for a device that left does nothing, and
  arrivals and removals give the LED and settings commands Mutter's rules ask
  for. Devices share a group id exactly when they are grouped, tool ids are
  never reused, and a command for a tool that left, or whose tablet was
  removed, does nothing. `D-POINTER-SETTINGS` and `D-KEYBOARD-LEDS` in
  `scripts/tuna-drm-smoke` read the results back from libinput and the
  kernel.
- Unit tests in `crates/compositor/src/drm/tablet.rs`: a tool record's raw
  axes, absolute position and relative motion give what the libinput events
  did. Tablets and pads pair by group id in either order, and their settings
  and those of a tool in proximity become the expected commands. `D-TABLET`
  in `scripts/tuna-drm-smoke` runs tool and pad records from an emulated
  Wacom pen and pad, and reads the calibration back from libinput.
- A compile-time assertion in `crates/compositor/src/drm/input_event.rs`:
  `SourceEvent` and `DeviceCommand` are `Send`.
- Unit tests in `crates/compositor/src/drm/input_thread.rs`, on doubles: opens
  and closes go through the main loop's session with its errnos, an open
  without an answer is an errno, one dispatch stays one batch in order,
  commands run in order, the thread ends with the main side, and a new
  readback replaces the last. The messages are asserted `Send` at compile
  time.
- `D-INPUT-THREAD` in `scripts/tuna-drm-smoke`: with the flag a `tuna-input`
  thread exists, and a live mouse key, an unplug and a replug reach libinput
  and its readback through it. Without the flag there is no such thread.
- Open: the rest of slice (b2) with `D-CURSOR-STALL`, and (d), including the
  physical-device check.
