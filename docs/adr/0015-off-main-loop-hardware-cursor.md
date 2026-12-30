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

Before this decision `main` had the composited cursor and two preparations:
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

**Input.** The input thread owns the libinput context. It moves the plane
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
- The main loop catching up never pulls the cursor back and never counts a
  motion twice ([as built](#as-built-in-the-second-part-of-b2)).
- The composited cursor is the fallback for whatever the plane cannot show:
  client cursor surfaces, animated or enlarged cursors, the magnifier, HDR,
  a tint in the shader, the lock screen, rotation,
  mirroring, an image that needs scaling or does not fit (at any output
  scale, [slice (d)(i)](#as-built-output-scales)), and any output
  whose driver refused a plane call. Changing between the two may double the
  pointer for a frame, never for longer, and never leaves it missing. A plane
  the driver refuses to hide is moved off the CRTC, and hiding it is retried
  with each frame.
- `TUNA_HW_CURSOR=1` turns the plane on. Unset, nothing changes.

**Slices.**

- (a) The plane behind the flag, moved from the main loop
  (`crates/compositor/src/drm/cursor_plane.rs`). This is step 1 of #1045: a
  pointer move is a plane update, not a repaint and page flip. Done. By
  itself it does not survive a main-loop stall.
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
  - (b2) The thread itself, behind `TUNA_HW_CURSOR=1`, in two parts. Done:
    - The thread owns the libinput context and sends the main loop its
      events (`crates/compositor/src/drm/input_thread.rs`,
      `D-INPUT-THREAD`). The live-state readback (`input_device_states` and
      the tablet calibration in the state file) comes from snapshots the
      thread sends. Unset, libinput stays on the main loop as before.
    - The thread moves the plane through `SharedPointer`
      (`crates/compositor/src/drm/cursor_thread.rs`) and leaves motion to
      the main loop while that is constrained.
- (c) A test hook that stalls the main loop, and a vkms proof that the plane
  follows injected motion during the stall. Done: the hook
  (`TUNA_PROOF_STALL_FILE`) and `D-CURSOR-STALL`. Before the thread moved the
  plane, a control gate in its place showed the plane frozen in the same
  measurement.
- (d) On by default, once the steps before it are done:
  - Done: on vkms the input thread honours pointer locks and the lock screen
    during a main-loop stall (`D-CURSOR-CONSTRAINED`).
  - Done: (i) the plane shows the pointer at output scales other than 1
    ([as built](#as-built-output-scales), `D-CURSOR-SCALED`).
  - Open:
    - (ii) No regression in the performance and pointer lanes with the flag
      on. Partly covered. The flag-on performance run passed and was read
      ([as read](#as-read-the-flag-on-performance-run)). Still open: the DRM
      lanes that run without the flag (`gnome-reference` in `marlin-vm` is
      GNOME-only), and CI's confirmation of
      `D-CURSOR-PLANE-LANES` ([as built](#as-built-the-flag-on-proof-passes)),
      which no run has recorded yet.
    - (iii) The cursor stays responsive on a physical device under memory
      pressure.
    - (iv) Turn the default on.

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

### As built in the second part of (b2)

- **Queue.** The thread is ahead of the main loop by the motion still in the
  channel. Before it sends a batch it records each relative motion's
  accelerated delta in a queue in `SharedPointer`, and the main loop takes
  one entry off for each motion record it receives. The plane belongs at the
  main loop's position plus the queued deltas, each clamped to the outputs as
  the main loop clamps it. A resync therefore neither rewinds the cursor nor
  counts a motion twice, and once the queue is empty both sides agree.
  The entry's delta moves into the main loop's position as it is taken, so
  the plane also holds between taking it and the resync.
- **Barrier.** Only the main loop can map an absolute motion. It is recorded
  as a barrier: the plane stops there until the main loop has its position.
- **Constrained.** While a constraint, the lock screen or a capture applies,
  the thread still records but moves nothing, and the plane is at the main
  loop's position alone.
- **One critical section.** Working out the position and issuing the move is
  one critical section for both threads, or an older position could
  overwrite a newer one. The cursor ioctls are the only I/O under that lock.
  Image uploads, logging and channel sends stay outside it. Either thread can
  so wait for the other's cursor ioctl, but not for anything else.
- **Armed planes only.** What the plane shows is still decided on the main
  loop. The thread moves a plane only between a successful show and the
  moment the main loop starts to take it away: hidden, retired for the
  composited cursor, reset for a mode change, a switched-off or removed
  output, or a VT switch.
- **Edge clamp.** A pointer that leaves its output during a stall holds the
  plane at that output's edge. The main loop moves the pointer to the other
  output when it runs, so the cursor never disappears meanwhile.
- **Errors.** A move the kernel refuses disarms the plane and is left for the
  main loop, which treats it as its own: a lost VT is no refusal, anything
  else falls back to the composited cursor for good. The thread goes on
  reading input.

### As built: output scales

Added on 2026-12-24, for slice (d)(i).

- The plane gets the image the composited sprite would load for the output's
  scale, and only when the sprite would draw it at its own pixel size. The
  compositor does not resample on the CPU, so anything else stays composited
  as `image-scaled`. That is the usual case for an Xcursor theme at a
  fractional scale, which downscales a larger image; a scalable theme is
  rasterized at the drawn size.
- The pointer, the output rects and the queued motion stay logical. Each plane
  carries its output's scale, and both threads convert to the CRTC's physical
  pixels in the same place. The hotspot is in image pixels.
- A scale that is not a positive number keeps the composited cursor
  (`output-scale`). The hardware cursor size limit still applies, so a large
  cursor at a high scale stays composited as `too-large`. A scaled panel
  whose theme or size needs resampling still gets the cursor that freezes in
  a stall.

### As built: the flag-on proof passes

Added on 2026-12-24, for part of slice (d)(ii). CI has yet to run these
passes; until it has passed them, they are no evidence.

- `scripts/tuna-drm-dual` (`drm-smoke`) and `scripts/tuna-dock-monitors-proof`
  (`hotplug`) run a second time with `TUNA_HW_CURSOR=1`. Their vkms configfs
  devices had primary planes only, on which every plane call is refused, so
  the second pass adds a cursor plane per CRTC. The first pass is unchanged.
- The second pass must show that it used the plane: a `tuna-input` thread, a
  plane in use over the desktop of each of two outputs, and no refused plane
  call in any compositor log (`D-HW-CURSOR-PLANE`).
- `scripts/tuna-drm-smoke` runs its pointer-settings session and its hot-corner
  sessions at scale 1.25 again with the flag. These require the thread and the
  reported planes, none refused, and no refused plane call in their logs, not a
  plane in use. Their logs and states go under `hw-cursor/`.
- Added on 2026-12-26: `scripts/tuna-hotplug-stress` (`hotplug`) runs its
  storm a second time with the flag, on a vkms device with a cursor plane per
  CRTC. After every connector has been unplugged and replugged,
  `D-HW-CURSOR-PLANE` requires the thread, each of the three outputs' planes
  in use over its desktop, and no refused plane call in the compositor log.
  The storm's own gates apply to this run too.
- Added on 2026-12-26: `scripts/tuna-idle-wakeups-proof` and
  `scripts/tuna-scroll-parity-proof` (`drm-smoke`) run a second time with the
  flag, under the same wakeup budgets and against the same Mutter reference.
  They require the thread and no refused plane call in their logs, not a plane
  in use, and the idle proof still writes no state file. Each keeps its lines
  in its own directory (`idle-wakeups-hw-cursor/`,
  `scroll-parity-hw-cursor/`).
- Added on 2026-12-26: `scripts/tuna-color-capture-proof --backend drm`
  (`colour-native`) checks the flag when `TUNA_HW_CURSOR=1` is set, and the
  job runs its HDR pass a second time with it
  (`colour-hdr-hw-cursor/`). Each compositor lifecycle must have a
  `tuna-input` thread and no refused plane call in its log, not a plane in
  use, since the guest's vkms may have primary planes only. The proof
  writes `hw-cursor.json` as its receipt. It adds no gate to
  `D-CURSOR-PLANE-LANES`.
- Added on 2026-12-26: the integration leg of `marlin-vm` (artifact
  `marlin-vm-integration`) runs its Tuna session with `TUNA_HW_CURSOR=1`.
  Only its image layer, `packaging/marlin/vm-lane/Containerfile.protocol-clients`,
  sets it, in the session's `environment.d`; the fresh-accounts boot runs on
  that leg's disk and so inherits it, and the other legs set it or not as
  their own bullets below say. The
  app-integration boot's `app-hw-cursor` probe reads the session's flag, the
  compositor's `tuna-input` thread and the journal's cursor plane lines. With
  the flag, V-PROTOCOL-CLIENTS, the last gate, fails unless the thread exists
  and no refused plane call was logged during the whole boot, and
  `app-integration/hw-cursor.json` is the receipt. It does not require a cursor
  plane in use, since virtio-vga may offer none. Without the flag the gates are
  unchanged. It adds no gate to `D-CURSOR-PLANE-LANES`.
- Added on 2026-12-26: the colour leg of `marlin-vm` (artifact
  `native-colour`) runs its Tuna session with `TUNA_HW_CURSOR=1` too. Only its
  image layer, `packaging/marlin/vm-lane/Containerfile.colour`, sets it, the
  same way as the integration leg. After the colour cases, `scripts/lib/colour_vm.py`
  calls the guest helper's `hw-cursor` action
  (`packaging/marlin/vm-lane/tuna-vm-colour`), which reads the flag from the
  original compositor's environment, its `tuna-input` thread and the boot
  journal's cursor plane lines. With the flag, the leg fails unless the thread
  exists and no refused plane call was logged, and
  `colour/native-colour-capture/hw-cursor.json` is the receipt. It does not
  require a cursor plane in use, since virgl or virtio-vga may offer none.
  Without the flag the leg is unchanged. It adds no gate to
  `D-CURSOR-PLANE-LANES`.
- Added on 2026-12-26: the explicit-sync leg of `marlin-vm` (artifact
  `native-explicit-sync`) runs with `TUNA_HW_CURSOR=1` too, in both of its
  compositors. Only its image layer,
  `packaging/marlin/vm-lane/Containerfile.explicit-sync`, sets it, the same way
  as the colour leg, and the guest helper passes it on to the second compositor
  it launches on the virtio-gpu device. After the cases,
  `scripts/lib/explicit_sync_vm.py` calls the helper's `hw-cursor` action
  (`scripts/lib/tuna-explicit-sync-guest.py`), which reads, for each
  compositor, the flag from its environment, its `tuna-input` thread and its
  cursor plane lines: the boot journal's for the display compositor, the proof
  compositor's own log for the second. With the flag, the leg fails unless both
  have the thread, and the proof compositor, on virtio-gpu, logged no refused
  plane call. The display compositor runs on std VGA (`bochs-drm`), which has
  no cursor plane, so its refused plane call is the composited cursor taking
  over: the receipt lists it under `refused` and does not fail on it.
  `explicit-sync/hw-cursor.json` is the receipt. It does not require a cursor
  plane in use. Without the flag the leg is unchanged. It adds no gate to
  `D-CURSOR-PLANE-LANES`.
- Added on 2026-12-26: the `tuna-reference` leg of `marlin-vm` (artifact
  `native-tuna-reference`) runs its Tuna session with `TUNA_HW_CURSOR=1`.
  `packaging/marlin/vm-lane/Containerfile.reference` writes it to
  `/usr/lib/environment.d/91-tuna-vm-hw-cursor.conf` only when
  `REFERENCE_SESSION` is `tuna`; the paired `gnome-reference` leg builds
  without it. After `collect_a11y_prefs`, `scripts/tuna-vm-lane`'s
  `native_reference_lane` calls `tuna-vm-gnome-reference`'s `hw-cursor`
  operation, which reads the flag from the UID-1000 `tuna-compositor`'s
  environment, its `tuna-input` thread and the boot journal's cursor plane
  lines. The leg fails unless the thread exists and no refused plane call was
  logged, and `hw-cursor.json` is the receipt. It does not require a cursor
  plane in use, since `virtio-vga` may offer none. It adds no gate to
  `D-CURSOR-PLANE-LANES`.
- Added on 2026-12-28: the lifecycle leg of `marlin-vm` (artifact `marlin-vm`,
  five boots) runs its Tuna session with `TUNA_HW_CURSOR=1` too.
  `packaging/marlin/vm-lane/Containerfile.lifecycle` appends it to
  `/usr/share/tuna-vm/environment.conf`, the same way as the colour leg, and
  `ci.yml` builds and retags that layer only for `matrix.profile == lifecycle`.
  After the session's ownership probe on each of the leg's five boots (not the
  integration leg's `--app-integration` boot, which `app-hw-cursor` already
  gates), `scripts/tuna-vm-lane` calls `tuna-vm-lifecycle`'s `hw-cursor`
  action, which reads the flag from the session compositor's environment, its
  `tuna-input` thread and the boot journal's cursor plane lines. With the flag, V-DISPLAY-MANAGER fails unless
  the thread exists and no refused plane call was logged by then, and
  `hw-cursor.json` is the receipt. It does not require a cursor plane in use,
  since `virtio-vga` may offer none. Without the flag, as on a lifecycle image
  restored from a retained product, nothing is checked. It adds no gate to
  `D-CURSOR-PLANE-LANES`. The fresh-accounts boot does not share this image: it
  runs on the integration leg's disk, so it has had the flag since the
  integration leg took it, and no probe gates it.
- Added on 2026-12-28: the `autotz` leg of `marlin-vm` (artifact
  `marlin-vm-autotz`) runs its Tuna session with `TUNA_HW_CURSOR=1` too.
  `packaging/marlin/vm-lane/Containerfile.autotz` appends it to
  `/usr/share/tuna-vm/environment.conf`, the same way as the lifecycle leg, and
  `ci.yml` builds and retags that layer only for `matrix.profile == autotz`.
  After the session's ownership probe on the current-build `--profile autotz`
  boot (not `--published`, and not the non-gating `--settings-probe` boot),
  `scripts/tuna-vm-lane` calls `hw_cursor_problems` with `label='autotz'` and
  `require_flag=True` (reusing `tuna-vm-lifecycle`'s `hw-cursor` action).
  `V-DISPLAY-MANAGER` fails unless the flag reached the compositor, the
  `tuna-input` thread exists, and no refused plane call was logged by then,
  and `hw-cursor.json` is the receipt. It does not require a cursor plane in
  use, since `virtio-vga` may offer none. It adds no gate to
  `D-CURSOR-PLANE-LANES`.
- Added on 2026-12-28: the `native-core-apps` legs of `marlin-vm` (six
  `core-apps-leg` boots `basic`, `data`, `calendar`, `media`, `system` and
  `web`, built from `core-apps-image`) run their Tuna sessions with
  `TUNA_HW_CURSOR=1` too. `packaging/marlin/vm-lane/Containerfile.core-apps`
  appends it to `/usr/share/tuna-vm/environment.conf`, the same way as the
  lifecycle and `autotz` legs, and `.github/workflows/ci.yml`'s
  `core-apps-image` job builds and retags that layer. After the session's
  ownership probe on each `--profile core-apps` boot, `scripts/tuna-vm-lane`
  calls `hw_cursor_problems` with `label=f"core-apps-{a.core_leg}"` and
  `require_flag=True` (reusing `packaging/marlin/vm-lane/tuna-vm-lifecycle`'s
  `hw-cursor` action). `V-DISPLAY-MANAGER` (and thus the leg's
  `core-apps-leg.json` receipt) fails unless the flag reached the compositor,
  the `tuna-input` thread exists, and no refused plane call was logged by
  then, and `hw-cursor.json` is the receipt. It does not require a cursor
  plane in use, since `virtio-vga` may offer none. It adds no gate to
  `D-CURSOR-PLANE-LANES`.
- Added on 2026-12-29: the report-only `suite-search` leg of `marlin-vm`
  (artifact `marlin-vm-suite-search`) runs its Tuna session with
  `TUNA_HW_CURSOR=1` too.
  `packaging/marlin/vm-lane/Containerfile.suite-search` appends it to
  `/usr/share/tuna-vm/environment.conf`, and `ci.yml` builds and retags that
  layer only for `matrix.profile == suite-search`. After the session's
  ownership probe on each current-build boot, `scripts/tuna-vm-lane` calls
  `hw_cursor_problems` with `label='suite-search'` and `require_flag=True`, so
  `V-DISPLAY-MANAGER` fails as on the `autotz` leg, and `hw-cursor.json` is the
  receipt. The leg stays report-only: the job continues on its error, the
  parity ledger does not read it, and it runs on schedule and dispatch only, so
  no pull request run exercises it. It adds no gate to `D-CURSOR-PLANE-LANES`.
- Added on 2026-12-29: the `smartcard-unlock` leg of `marlin-vm` (artifact
  `marlin-vm-smartcard`) runs its Tuna session with `TUNA_HW_CURSOR=1` too.
  `packaging/marlin/vm-lane/Containerfile.smartcard-hw-cursor` appends it to
  `/usr/share/tuna-vm/environment.conf`, and `ci.yml` builds and retags that
  layer on the image of `Containerfile.smartcard`, only for
  `matrix.profile == smartcard-unlock`. After the session's ownership probe,
  `scripts/tuna-vm-lane` calls `hw_cursor_problems` with
  `label='smartcard-unlock'` and `require_flag=True`, so `V-DISPLAY-MANAGER`
  fails as on the `autotz` leg, and `hw-cursor.json` is the receipt. The
  smart-card gate is unchanged, and it adds no gate to `D-CURSOR-PLANE-LANES`.
  The `hw-cursor.json` of runs 52698903219, 52705251498 and 52725983242 shows
  the thread and no problems.
- `D-CURSOR-PLANE-LANES` is written by the `parity-ledger` job, the one place
  that has both lanes' artifacts, only when every gate of these passes passed
  (`scripts/lib/drm_hw_cursor.py`).

Which lanes build a DRM backend, and so can read the flag at all:

- With the flag, in these passes: `drm-smoke`, `hotplug`, `colour-native` and
  the integration, colour, explicit-sync, tuna-reference, lifecycle, autotz,
  suite-search, smartcard-unlock and native-core-apps legs of `marlin-vm`, as above. The fresh-accounts boot inherits the
  flag from the integration leg's image, and the non-gating `--settings-probe`
  boot inherits it from the autotz leg's disk, both without a gate. Other
  sessions of `scripts/tuna-drm-smoke` already set it (`D-CURSOR-*`,
  `D-INPUT-THREAD`, `D-DIRECT-SCANOUT` and their neighbours). The hotplug
  storm and the idle wakeup and scroll parity proofs run both ways. The
  nightly storm (`.github/workflows/stress.yml`) does not set the flag.
- Without it: the rest of `scripts/tuna-drm-smoke`, `gnome-reference`
  (GNOME-only), the other colour-native passes, the published-image nightly
  (`Containerfile.published`), and the performance samples
  (`.github/workflows/performance-baseline.yml`) unless dispatched with
  `hw_cursor`.
- The nested lanes (`journey`, `desktop-proofs`, `gtk-shell` and the others on
  the winit backend) build no DRM backend and never read the flag. They say
  nothing about it.

The performance samples can now be taken with the flag on: dispatch
`performance-baseline.yml` with `hw_cursor`. It is off by default, so nightly
and pull request runs still do not set it. With it, both profiles build the
Tuna session with `TUNA_HW_CURSOR=1`, label their reports
`observer_hw_cursor=true`, and fail a Tuna run whose `tuna-compositor` has no
`tuna-input` thread. A cursor plane in use is not required. Sampled metrics and
budgets are unchanged. Such a run uploads `marlin-performance-hw-cursor`, not
`marlin-performance`, so the site never publishes it as the default benchmark;
the gate result and summary say it ran with the flag, and `tuna-perf-gate
propose` refuses it. It cannot be combined with a disk export, which builds a
GNOME fixture.

The first such run has been read
([as read](#as-read-the-flag-on-performance-run)). `D-CURSOR-COST` still
records software-rendering figures from vkms without a threshold. (ii) stays
open for the DRM lanes listed without the flag (`gnome-reference` in
`marlin-vm` is GNOME-only) and the
CI confirmation of `D-CURSOR-PLANE-LANES`.

### As read: the flag-on performance run

Added on 2026-12-26, for part of slice (d)(ii). Source:
[`performance-baseline.yml` run 51966505372](https://github.com/tuna-os/tuna-desktop/actions/runs/51966505372),
dispatched with `hw_cursor`, artifact `marlin-performance-hw-cursor`. The
numbers below come from its `perf-gate.json`. The artifact is not committed.

- **Host.** AMD EPYC 9V45 96-Core Processor, running each session in a QEMU VM
  (4 vCPUs, 6144 MiB, 1280x800, `virtio-vga`, KVM). The reference is stock
  GNOME Shell 51.0.
- **Pairs.** One profile (`stock`), 3 GNOME and Tuna pairs, no refused
  sessions. Every report is labelled `observer_hw_cursor=true`, and
  `tuna-vm-perf` fails a Tuna run whose compositor has no `tuna-input` thread,
  so each Tuna session had one. The kernel vblank attribution was available
  for repeats 2 and 3. Repeat 1's was rejected because the kernel observer
  missed probe hits during an IRQ re-entry. It is diagnostic only and gates
  nothing.
- **Budgets.** All 23 enforced budgets have `status: pass`. Ratios are Tuna
  over GNOME, from the same pairs, with 90% bootstrap confidence intervals
  (1000 replicates, 3-interval blocks). They compare Tuna with the flag on
  against GNOME. They are not a flag-on against flag-off comparison.

  | Metric | Ratio | 90% CI | Budget |
  | --- | --- | --- | --- |
  | `cpu.frames.total.mean` | 0.356 | 0.314 to 0.446 | 1.0 |
  | `cpu.typing.total.mean` | 0.777 | 0.455 to 1.228 | 1.35 |
  | `cpu.overview.total.mean` | 0.792 | 0.683 to 0.849 | 1.45 |
  | `cpu.workspaces.total.mean` | 0.676 | 0.589 to 0.744 | 1.35 |
  | `cpu.window_cycling.total.mean` | 0.610 | 0.512 to 0.733 | 1.45 |
  | `cpu.whole.total.p50` | 0.273 | 0.250 to 0.333 | 1.85 |
  | `frame_pacing.interval_ms.p95` | 1.000 (13.335 ms both) | 1.0 to 1.0 | 1.0 |
  | `frame_pacing.interval_ms.p99` | 0.500 (13.335 ms against 26.669 ms) | 0.500 to 0.500 | 1.0 |
  | `overview.response_ms.p50` | 0.995 (159.4 ms against 159.8 ms) | 0.892 to 1.009 | 1.15 |
  | `overview.response_ms.p95` | 0.559 (216.8 ms against 354.1 ms) | 0.439 to 0.874 | 1.0 |

- **Rows that are not clean passes.**
  - `cpu.idle.total.p95` passes (0.9999, ceiling 5%), but `meets_target` is
    false and `decision_stable` is false. Its interval is 0.0 to 3.0, and
    both sessions' p95 is 1.0% of one core.
  - `pss.whole.desktop.p50` is `warn` (ratio 1.014, interval 0.989 to 1.023,
    `meets_target: false`, `decision_stable: false`). It is not enforced.
- **Memory criterion.** Not enforced; target ratio 1.0, Tuna over GNOME, p50:

  | Metric | Tuna | GNOME | Ratio | Meets target |
  | --- | --- | --- | --- | --- |
  | `pss.idle.desktop.p50` | 258.2 MiB | 269.9 MiB | 0.956 | yes |
  | `pss.idle.total.p50` | 461.8 MiB | 487.3 MiB | 0.948 | yes |
  | `pss.whole.desktop.p50` | 261.4 MiB | 258.1 MiB | 1.014 | no |
  | `pss.whole.total.p50` | 735.1 MiB | 872.7 MiB | 0.843 | yes |

- **Limitation.** The guest has no physical GPU. Each Tuna session logs
  `OpenGL is llvmpipe`, and the VM's `virtio-vga` is a virtual device, so the
  run says nothing about a physical GPU. The run does not require a cursor
  plane in use, only the `tuna-input` thread. It shows that the flag costs no
  enforced budget on this fixture. It does not show that the cursor stays
  responsive under pressure, which is (iii).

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

- Some drivers may block a legacy cursor call behind a pending commit. The
  main loop waits for such a call too, its own or the thread's, which can
  delay a frame. That is one reason the flag starts off.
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
- `D-CURSOR-STALL` in the same session: with the main loop held for 3 s the
  kernel's plane follows injected motion exactly, and the pointer and the
  plane are at that same position afterwards.
- `D-CURSOR-CONSTRAINED`, last in that session: in the same stall the
  kernel's plane holds its exact position under a client's pointer lock,
  follows the motion once the lock is gone, and has no framebuffer on the
  lock screen. The `drm-smoke` lane, which runs this gate and `D-CURSOR-STALL`
  on vkms, passed in CI run 51576077466 on commit 99349b464.
- Unit tests in `crates/compositor/src/drm/cursor_plane.rs` and
  `cursor_thread.rs`, on a kernel double: the plane follows while the main
  side does nothing, a main loop that is behind does not pull it back, edges,
  constraints, barriers, disarmed planes, both kinds of refused move, and the
  edge clamp.
- Unit tests for scales 2, 1.5 and 1.25 in
  `crates/compositor/src/drm/cursor_plane.rs` (an output away from the
  origin, the input thread's move, both edges, a change of scale) and in
  `crates/compositor/src/cursor.rs` (which images need resampling).
- `D-CURSOR-SCALED` in `scripts/tuna-drm-smoke`: at scale 2 the kernel's
  plane moves by twice the injected logical motion, also during a main-loop
  stall.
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
- `D-CURSOR-PLANE-LANES`: the flag-on passes above. Unit tests of their
  check and of the gate are in `scripts/tests/test_drm_hw_cursor.py`.
- The flag-on performance run, read in
  [as read](#as-read-the-flag-on-performance-run): all enforced budgets
  passed in run 51966505372, and the `tuna-input` thread was confirmed in
  each Tuna session.
- Open: the rest of (d)(ii) (the DRM lanes without the flag —
  `gnome-reference` in `marlin-vm` is GNOME-only — and CI's confirmation of `D-CURSOR-PLANE-LANES`), then (iii),
  the check on a physical device under memory pressure
  ([runbook](../hardware-qualification.md#cursor-under-memory-pressure-1931)),
  and (iv).
