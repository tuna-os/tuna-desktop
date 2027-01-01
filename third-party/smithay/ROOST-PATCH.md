# Roost Smithay 0.7.1 additive patches

Source: published crates.io smithay 0.7.1, upstream tag v0.7.1,
crate VCS commit 0d24b4a3989d3ffc7c558e702732f0534cd86f25.
Published crate SHA256: ceb642472a691bf1bd765ec0373f82bbaf45e0f9437be27bf3daa1e7d1ddd05d.
Original MIT license retained as LICENSE.txt. Version remains 0.7.1.

Re-vendored 2026-12-18 from 0.7.0 (#2041). The 0.7.0 to 0.7.1 delta is one
source change, the bounds-checked cursor-plane copy in
src/backend/drm/compositor/mod.rs, plus the version bump. No local patch
touches that file, so all 47 *-PATCH.diff files re-apply unchanged and none
was dropped. The per-patch notes below still say "0.7.0" where they were
written; they describe the base the patch was first made against.

Roost issue #219 needs to advertise a reserved X11 display before starting
XWayland. The additive XWaylandSockets owner prepares and retains Smithay's
existing display lock and listening sockets without spawning a process.
Borrowed listening FDs permit readiness watches. XWayland::spawn_on_sockets
consumes that exact owner, retaining queued first-client bytes and Smithay's
private ClientData construction. The existing spawn API delegates unchanged.

The socket preparation patch changes src/xwayland/mod.rs and xserver.rs. The socket
handoff regression test sends real bytes before transferring the owner.
This source lives outside Cargo's registry vendor directory so factory
cargo vendor --locked vendor remains a separate offline dependency closure.

Issue #62 additionally changes src/backend/drm/surface/gbm.rs; its isolated
source diff is retained in SLEEP-RESET-API-PATCH.diff. The additive
GbmBufferedSurface::discard_pending_frames API removes pending_fb, queued_fb
and next_fb without calling submit or marking a buffer presented. It returns
at most two user-data entries so Roost can explicitly discard abandoned
presentation feedback. current_fb remains retained until KMS reset. This
avoids frame_submitted's implicit queued-frame submission during S3 recovery;
Roost resets the buffer pool and KMS state, then drains obsolete queued DRM
vblank completions before queuing the locked scene. Existing APIs and the
pinned 0.7.0 version remain unchanged.

GPU reset recovery additionally changes src/backend/egl/context.rs and
src/backend/renderer/utils/wayland.rs. The additive EGLContext::new_robust
constructor opts into EGL_EXT_create_context_robustness when the display
advertises it, requesting robust access and EGL_LOSE_CONTEXT_ON_RESET_EXT.
EGLContext::is_robust reports whether robustness was requested; displays
without the extension retain the existing context attributes and report false.
RendererSurfaceState's additive clear_renderer_data API drops renderer-owned
textures and context bookkeeping while retaining the committed Wayland buffer
for re-import, and reports whether release_imported_shm_buffer (#1084) already
sent that buffer back, so the caller knows its client may be drawing into it.
The additive forget_uploaded_damage makes the next attached buffer upload
whole after such a read, and import_surface skips a buffer that was released
early and then destroyed: its memory may be freed, and the failed read would be
posted as that client's protocol error. GlesRenderer::graphics_reset_status safely queries the
core/KHR/EXT reset-status entry points within its active EGL context, keeping
the raw function-pointer boundary inside Smithay. Existing constructors are
unchanged. The isolated source diff is retained in
EGL-ROBUSTNESS-API-PATCH.diff.

Issue #346 additionally changes src/input/keyboard/mod.rs. The additive
KeyboardHandle::input_discard API advances physical/XKB state without
calling client or grab input, and removes consumed releases from the held
keys advertised on subsequent focus enter. Modifier changes from intercepted
input are retained until the next forwarded event, so a wake shield cannot
leave the focused client with a stale modifier mask. Real wl_keyboard tests
cover consumed releases, focus-enter key arrays, and same-focus modifier
updates without forwarding the consumed event. The pinned version stays 0.7.0.

Issue #410 additionally completes EWMH window-type recognition in
src/xwayland/xwm/mod.rs and surface.rs. The four previously unrecognized
Desktop, Dock, Combo and Dnd atoms now retain their real type instead of
falling through to no recognized type (which consumers treat as Normal).
WmWindowType gains those four variants. The cached property's first recognized
atom still wins in client preference order, and property change handling is
unchanged. Roost uses this complete type metadata to exclude auxiliary X11
roles from GNOME GetWindows while preserving Normal/Dialog/Utility. The
isolated diff is retained in WINDOW-TYPE-API-PATCH.diff. This is a source API
extension at pinned 0.7.0; no upstream match in the tree is exhaustive over
these variants. Factory packaging must include the final patched source.

Issue #655 additionally changes src/wayland/selection/data_device/dnd_grab.rs
and mod.rs. Upstream offers no way to cancel a client drag: unsetting the
DnDGrab runs its drop path, which still delivers wl_data_device.drop to an
accepted offer. The additive client_dnd_active and cancel_client_dnd
functions let Roost implement Mutter's drag grab, where Escape cancels the
drag. Cancellation marks the offer inactive under the grab lock, then
unsets the grab: the target gets leave, the source cancelled, and Accept,
SetActions or Receive requests already in flight cannot revive the offer.
A drop whose origin or source died is cancelled the same way, and the
terminal path runs once. Real socketpair tests in
crates/compositor/tests/data_device.rs cover pointer and touch drags, with
and without an icon or a source, and a normal drop that can still Finish.
The isolated diff is retained in DND-CANCEL-API-PATCH.diff; the pinned
version stays 0.7.0.

Issue #346 additionally changes src/input/keyboard/mod.rs for GNOME's input
sources and remembered Num Lock. The additive
KeyboardHandle::set_xkb_config_keeping_locks replaces the keymap as
set_xkb_config does, but carries the latched and locked modifiers and the
locked layout over to the new state (a layout past the new keymap's last
falls back to the first), as mutter's meta_wayland_keyboard_update_xkb_state
keeps them; clients receive the new keymap with those modifiers. The
additive XkbContext::set_modifier_locked locks or unlocks one named modifier
(Num Lock at startup), keeping the others and the layout, and reports the
change through with_xkb_state's usual modifier and LED notification. The
additive Xkb::locked_layout reads the locked layout beside active_layout's
effective one, so the compositor can report an XKB group toggle but not a
group that is only held. The existing set_xkb_config is unchanged. The
isolated diff is retained in KEYMAP-STATE-API-PATCH.diff; the pinned version
stays 0.7.0.

Issues #503 and #782 additionally change src/backend/renderer/gles/mod.rs
and texture.rs so that a GLES frame creates one texture read fence instead of
one per texture draw. Upstream TextureSync::update_read ran glFenceSync after
every draw. llvmpipe flushes and rasterizes its scene at each fence, so a frame
was rasterized once per drawn element: one GTK4 commit woke the rasterizer
threads about 4.5 times. A frame drawing through an unshared EGL context now
records the textures it reads and, in finish_internal (which Drop also runs
for frames never finished), creates one fence before the frame's flush and
gives it to all of them. An unshared context orders its own commands, and no
other context can reach its textures until the frame ends. Before the fence is
created, the context waits for each texture's previous fence, so the new fence
also covers reads from a context that shared the texture before. A draw
through a shared context (EGLContext::is_shared) still fences while it holds
the texture's read lock, as upstream does, because another thread may take
the write lock as soon as the draw returns; it also fences reads deferred
before the context became shared. Writers still wait for the read fence when
they take the write lock. The read fence, now reference counted, moves out of
the TextureSync RwLock into a ReadSync slot: after a leaked frame, the next
frame's target may hold the write lock of a texture that frame fences.
GL tests in per_frame_read_fence_tests (surfaceless Mesa EGL) cover several
cases: one fence for every texture of a frame, a new fence for each frame,
frames dropped without finish, per-draw fences for shared contexts, and an
upload from a later shared context that must not change a finished frame.
The isolated diff is retained in PER-FRAME-READ-FENCE-PATCH.diff; the
pinned version stays 0.7.0.

Issue #349 additionally changes src/wayland/seat/keyboard.rs and
src/wayland/text_input/mod.rs for GNOME's on-screen keyboard. Upstream
sends zwp_text_input_v3 enter and leave only while an input method
instance exists, so without IBus a text field never learns it has focus
and never enables its text input. Mutter announces text-input focus
unconditionally (meta-wayland-text-input.c), and GNOME's on-screen
keyboard follows that input-method focus; keyboard focus enter and leave
now always send text-input enter and leave, and a text input created
while its client already holds the keyboard (GTK binds it after its first
keyboard enter) is sent enter at once, that instance alone, as
meta_wayland_text_input_create_new_resource does. Input-method
deactivation stays gated on an instance, and text-input requests without
an input method are still discarded by Smithay (Roost tracks them itself
before Smithay dispatches them). Issue #1288 additionally changes
src/wayland/input_method/mod.rs: upstream replays text-input enter to the
focused field when an input method binds, because enter was withheld until
then. With enter now sent on every keyboard enter, that replay was a second
enter without a leave; it is now a balanced leave and enter, so a field
whose enable was discarded before the input method existed still enables
for it (the IBus bridge starting or restarting while a field is focused).
The isolated diff is retained in
TEXT-INPUT-FOCUS-API-PATCH.diff; the pinned version stays 0.7.0.

Issue #349's IBus OSK route additionally changes
src/wayland/input_method/input_method_handle.rs. The additive
InputMethodHandle::instance_serial API returns the current input-method done
epoch only to the client owning that instance. The compositor uses it to order
private virtual text with the supervised bridge's existing focus stream and to
reject stale fallback replies, without exposing another client's input state.
Actual Wayland consumer regressions cover denied ordinary-client binding,
mixed raw/commit ordering, and rejection across focus retirement and lock.
The isolated diff is retained in INPUT-METHOD-EPOCH-API-PATCH.diff; the pinned
version stays 0.7.0.

Issue #349's held-delete fallback also changes `src/input/keyboard/mod.rs`
and `src/wayland/input_method/input_method_handle.rs`. A keyboard retains a
weak reference to its current input-method keyboard grab, registered when the
grab receives its initial repeat information. `change_repeat_info` now sends
live settings to that grab as well as ordinary `wl_keyboard` resources;
`send_keymap` likewise publishes replacement keymaps and modifiers. Without
these events the bridge could not honor repeat disabling or retire an old
held key when the keyboard layout changed. The weak reference creates no
ownership cycle and is replaced when a new grab is installed. Keyboard-grab
`unset` clears the registration only when it names the retiring resource, so
a retired grab is never rearmed and a replacement's registration survives.
The real Wayland consumer regression
`input_method_grab_receives_live_repeat_settings_and_usable_keymaps`
drives the production settings consumer, receives live repeat enable/disable,
and parses the replacement keymap to interpret the German Z key correctly.
The isolated delta is `INPUT-METHOD-REPEAT-API-PATCH.diff`; the pinned version
remains 0.7.0.

Issue #366 changes src/wayland/session_lock/lock.rs: the lock surface's
pre-commit hook returns early once the client destroyed the
ext_session_lock_surface_v1 role object. After unlock_and_destroy, GTK
destroys the role object and then unmaps the wl_surface (attaches NULL); the
protocol's NULL-buffer and dimension errors apply only while the surface has
the lock-surface role, and posting them on the dead role object disconnected
the shell. The GTK lock-screen proof (scripts/tuna-lock-auth-proof) relocks
after each unlock and covers it. The isolated diff is retained in
LOCK-SURFACE-UNMAP-PATCH.diff; the pinned version stays 0.7.0.

The X11 input-focus fix changes src/xwayland/xwm/surface.rs. Roost's seat
keyboard focus is the X11 window's Xwayland wl_surface, so the X half of
X11Surface's KeyboardTarget enter/leave (SetInputFocus and WM_TAKE_FOCUS by
the ICCCM input mode) never ran: the X server stayed PointerRoot and keys
went to whichever X11 window was under the X pointer. The additive
X11Surface::set_input_focus performs exactly that X half, as Mutter's
meta_x11_display_set_input_focus does; enter/leave are unchanged. The
nested proof G-X11-INPUT-FOCUS (scripts/tuna-gtk-shell-proof) covers it.
The isolated diff is retained in X11-INPUT-FOCUS-API-PATCH.diff; the pinned
version stays 0.7.0.

Issue #341 (wp_color_management_v1 / wp_color_representation_v1) adds two
small APIs. RendererSurfaceState::invalidate_buffer
(src/backend/renderer/utils/wayland.rs) drops the cached textures and marks
the whole buffer damaged, so a surface whose image description or colour
representation changed on commit repaints without new client damage, as
Mutter redraws an actor whose colour state changed. A wl_shm buffer that
release_imported_shm_buffer (#1084) already released keeps its textures,
which are the only copy once the client may draw into it again; only the
damage is added. The isolated diff is retained in
COLOR-DAMAGE-API-PATCH.diff and applies on top of
SHM-EARLY-RELEASE-PATCH.diff.

The same issue adds EGL YCbCr conversion hints at dmabuf import
(src/backend/egl, src/backend/renderer/gles). EGLDisplay::create_image_from_dmabuf
takes an optional YuvConversion (EGL_YUV_COLOR_SPACE_HINT_EXT and
EGL_SAMPLE_RANGE_HINT_EXT, BT.601/709/2020 at full or narrow range), a
YuvConversionHint in a surface's data_map selects it for that surface's
buffers, and the GLES renderer's dmabuf cache re-imports a buffer when its
conversion changes. Without a hint the driver default applies, as before,
only for ordinary imports; identity YCbCr never uses that converted result.
The isolated diff is retained in YUV-CONVERSION-API-PATCH.diff; the pinned
version stays 0.7.0.

Identity YCbCr additionally uses the isolated RAW-YUV-PLANES-API-PATCH.diff:
Dmabuf::flags exposes interlacing/orientation metadata,
GlesRenderer::import_dmabuf_raw imports a single RGB component view only
when EGL advertises non-external sampling for its exact format/modifier,
and GlesFrame::with_texture_bindings holds the additional textures' read
locks through the draw, waits for uploads, retains texture lifetimes and
uses the existing per-frame/shared-context read-fence policy. It allocates
no per-draw binding/lock vectors. EGL/GL view-import errors are returned,
never retried through a driver YUV conversion. These APIs are independently
implemented Smithay plumbing under the retained MIT license, not copied
Mutter shader code. The pinned version remains 0.7.0.

The compositor builds zero-copy views using duplicated dma-buf descriptors,
original plane offsets/strides and explicit linear layout; it never copies
production pixels to the CPU. Representable layouts are NV12/NV21,
NV16/NV61, NV24/NV42, P010/P012/P016/P210, 8-bit three-plane YUV/YVU
410/411/420/422/444, AYUV/XYUV8888 and packed YUYV/YVYU/UYVY/VYUY.
R16/GR1616 views preserve normalized high-bit-depth samples as Mutter does,
provided the EGL driver actually advertises and accepts those views.
Opaque/implicit modifiers, auxiliary compression planes, interlacing,
unsupported packed/tiled layouts, and unsupported raw RGB views are
refused with a representation pixel-format error and are not drawn through
a guessed default conversion. Explicitly linear, subsampling-aligned sizes
are required; this deliberately does not claim every advertised original
YUV modifier is separately importable as RGB component planes.

Layout/source evidence is Mutter 51.0 commit
138a14fbeef09d49ebf5be8a0cb83b042dd5c841 from the official GNOME GitLab
repository: src/compositor/meta-multi-texture-format.c:34-43,346-608 and
src/common/meta-cogl-drm-formats.h:72-75. The former is GPL-2.0-or-later,
Copyright 2018 Barco NV, authored by Niels De Graef. Compositor shader/layout
sources retain that attribution and select GPL-3.0-or-later; the upstream
identity-limited shader's unmatched parentheses are not reproduced.
Limited identity expands each distinct raw Y/U/V channel independently as
`(sample - 16/255) * (255/219)` before alpha and colour transforms.

GPU regressions in color_render/raw_tests.rs cover every sampling layout,
distinct out-of-neutral channels, full/limited boundaries and transparent
AYUV. An opt-in real dma-buf qualification test uses Linux DMA-heap
allocation plus DMA_BUF_IOCTL_SYNC and EGL imports: set
TUNA_COLOR_DMABUF_HEAP to an accessible DMA heap and either
TUNA_COLOR_DRM_RENDER_NODE to the intended DRM device (GBM/EGL) or
TUNA_COLOR_EGL_SURFACELESS=1 (Mesa's surfaceless platform), then run
real_dmabuf_identity_component_import_qualification with the drm feature.
Explicit qualification fails if any required raw view cannot be imported;
without those environment variables it reports a skip, not qualification.
No execution of these added regressions is asserted by this patch record.

The independent native producer example tuna-color-yuv-client exercises
the complete wl_buffer import and colour-representation commit path with
real DMA-heap storage. It supports NV12/P010/AYUV, identity and
BT.601/709/2020 at both ranges, and an unset-coefficients BT.709-limited
control. It refuses an original YUV format not advertised with explicit
LINEAR; no fallback to SHM, memfd or another coefficient matrix exists.
The READY line contains independently calculated expected RGB, not a
producer-side rendering result. The capture proof's external-yuv mode can
consume it as --color-client target/debug/examples/tuna-color-yuv-client;
select formats/coefficients through TUNA_COLOR_YUV_FORMAT and
TUNA_COLOR_YUV_COEFFICIENTS (or the example's --format/--coeff options).

A concrete headless positive-qualification invocation, as CI's drm-smoke
runs it through scripts/tuna-color-yuv-proof on a host without a render node
(where llvmpipe maps the foreign dma-buf itself), is:
`TUNA_COLOR_DMABUF_HEAP=/dev/dma_heap/system TUNA_COLOR_EGL_SURFACELESS=1 cargo test -p tuna-compositor --features drm real_dmabuf_identity_component_import_qualification -- --nocapture`.
With TUNA_COLOR_DRM_RENDER_NODE instead, the selected GBM device needs no
connected monitor. virtio-gpu with virgl 3D cannot import a DMA-heap buffer
at all (its sg-table PRIME import returns -ENODEV).
A primary card such as
/dev/dri/card0 can be supplied instead of a render node; the code does not
require a DRM render-node type. However vkms/KMS swrast alone does not establish
positive YUV capability: the active EGL driver must advertise and accept
the original YUV format and its non-external RGB component views, and the
kernel must expose an accessible real DMA heap. Missing capabilities are
reported failures/skips, not a successful pixel qualification. A native
compositor using that device can run the producer with, for example,
`TUNA_COLOR_DMABUF_HEAP=/dev/dma_heap/system TUNA_COLOR_YUV_FORMAT=p010 TUNA_COLOR_YUV_COEFFICIENTS=identity-limited target/debug/examples/tuna-color-yuv-client`;
the consumer must compare actual scanout/captured pixels to READY.

Native FP16 composition also requires the default Smithay copy shader to
preserve extended-range texture samples. The isolated
FP16-SAMPLER-PRECISION-PATCH.diff changes only the sampler2D and
samplerExternalOES precision qualifiers in
src/backend/renderer/gles/shaders/implicit/texture.frag to highp where
GL_FRAGMENT_PRECISION_HIGH is available. GLES2 implementations without
fragment highp retain the original SDR sampler declarations; native HDR
admission separately rejects insufficient fragment precision.
This independently implemented MIT-licensed shader qualifier change does
not change ordinary normalized SDR sampling or the pinned version.

Issue #364 changes src/wayland/shell/xdg/mod.rs: xdg_wm_base is created at
version 7, as Mutter 51 advertises it (META_XDG_WM_BASE_VERSION). Version 7
adds only the four xdg_toplevel constrained_* states. A configure keeps
every state a client's bind can name and drops the rest: tiled states below
version 2, suspended below 6 and constrained below 7, the same version
gates as Mutter's fill_states (meta-wayland-xdg-shell.c). Roost sets the
states from Mutter's edge constraints. Real-client tests in
crates/compositor/tests/windows.rs bind versions 7 and 6 and read the
configure states. The isolated diff is retained in
XDG-WM-BASE-7-PATCH.diff; the pinned version stays 0.7.0.

Issue #364 additionally changes src/wayland/xdg_foreign/mod.rs and
handlers.rs: zxdg_exporter_v1 and zxdg_importer_v1 join the v2 globals,
sharing one handle table, as Mutter's meta-wayland-legacy-xdg-foreign.c
calls the same export and import functions as v2. GTK 3 exports with v1 and
the portal imports with v2, so each version imports the other's handles.
Each import now parents at most one child (Mutter's imported->parent_of;
upstream kept one child per export, so a second importer replaced the
first's relationship), and revoking an export sends destroyed to every
import and clears the parents they set, as meta_wayland_xdg_exported_destroy
does; upstream only cleared the parent. An import of an unknown handle is
destroyed at once, as before. An invalid v1 parent posts error 0 on the
import, Mutter's WL_DISPLAY_ERROR_INVALID_OBJECT, since zxdg_imported_v1 has
no error enum. Real socketpair tests in
crates/compositor/tests/protocol_gaps.rs cover v1 export with v2 import, v2
export with v1 import, revocation and unknown handles. The isolated diff is
retained in XDG-FOREIGN-V1-PATCH.diff; the pinned version stays 0.7.0.

Issues #364 and #588 change src/wayland/drm_lease/mod.rs, with a crate-private
accessor in src/backend/drm/device/mod.rs and a crate-private re-export in
src/backend/drm/mod.rs, for wp_drm_lease_device_v1 as Mutter 51 offers it
(meta-wayland-drm-lease.c, meta-drm-lease.c). DrmLeaseBuilder is now Clone
and shares its device's plane claims: a compositor keeps an empty builder and
claims planes on a clone (DrmLeaseBuilder::claim_plane) when a request
arrives, as the lease handler has no access to the DrmDevice. The additive
DrmLeaseState::revoke_lease ends a lease from the compositor's side (finished,
connectors offered again), for Mutter's update_leases (a lessee the kernel
destroyed because its client closed the lease fd) and update_connectors (a
leased connector unplugged). Request validation follows
wp_drm_lease_request_request_connector and wp_drm_lease_request_submit: a
connector of another lease device posts wrong_device and a repeated one
duplicate_connector when it is requested (upstream checked only at submit
and posted wrong_device for a withdrawn connector); an empty submit posts
empty_lease and stops (upstream went on to call the handler); a connector
withdrawn since it was requested fails the lease with finished. A binding
that cannot open a non-master DRM fd stays pending without events, as
Mutter's lease_device_bind keeps it, until
DrmLeaseState::retry_pending_binds (session activation); upstream sent the
released destructor from inside the bind, which made wayland-backend panic
on the destroyed object, and refused to create the global when the
compositor could not open the node, where Mutter advertises it anyway.
drm-smoke's D-LEASE leases the vkms connector through it with a real
client. The isolated diff is retained in DRM-LEASE-PATCH.diff; the pinned
version stays 0.7.0.

Issue #345 additionally changes src/input/touch/grab.rs,
src/input/touch/mod.rs and src/wayland/selection/data_device/device.rs
so a touch drag-and-drop can start from any finger, as in Mutter
(meta_wayland_seat_get_grab_info looks through every touch sequence).
Upstream accepts only the serial of the touch grab itself, i.e. the first
finger. TouchGrab gains sequence_start_data(serial), defaulting to None,
and TouchHandle::sequence_start_data matches the grab's own serial or asks
the grab; wl_data_device.start_drag uses it and starts the touch DnD from
that sequence's slot, focus and location. Upstream's touch cancel also
skipped every sequence whose events had been framed, so a cancel after
wl_touch.frame (always the case with hardware) reached no client; it now
cancels every focused sequence, still once per wl_touch for one cancel
(meta_wayland_touch_cancel). The isolated diff is retained in
TOUCH-SEQUENCE-API-PATCH.diff; the pinned version stays 0.7.0.

Issue #495 adds `_NET_WM_ICON_GEOMETRY` to src/xwayland/xwm/mod.rs and
surface.rs. X11Surface reads it at map and on PropertyNotify (reported as
the new WmWindowProperty::IconGeometry) and exposes it as
`icon_geometry()` in logical coordinates, with Mutter's
`reload_icon_geometry` semantics: a missing or non-CARDINAL property
unsets it, a value of other than four cardinals keeps the previous one.
Roost minimizes toward it as GNOME Shell 51's `_minimizeWindow` does. No
match in the tree is exhaustive over WmWindowProperty. The isolated diff
is retained in ICON-GEOMETRY-API-PATCH.diff; the pinned version stays 0.7.0.

Issue #1078 changes src/xwayland/xwm/surface.rs. Upstream writes WM_STATE
only from set_mapped, which also unmaps the frame, and set_suspended adds
_NET_WM_STATE_HIDDEN alone, so a minimized window that stays mapped (its
contents drawn by the minimize animation, as Mutter keeps them) was never
told it is iconic. The additive X11Surface::set_iconic writes WM_STATE
IconicState and adds _NET_WM_STATE_HIDDEN, or NormalState and removes it,
without touching the frame, as Mutter's meta_window_x11_set_wm_state and
set_net_wm_state do on minimize and restore. The nested proof G-X11-ICONIC
(scripts/tuna-gtk-shell-proof --x11-iconic-only) covers it. The isolated
diff is retained in X11-ICONIC-STATE-API-PATCH.diff; the pinned version
stays 0.7.0.

Issue #729 changes src/wayland/session_lock/lock.rs and mod.rs: the
ext_session_lock_v1 duplicate_output check now tracks outputs per lock
object (SessionLockState) instead of in a manager-wide list that only
unlock_and_destroy cleared. Upstream's list outlived a refused or
superseded lock, so when the shell, which creates its lock surfaces before
Locked as GTK does, locked again with the same wl_output, the new lock
surface was a duplicate_output protocol error that disconnected the whole
shell; the list also grew without bound for any client. The protocol
defines the error per lock object ("more than one lock surface for a given
output"), which is still enforced. Real-client tests in
crates/compositor/tests/session_lock_protocol.rs cover the refused retry,
the superseded pending lock and the per-lock duplicate. The isolated diff
is retained in SESSION-LOCK-OUTPUTS-PATCH.diff; SessionLockManagerState
loses its crate-private field; the pinned version stays 0.7.0.

Issue #1033 changes src/wayland/selection/source.rs: SelectionSource,
the public handle SelectionHandler::new_selection receives, gains an
IsAlive implementation that forwards to its provider. Mutter's clipboard
manager (meta-clipboard-manager.c) takes the clipboard over with a saved
copy when the owning client goes away, so the compositor must notice a
dead clipboard owner. Upstream only drops a dead source lazily, the next
time seat_data.rs send_selection runs, and tells no handler; a client
that destroys its source or disconnects therefore left no trace. The
compositor keeps the SelectionSource it was handed and checks it after
each client dispatch. Real socketpair tests in
crates/compositor/tests/data_device.rs cover a disconnecting owner and a
destroyed source. The isolated diff is retained in
CLIPBOARD-SOURCE-ALIVE-PATCH.diff; the pinned version stays 0.7.0.

Issue #203 changes src/wayland/compositor/handlers.rs: wl_region add and
subtract with an empty, negative or overflowing rectangle, and
wl_surface.damage with a negative size (damage_buffer already returned
early), panicked in
`Size::new` and took the whole session down (found by the nested stress
suite's protocol fuzzer). Mutter hands the rectangle to pixman
(meta-wayland-region.c, mtk_region_union_rectangle), which leaves the
region unchanged for such a rectangle; the handler now ignores it the same
way. The stress suite's `bad-region` adversary covers it. The isolated diff
is retained in REGION-RECT-PATCH.diff; the pinned
version stays 0.7.0.

Issue #203 also changes src/wayland/shm/handlers.rs: wl_shm_pool.resize
with a size of zero or less posted the invalid-size error and then went on
to `NonZeroUsize::try_from(size).unwrap()`, which panicked and took the
whole session down (found by the deeper, error-aware protocol fuzzer).
The handler now returns after the error, as libwayland-server's
shm_pool_resize does. The isolated diff is retained in
SHM-RESIZE-PATCH.diff; the pinned version stays 0.7.0.

Issue #203 also changes src/wayland/shell/xdg/handlers/surface.rs,
surface/toplevel.rs and positioner.rs, all found by the deeper protocol
fuzzer:

- xdg_surface.get_popup accepted any parent, including the popup's own
  xdg_surface or a second xdg_surface on a surface that already was a
  popup. The popup then descended from itself and
  `find_popup_root_surface` (and every other walk up the popup chain)
  looped forever, hanging the whole session. As Mutter's
  xdg_surface_constructor_get_popup (meta-wayland-xdg-shell.c), a parent
  without an xdg role is refused with `invalid_popup_parent`; so is one
  that descends from the new popup.
- xdg_toplevel.set_min_size and set_max_size with a negative size panicked
  in `Size::new`. They now post `invalid_size`, as Mutter's
  xdg_toplevel_set_min_size and xdg_toplevel_set_max_size do.
- xdg_positioner.set_parent_size with a negative size panicked the same
  way. Mutter stores any parent size without an error; a negative one
  cannot be a `Size`, so it is ignored.

crates/compositor/tests/popups.rs covers the popup parent checks. The
isolated diff is retained in XDG-SHELL-FUZZ-PATCH.diff; the pinned version
stays 0.7.0.

Issue #203 also changes src/wayland/compositor/tree.rs: placing a
subsurface above itself removed it from its parent's child list, then
inserted past the end and panicked. Both above-self and below-self now
return an error before changing the list, which the request handler turns
into `wl_subsurface.bad_surface`. This matches Mutter's `is_sibling`
and `subsurface_place` in meta-wayland-subsurface.c. A missing child in
the parent's list likewise returns an error instead of unwrapping.
The real-client regression in crates/compositor/tests/popups.rs covers
both requests and confirms another client is still served afterward.

Issue #1034 changes src/xwayland/xwm/mod.rs and surface.rs for server-side
frames of X11 windows, with the X11 protocol of Mutter 51's frames client
(mutter src/x11/meta-x11-frame.c, events.c, window-x11.c; src/frames/). The
frame handling is additive: without a frames client, and for a compositor
that never calls set_needs_frame, a window is wrapped, mapped, configured
and unmapped as before, with one correction found while proving the frames
against a live Xwayland. The bare wrapper is created with the client's depth
and visual (create_wrapper; a window of another depth than the root gets
the client's colormap and a border pixel): in a wrapper of the root's depth
the X server composited a 32-bit client without alpha, so a client-decorated
GTK window showed an opaque black box where its shadow is transparent. New atoms:
_MUTTER_NEEDS_FRAME, _MUTTER_FRAME_FOR, _MUTTER_FRAME_EXTENTS,
_GTK_FRAME_EXTENTS, _NET_FRAME_EXTENTS,
_GTK_SHOW_WINDOW_MENU and _NET_CLOSE_WINDOW; _NET_SUPPORTED lists the last
four of them, as Mutter's set_supported_hint does, because GTK draws
client-side shadows only with _GTK_FRAME_EXTENTS supported and asks for the
window menu only with _GTK_SHOW_WINDOW_MENU supported.
X11Surface::set_needs_frame is meta_window_ensure_frame and
meta_window_destroy_frame. A MapRequest for a window whose _MUTTER_FRAME_FOR
names a managed window that wants a frame adopts it
(meta_window_x11_set_frame_xwindow): the client is reparented from the bare
wrapper into the frame at the extents offset, the wrapper is destroyed, and
the frame becomes mapped_window_id, so WL_SURFACE_SERIAL on the frame
associates the Wayland surface. Such a window is never passed to
map_window_request; its own handle from new_window is retired through
destroyed_window. The frame's borders are read as meta_frame_query_borders
reads them and re-read on PropertyNotify; X11Surface::frame_extents returns
them (or, without a frame, the window's own _GTK_FRAME_EXTENTS as invisible
borders), with the Mutter rectangle conversions on the new FrameExtents and
FrameBorder types. X11Surface::configure and geometry keep meaning the
window that carries the surface; under a frame the client is placed inside
it at the extents offset, _NET_FRAME_EXTENTS is published on the client, and
_NET_WM_STATE is mirrored onto the frame. A client keeps its size when a
frame is adopted or lost: the buffer rectangle grows or shrinks by the
borders around the same frame rectangle origin
(FrameExtents::bare_rect_to_buffer_rect, buffer_rect_to_bare_rect), as
Mutter grows the frame around the client; a change of borders before the
map was granted does the same, and afterwards keeps the buffer rectangle
until the compositor lays the window out. A managed client is always mapped
inside what it is mapped onto (adopt_frame and unframe map it after the
reparent): the save-set's own MapWindow for a client handed back to the
root is redirected to this window manager as a MapRequest for a window it
already manages, and the client would stay unmapped in its new wrapper and
in its next frame. The frame's own ConfigureRequest is answered with a
synthetic ConfigureNotify. _NET_WM_STATE, WM_CHANGE_STATE
and _NET_WM_MOVERESIZE messages are accepted for the client or its frame
(X11Surface::is_message_target); XwmHandler gains close_request
(_NET_CLOSE_WINDOW), show_window_menu_request (_GTK_SHOW_WINDOW_MENU) and
frame_changed, each with a default body. Reparents by the window manager
are told from withdrawals by an unmaps_pending count, as in Mutter. Two
things differ from Mutter because an unframed window lives in a wrapper
here, not on the root: when the frames client dies and the X server's
save-set returns a client to the root, the window is wrapped bare again in
place (Mutter unmanages and re-manages it), and X11Wm::request_frames
re-announces unframed windows to a frames client that started after they
were wrapped (_MUTTER_NEEDS_FRAME again plus a synthetic root
ConfigureNotify, which the tracker treats like a configured root child).
The frame keeps the wrapper's event mask (SubstructureNotify,
SubstructureRedirect, PropertyChange) instead of Mutter's EVENT_MASK, since
structure events of root children already arrive through the root.
_NET_WM_ALLOWED_ACTIONS and _NET_WM_SYNC_REQUEST_COUNTER on the frame are
not handled. Pure tests of the border arithmetic, the property parsing and
the frame-id message predicate are in crates/compositor/src/xwayland.rs
(frame_tests). The handshake itself needs a live X server and frames
client; no cargo test covers it. The nested session's X11 frame gates do
(scripts/tuna-gtk-shell-proof G-X11-FRAME, G-X11-FRAME-ACTIONS,
G-X11-FRAME-CSD, G-X11-FRAME-RECOVERY, G-X11-RESTART), against a real
Xwayland and tuna-x11-frames. The isolated diff is retained in
X11-FRAMES-API-PATCH.diff; the pinned version stays 0.7.0.

Issues #1076 and #1078 additionally change src/xwayland/xwm/mod.rs and
surface.rs, additively. X11Wm::pointer_grabbed says whether an X11 client
holds an active pointer grab (an open menu): a GrabPointer on the window
manager's own never-mapped window answers AlreadyGrabbed when another
client holds the pointer and NotViewable otherwise (dix GrabDevice tests
them in that order), so the request never takes a grab. Roost uses it to
hand a press outside every Xwayland surface to the X server while an
override-redirect window shows, so the grabbing client learns of the click
that dismisses its menu. The live paths are gated
by scripts/tuna-gtk-shell-proof (G-X11-MENU's clicks outside the menu,
G-X11-FRAME-ACTIONS' minimize and restore). The isolated diff, on top of
X11-FRAMES-API-PATCH.diff, is retained in X11-UNMANAGED-API-PATCH.diff;
the pinned version stays 0.7.0.

Issue #1084 changes src/backend/renderer/utils/wayland.rs: the additive
RendererSurfaceState::release_imported_shm_buffer sends wl_buffer.release
for the attached wl_shm buffer once the given renderer context has
imported it, instead of when another buffer replaces it. Mutter copies
SHM buffers when it applies a commit and never holds them
(meta-wayland-surface.c, buffer_held), and GTK's cairo renderer before
4.22 depends on that: when its surface changes size it forgets the buffers
still attached and never frees them on a late release (GTK 8a39f8e6), so
every resize of a cairo-drawn surface leaked one shm pool in the client and
its descriptor in the compositor. The buffer stays attached (the surface
stays mapped and draws from its texture); a per-buffer flag keeps the
release from being sent twice and is cleared when the same buffer is
attached again, so each commit gets one release. Existing APIs and the
drop-time release of buffers nobody imported are unchanged. Roost calls it
for every committed surface tree right after importing it with its only
renderer (crates/compositor/src/buffer_upload.rs); real socketpair tests in
crates/compositor/tests/buffer_release.rs cover a resized layer surface,
re-attached and replaced buffers, a destroyed surface, and a toplevel with
a subsurface. The isolated diff is retained in SHM-EARLY-RELEASE-PATCH.diff;
the pinned version stays 0.7.0.

Issue #364 additionally changes `src/wayland/input_method/{mod.rs,
input_method_handle.rs,input_method_keyboard_grab.rs}`. Registry visibility
and forced binds both enforce the compositor's input-method admission
filter. A seat belongs to one exact live input-method resource, not to all
resources sharing its connection. Unavailable resources ignore requests;
their popup/grab NewIDs are initialized inertly without assigning roles,
installing grabs or emitting events, and destroying them cannot retire
the real owner or its grab. `tests/input_protocols.rs` uses actual Wayland
connections for admitted/public clients, same-connection duplicates,
replacement, child-resource teardown, spoofed application metadata and a
copied native client executable in a separate process. The copy is the
protocol test executable, not an installed IBus package qualification.

The focused source-consumer command is `cargo test --locked --offline -p
tuna-compositor --test input_protocols --test protocols`, using the normal
native features. These protocol/socket tests do not qualify an installed
package, image, supervised production IBus process or graphical IME journey;
those still require the installed native OSK/IBus producer and exact binary
and image identities. A rejection can be reported by libwayland as a fatal
I/O error for `wl_display.invalid_object` (code zero), so the negative
consumers assert terminal connection failure, not only `ProtocolError`.

Destroying any input-method parent also destroys its associated popup/grab
resources, including inert child IDs. Active-owner retirement detaches its
popup and grab before any callback, without holding IM or grab locks across
callouts. Keyboard-grab `unset` clears its recorded ownership, and teardown
checks the installed grab's serial before releasing it: a compositor-owned
replacement or a new input method must not be canceled by old child cleanup.
The native consumers retain child proxies across parent destruction, check
the actual server objects are gone, and exercise both parent-first and
child-first destruction, continued compositor-grab key delivery and a fresh
input method's typing/grab after retirement.

Trusted virtual-keyboard returned keys must not temporarily unset and
reinstall an input-method grab: `unset` now really retires its resource
ownership. `KeyboardHandle::input_forward_to_focus` preserves ordinary
forwarded-key and modifier bookkeeping while delivering directly through the
normal focus/keymap path. Only an active input-method grab takes that route;
compositor-owned grabs keep normal dispatch. The native returned-key consumer
forwards the actual IM keymap FD, returns press/release events over the
trusted virtual keyboard, then exercises further physical input, IM typing
and a compositor-owned grab without loopback or lost ownership.

Permanent grab replacement also sends the retiring live IM grab
`repeat_info(0, 0)` after releasing its state lock. Returned-key forwarding
does not send a pause or change the live repeat rate. The consumer checks
the actual pause event and that a later keyboard repeat-settings change
does not rearm the retired grab. The IM weak repeat registration above is
cleared only for the retiring resource, never a replacement's.

A standard `grab_keyboard` request from the admitted current IM also
rechecks actual seat ownership: it cannot replace a non-IM compositor grab.
Such a late request receives a tracked inert child without metadata; its
release and parent teardown cannot unset the compositor owner. The returned-
key consumer exercises this race with actual standard requests and verifies
continued physical-key delivery to the compositor grab.

PR #1004 additionally changes src/input/keyboard/mod.rs,
src/wayland/seat/{keyboard.rs,mod.rs} and
src/wayland/virtual_keyboard/virtual_keyboard_handle.rs for the native
Core-app qualification, which must show that typed keys reached the
application's own wl_keyboard rather than a shell surface. Upstream keeps
no record of what it sent. The additive, opt-in
KeyboardHandle::enable_delivery_observer counts each actual
wl_keyboard.key send per live resource, on the physical path
(KeyboardTarget::key for WlSurface) and on the virtual-keyboard path,
after the send and without calling compositor code or taking the keyboard
internal lock, which both paths may already hold.
KeyboardHandle::delivery_snapshot returns one client's live bindings as
KeyboardDeliverySnapshot/KeyboardDeliveryResource with connection and
binding generations that are never reused, so a recreated binding cannot
pass for a zero baseline; delivery_observer_status reports availability
without a snapshot. The counts are sends, not client consumption.
Enabling after any keyboard was bound is refused for good
("late-activation"), since earlier sends cannot be reconstructed; a
retired or missing binding, an unobserved resource, a failed keymap
transfer and counter or generation overflow are errors, never zero.
Destroying a keyboard resource removes its entry. A handle that never
enables the observer records nothing. Real socket tests in
crates/compositor/src/runtime/native_keyboard_observer_tests.rs send keys
through a trusted virtual keyboard and check that only the focused
client's count advances. The isolated diff is retained in
KEYBOARD-DELIVERY-OBSERVER-PATCH.diff; the pinned version stays 0.7.0.

Issue #364 additionally changes src/wayland/text_input/mod.rs and
text_input_handle.rs: zwp_text_input_manager_v3 is created at version 2, as
Mutter 51 advertises it (META_ZWP_TEXT_INPUT_V3_VERSION), and text inputs
take that version from their manager. Upstream reached unreachable!() on the
three version 2 requests. set_available_actions is now checked before the
focus and input-method gates, as Mutter's text_input_set_available_actions
does: a none action, an unknown one or one listed twice posts
invalid_action with Mutter's message. show_input_panel, hide_input_panel
and a valid action set are accepted and go no further, since
input-method-v2 carries neither; Roost reads the panel requests before
Smithay dispatches them and sends input-panel ON or OFF to the shell's
keyboard at commit (meta-wayland-text-input.c text_input_commit_state).
Smithay never sends the version 2 action, language or preedit_hint events:
Mutter sends no language, sends action only from an input method's
trigger_action (which no GNOME Shell 51 code calls), and preedit hints only
from IBus preedit attributes, which input-method-v2 cannot carry.
Real-client tests in crates/compositor/tests/protocol_gaps.rs bind versions
2 and 1. The isolated diff is retained in TEXT-INPUT-V3-V2-PATCH.diff; the
pinned version stays 0.7.0.

Issue #1088 changes src/wayland/shell/xdg/handlers/surface/toplevel.rs:
the xdg_toplevel's destructor now also drops the xdg_dialog_v1 handle its
user data keeps, as it already drops the decoration's. The dialog object's
own user data is the ToplevelSurface (the xdg_toplevel and its
wl_surface), so the two held each other and only xdg_dialog_v1.destroy
broke the cycle. GTK 4 creates an xdg_dialog_v1 for every toplevel, and an
app that exits (or is killed) just disconnects: every such window's
wl_surface, its role data and the textures its frames were uploaded to
stayed allocated for the rest of the session, about 1.65 MB per closed
libadwaita window. Upstream master has the same cycle. The dialog
object itself stays usable until its client destroys it (its requests
only touch the surface's role data, which outlives the role). Real
socketpair tests in crates/compositor/tests/window_teardown.rs close
windows with and without an xdg_dialog_v1 by destroying every object and
by disconnecting, and check that each surface's server-side data is
dropped. The isolated diff is retained in XDG-DIALOG-CYCLE-PATCH.diff; the
pinned version stays 0.7.0.

Issue #588 additionally changes src/wayland/viewporter/mod.rs: a second
get_viewport for a surface raises viewport_exists on the wp_viewporter, whose
error enum defines it. It was raised on the wl_surface, where the same code
(0) means invalid_scale. The regression is
a_second_viewport_is_the_viewporters_viewport_exists_error in
crates/compositor/tests/protocol_gaps.rs. The isolated diff is retained in
VIEWPORT-EXISTS-ERROR-PATCH.diff.

Issue #503 additionally changes GlesFrame::render_texture_from_to in
src/backend/renderer/gles/mod.rs: a texture drawn texel for pixel (the
source size, turned by the buffer transform, equals the destination size,
and the source starts at a whole texel) is sampled with GL_NEAREST for that
draw, whatever filters the renderer is set to. Every sample of such a draw
lands on a texel centre, so nearest and linear name the same texel, and
nearest does not fetch and weigh the three texels around it: on llvmpipe
the four gathers of a bilinear fetch are most of the fragment work, and
nearly everything a desktop draws outside an animation is unscaled. Mutter
does the same for unscaled shaped textures and backgrounds
(meta-shaped-texture.c, meta-background-content.c). The renderer's
configured filters are restored after the draw; scaled, stretched or
sub-texel-shifted draws keep them. GL tests in unscaled_nearest_tests
(surfaceless Mesa EGL) read the filter each draw leaves on the texture and
the pixels it produces: an unscaled, a cropped and a quarter-turned draw
are nearest and show only source texels, while shrunk, grown, one-axis
stretched and half-texel-shifted draws stay linear and filtered. The
isolated diff is retained in UNSCALED-NEAREST-PATCH.diff; the pinned
version stays 0.7.0.

Issues #364 and #588 change src/wayland/drm_syncobj/mod.rs: a commit on a
surface with a wp_linux_drm_syncobj_surface_v1 is checked as Mutter 51's
meta_wayland_surface_explicit_sync_validate (meta-wayland-linux-drm-syncobj.c)
does, and as the protocol's "if and only if" requires: a non-dmabuf buffer
is unsupported_buffer whether or not points are set; a dmabuf without an
acquire point is no_acquire_point (upstream let it through), then
no_release_point; on one timeline acquire must be below release
(conflicting_points); a point without a buffer is no_buffer (upstream
called a lone release point no_acquire_point). Only the first error is
posted. The check is the public pure function commit_error, with
pending_commit_error reading it from a surface's pending state, so Roost's
acquire-point pre-commit hook skips commits the check refuses. Unit tests in
crates/compositor/src/explicit_sync.rs cover every case; real socketpair
tests in crates/compositor/tests/protocol_gaps.rs cover surface_exists,
invalid_timeline, unsupported_buffer and no_acquire_point.

Issue #1015 additionally changes that file and src/wayland/compositor/cache.rs
so no committed release point is lost with its surface. Upstream's destruction
hook signalled the pending and current release points only; a commit still held
by its acquire point sits in CachedState's queue, and its point was never
signalled. The crate-private CachedState::all_states reaches the queue, and the
public pure function take_release_points takes every point once, in commit
order; points a renderer Buffer took stay with it. The hook is installed once
per surface and outlives the wp_linux_drm_syncobj_surface_v1, so destroying
that object before the wl_surface loses nothing. A syncobj surface recreated on
the same wl_surface is now recorded, where upstream kept the emptied value and
skipped the commit checks and surface_exists for it. Tests are in the same two
files; the V-SYNCOBJ destroy and disconnect cases run it on a real timeline. The isolated diff for all three issues is retained in
DRM-SYNCOBJ-PATCH.diff; the pinned version stays 0.7.0.

Issues #364 and #89 change src/xwayland/xwm/mod.rs and surface.rs: the XWM
interns `_XWAYLAND_MAY_GRAB_KEYBOARD` and records a client message of that
type for a known window (data.l[0] non-zero allows, zero revokes), read with
the additive `X11Surface::xwayland_may_grab_keyboard`. This is Mutter 51's
`xwayland-may-grab-keyboard` window property, set from the same client
message in src/x11/events.c; `meta_xwayland_grab_is_granted` grants a
zwp_xwayland_keyboard_grab_v1 to such a window unless a deny rule matches.
Smithay's xwayland_keyboard_grab module is used unchanged (its global is
already visible to the Xwayland client only); Roost overrides its grab
handler. The real Xwayland test in crates/compositor/src/xwayland_grab.rs
sends the message from an X11 client. The isolated diff is retained in
XWAYLAND-MAY-GRAB-PATCH.diff; the pinned version stays 0.7.0.

Issue #364 additionally changes src/wayland/seat/{mod.rs,keyboard.rs} and
src/input/keyboard/mod.rs: wl_seat is created at version 10, as Mutter 51
(META_WL_SEAT_VERSION). Version 10 adds wl_keyboard.key_state.repeated, so
as meta-wayland-keyboard.c does, version 10 keyboards get repeat_info(0, 0)
and hear the seat's own repeats of a held key, and older keyboards get the
rate and no repeats. The additive KeyboardHandle::next_key_repeat and
repeat_key_if_due let the compositor's loop drive it, and
KeysymHandle::repeats asks the keymap. A repeat starts only once a press
reaches a focused version 10 keyboard; it ends with the key's release, a
newer repeating key, a focus leave, clear_forwarded_pressed_keys or a zero
rate, and is dropped when the key is no longer physically held. Keys that
zwp_virtual_keyboard_v1 sends through Smithay's own dispatch do not start
one; Roost dispatches that request itself. Tests are in
crates/compositor/tests/input_protocols.rs. The isolated diff is retained in
WL-SEAT-10-PATCH.diff; the pinned version stays 0.7.1.

Issues #364 and #588 additionally change
src/wayland/selection/data_device/mod.rs and dnd_grab.rs for
xdg_toplevel_drag_v1, which Roost implements outside Smithay
(crates/compositor/src/toplevel_drag.rs). Mutter's drag_grab_release
(meta-wayland-data-device.c) reports dnd_drop_performed to the source of a
drag that moves a toplevel before it resolves the drop, then cancels the
source as usual when no target accepted; upstream reports dnd_drop_performed
only after an accepted drop. The additive
ClientDndGrabHandler::drop_performed_without_target hook, asked once on a
release that was not cancelled while the source lives, lets the handler opt a
drag in: the source then hears dnd_drop_performed before the target's drop,
exactly once, and cancelled afterwards if nothing accepted. The default
returns false, keeping upstream behaviour for every other drag; Escape
cancellation never reports a drop. Real socketpair tests in
crates/compositor/tests/protocol_gaps.rs cover an unaccepted and an accepted
toplevel drag drop. The isolated diff is retained in
XDG-TOPLEVEL-DRAG-PATCH.diff; the pinned version stays 0.7.0.

Issue #503 additionally changes the instanced draws of GlesFrame
(draw_solid, render_texture, and the custom-program solid draw) in
src/backend/renderer/gles/mod.rs: each instance's rectangle is two
triangles sharing its top-left to bottom-right diagonal (the corners of
the non-instanced path's TRIANGLE_VERTS), drawn with
DrawArraysInstanced(TRIANGLES, 0, 6, n), instead of a four-vertex
triangle strip. llvmpipe recognises such a pair as one axis-aligned
rectangle (lp_setup_vbuf.c tries lp_setup_rect for triangle lists, but
for strips only with the first-vertex provoking convention, which GL
does not use) and shades it tile by tile, rather than testing every
pixel along the diagonal against two triangle edges. Cogl submits its
rectangles as indexed triangle lists, so Mutter already takes that path.
Coverage is the same; a scaled (filtered) draw's interpolants come from
the rectangle setup instead of the triangle setup, which can move a
filtered channel by one unit at most. On a vkms replica of the paired
lane's overview phase it cut about 5% of the compositor's CPU (11% in a
surfaceless llvmpipe micro-benchmark). GL tests in instanced_rect_tests
(surfaceless Mesa EGL) check the vertex list (two equally wound halves of
the unit square sharing the diagonal) and that translucent instanced
rectangles cover each pixel exactly once. The isolated diff is retained
in INSTANCED-TRIANGLES-PATCH.diff; the pinned version stays 0.7.0.

Issue #503 also changes src/backend/allocator/gbm.rs: the additive
GbmAllocator::keep_mapped(bool) builder makes every buffer create_buffer
returns hold a read mapping (gbm_bo_map with GBM_BO_TRANSFER_READ of the
whole buffer) until it is destroyed; GbmBuffer releases it with
gbm_bo_unmap before the buffer object itself (field order). Mesa's
kms_swrast winsys (kms_dri_sw_winsys.c) maps a render target's dumb
buffer for every llvmpipe scene and unmaps it when its map count returns
to zero, so each frame faulted in again every page it drew. With a
mapping held for the buffer's life the renderer's own mapping persists.
Hardware drivers may copy (detile) a buffer to map it, so the builder is
off by default and Roost enables it only when GL_RENDERER is a Mesa
software rasterizer (crates/compositor/src/drm.rs). Buffers from
create_buffer_with_flags, from_bo and import_to are unchanged. The
isolated diff is retained in GBM-KEEP-MAPPED-PATCH.diff; the pinned
version stays 0.7.0.

## Native HDR connector transactions

`NATIVE-HDR-API-PATCH.diff` extends the existing atomic DRM surface, rather
than issuing independent HDR property writes. `ConnectorColorState` is
staged in pending state, included in the real-framebuffer atomic test and
modesetting commit, and promoted to current state only on success. It
programs discovered `Colorspace`, `max bpc` and `HDR_OUTPUT_METADATA`
properties together; blob ID zero clears HDR on the SDR transition.
Callers retain metadata blob ownership until both states release it.

`GbmBufferedSurface::test_next_buffer` tests the actual negotiated GBM
framebuffer, including ten-bit format/modifier allocation. Buffer resets
do not pretend to renegotiate precision: the compositor keeps a negotiated
ten-bit swapchain for both SDR and HDR on capable connectors. Mode-change
rollback retains the old committed mode blob until the real atomic commit
succeeds and releases superseded pending mode blobs.

The implementation reuses this vendored Smithay backend. Behavioral source
references are official Mutter 51.0 commit
`138a14fbeef09d49ebf5be8a0cb83b042dd5c841`:
`meta-output-kms.c:547-600`, `meta-output.c:536-575` and
`meta-kms-impl-device-atomic.c:229-292`. This is a local patch, not a claim
of upstream acceptance or physical HDR display qualification. The
compositor's `color_output` regression exercises real EGL FP16 blending,
ten-bit PQ rendering and pixel readback; `TUNA_REQUIRE_COLOR_GL=1` makes
missing GPU capabilities fail the selected qualification lane.

VT activation re-reads each surface's current KMS state, invalidating the
cached connector encoding even if the EDID and property capabilities are
unchanged. The next framebuffer therefore commits the retained pending
HDR properties instead of issuing a plain page flip with another VT's
signaling. Replaced current-state mode blobs are released unless pending
still owns them.

Discovery independently probes actual EGL renderability for every
negotiated GBM target. A failed ten-bit candidate is destroyed before
creating and testing a fresh eight-bit surface; disabling HDR never
retains a known-unrenderable target as an SDR fallback. FP16/shader
qualification remains a separate gate. Hotplug teardown also releases
the CRTC calibration gamma/CTM blobs using an independently retained DRM
FD. Focused regressions cover candidate release/fallback, connector
encoding state/request transitions and exactly-once calibration cleanup;
no execution is asserted here.

Issue #353 changes Cargo.toml (the xwayland feature enables x11rb's xkb
protocol) and src/xwayland/xwm/mod.rs, additively. X11Wm::select_bell_events
does what Mutter 51's init_x11_bell does (src/x11/meta-x11-display.c): select
XkbBellNotify on the core keyboard and turn off its AudibleBell control, so
X11 bells reach the new XwmHandler::bell callback (default: ignore) with the
window the client named and the X server time, and Xwayland never rings them
itself. X11Wm::release_xsettings_selection gives up the _XSETTINGS_S0
selection start_wm takes: Mutter never owns XSETTINGS, and
gnome-settings-daemon's xsettings plugin exits while another manager holds
it. The isolated diff is retained in XKB-BELL-XSETTINGS-API-PATCH.diff; the
pinned version stays 0.7.0.
Issue #344 (P-IN-05) adds src/wayland/tablet_manager/tablet_pad.rs and
changes the tablet manager's mod.rs, tablet.rs, tablet_seat.rs and
tablet_tool.rs and src/backend/libinput/mod.rs for graphics tablets and
their pads. Upstream 0.7.0 serves tablets and tools but not
zwp_tablet_pad_v2 (upstream has only the unmerged drafts Smithay PR 1955
and PR 1836), so a pad's buttons, rings and strips reached no client and
GNOME's pad actions and pad OSD had nothing to follow. The additive
TabletSeatHandle::add_pad, get_pad and remove_pad announce a
TabletPadDescriptor (its buttons, and libinput's mode groups of buttons,
rings and strips) to every bound tablet seat. The returned
TabletPadHandle follows keyboard focus, paired with its tablet, and sends
button, ring, strip and mode-switch events only to the focused client's
objects, as Mutter 51 does (meta-wayland-tablet-pad*.c). The focused
client's set_feedback labels for buttons, rings and strips are kept, but
only when they quote the group's current mode-switch serial and never
for a mode-switch button, and a focus change clears them;
button_label, ring_label and strip_label give them to Roost's pad OSD
(crates/compositor/src/runtime.rs). LibinputInputBackend's SpecialEvent
becomes TabletPadEvent, so libinput pad events reach the compositor
instead of being dropped. The manager offers version 2, as Mutter 51
does, and sends zwp_tablet_v2.bustype; zwp_tablet_v2.path now names the
/dev/input/eventN node instead of the sysfs path, and id sends the vendor
before the product, as the protocol and Mutter do. Removing a tablet or
a pad sends removed, so the clients' objects go inert. The tool's
hardware_serial and hardware_id_wacom high halves are now the upper 32
bits instead of bits 16 to 47. The emulated Wacom Cintiq 22HD pen and
pad of D-TABLET (scripts/tuna-drm-smoke) cover it with a GTK 4 client
and the shell's pad OSD. The isolated diff is retained in
TABLET-PAD-API-PATCH.diff; the pinned version stays 0.7.0.

Tuna Desktop's antialiasing parity work changes src/backend/renderer/gles/
(mod.rs, texture.rs) additively: GlesRenderer::generate_mipmaps builds a
texture's mipmap chain (glGenerateMipmap; OpenGL ES 3.0; external textures
are refused) and marks the texture. render_texture_from_to then draws a
marked texture from the level Mutter 51's sampler takes: Mutter paints a
window below half size from a half-size copy and its chain
(meta-shaped-texture.c do_paint_content, meta-texture-mipmap.c) with
GL_LINEAR_MIPMAP_NEAREST, and Cogl adds a -0.5 LOD bias for that filter
(_cogl_texture_min_filter_get_lod_bias), so the level below the one GL would
round to. OpenGL ES has no LOD bias without GL_EXT_texture_lod_bias, which
Mesa does not expose there, so the draw pins that level with
GL_TEXTURE_BASE_LEVEL/MAX_LEVEL and samples it linearly; for an
axis-aligned draw lambda is constant over the quad, so the picture is the
one the biased sampler makes. The compositor keeps the copies
(crates/compositor/src/scaled_surface.rs). Unmarked textures are unchanged;
unscaled draws of marked ones sample level 0 with GL_NEAREST. GL tests in
mipmap_tests (surfaceless Mesa EGL) shrink a texture whose thin lines plain
linear filtering skips (white) and level 3 averages (about 239), check
level selection against the GL rule with the bias, and check that an
unscaled draw of a mipmapped texture stays texel for pixel. The isolated
diff is retained in MIPMAP-MINIFY-PATCH.diff; the pinned version stays
0.7.0.

The G-SCROLL focus-ring fix additionally changes src/xwayland/xwm/mod.rs
and surface.rs, additively. X11Surface::set_edge_constraints writes
_GTK_EDGE_CONSTRAINTS as Mutter's update_gtk_edge_constraints does
(window-x11.c): per edge from the top, a tiled bit then a resizable bit,
from the new EdgeConstraints (Mutter's MetaEdgeConstraint none, window or
monitor per edge), on the frame of a framed window and on the window
itself otherwise. adopt_frame copies the last value onto a new frame,
unframe back onto the window, and a withdrawal forgets it so the next map
is told again; X11Surface::edge_constraints returns it. The window manager
now lists _GTK_EDGE_CONSTRAINTS in _NET_SUPPORTED, as Mutter's
set_supported_hint does, without which GDK ignores the property; with it,
GDK takes a window lacking the property for one without resizable edges,
so Roost tells every managed window. Roost tells a scroll-mode strip
column it is tiled on every edge, as a native column's xdg tiled states,
so a tuna-x11-frames frame drops the shadow that covered niri's focus
ring. Covered by cargo:x11_edge_constraints_are_gtks_bits_for_each_layout
and scripts/tuna-gtk-shell-proof's G-SCROLL-X11. The isolated diff is
retained in X11-EDGE-CONSTRAINTS-API-PATCH.diff; the pinned version stays
0.7.0.

Issue #1161 adds XwmHandler::activate_request to src/xwayland/xwm/mod.rs: a
`_NET_ACTIVE_WINDOW` client message (EWMH) for a managed window reaches the
handler with its source indication (0 old client, 1 application, 2 pager) and
X server timestamp, so the compositor can honour or refuse it as Mutter's
focus-stealing prevention does. The default does nothing. The isolated diff is
retained in X11-ACTIVE-WINDOW-API-PATCH.diff; the pinned version stays 0.7.0.

Issue #1035 additionally changes src/xwayland/xwm/mod.rs and surface.rs so
X11 windows take part in Mutter's alive checks. `WM_PROTOCOLS` now records
`_NET_WM_PING`; the additive `X11Surface::supports_ping` and
`X11Surface::ping(timestamp)` send the EWMH ping (Mutter's
`meta_window_x11_ping`), and a reply arriving on the root window reaches
the new `XwmHandler::ping_reply` (default no-op), as
`meta_display_pong_for_serial`. The additive `X11Surface::kill_client`
issues `XKillClient` for Force Quit when the client's pid is unknown
(`meta_window_x11_kill`). Existing APIs are unchanged. The isolated diff is
retained in X11-PING-API-PATCH.diff; the pinned version stays 0.7.0.


Issue #1956's follow-up changes src/wayland/selection/data_device/device.rs
and src/wayland/selection/primary_selection/device.rs: a set_selection from
a client without keyboard focus is still refused, but its source is now
cancelled, as Mutter's data device does (meta-wayland-data-device.c cancels
the source of a selection it refuses). Upstream only logged the refusal, so
the client kept believing it owned the clipboard, and a GTK client went on
pasting its own copy (one made while the screen was locked survived "Clear
clipboard", G-CLIPBOARD-CLEAR). A socketpair test in
crates/compositor/tests/data_device.rs covers it. The isolated diff is
retained in DENIED-SELECTION-CANCEL-PATCH.diff; the pinned version stays 0.7.0.

Issue #587 changes src/xwayland/xwm/mod.rs for the clipboard and primary
selection between X11 and Wayland clients. The additive
X11Wm::abort_selection_transfers ends the transfers in flight and removes
their event sources: the sources outlive a dropped X11Wm and call
XwmHandler::xwm_state once their pipe is ready, so losing Xwayland in the
middle of a paste panicked a compositor without a window manager to return.
So did the X events still queued when the X11Wm was dropped; its event source
now ignores them, and its end no longer reports a dropped X11Wm disconnected.
X11Wm::new_selection now flushes its request, as every other request there
does. X11Wm::send_selection interns the asked mime type as its target;
upstream looked it up in a TARGETS property nothing ever sets, so every type
but plain text (images, for one) failed. XwmHandler::is_selection_mime_type
chooses which target names reach new_selection, by default those with a slash
as before: password managers mark a secret with x-kde-passwordManagerHint. A
TARGETS answer only counts while the owner it was asked of still owns the
selection, so neither a late answer nor a notification older than the window
manager's own claim replaces a newer Wayland selection. A selection withdrawn
before its claim was confirmed is now given up on the X server. In INCR
transfers from an X11 client, the size no longer precedes the data, and each
chunk is deleted once, after it was written, so large selections arrive
whole. Tests against a real Xwayland in crates/compositor/src/x11_selection.rs
cover these. The isolated diff is
retained in X11-SELECTION-API-PATCH.diff; the pinned version stays 0.7.1.

Issue #498 additionally changes src/xwayland/xwm/mod.rs and surface.rs.
Upstream advertises `_NET_WM_STATE_MODAL` and has `X11Surface::is_popup`
report it, but nothing ever sets it. The state is now read from the client's
`_NET_WM_STATE` when the window asks to map, and `_NET_WM_STATE` client
messages add, remove or toggle it as Mutter 51's window-x11.c does, announced
as a `WindowType` property change (Mutter recalculates the window type). The
isolated diff is retained in X11-MODAL-STATE-PATCH.diff.

Issue #1045 additionally changes src/backend/drm/surface/gbm.rs. The additive
GbmBufferedSurface::test_framebuffer and queue_framebuffer scan out a
framebuffer that is not of the swapchain, such as a client's fullscreen
buffer, and drop it and its keep-alive value once another buffer replaced it
on the plane. The public API and behaviour of queue_buffer, test_next_buffer
and frame_submitted for swapchain buffers are unchanged. Internally the
current, pending and queued framebuffers are now held as a ScanoutFb enum (a
swapchain slot, or an external framebuffer with its keep-alive), which
queue_buffer wraps its slot in. The isolated diff applies on top of
SLEEP-RESET-API-PATCH.diff and NATIVE-HDR-API-PATCH.diff and is retained in
DIRECT-SCANOUT-API-PATCH.diff.

Issue #2660 additionally changes src/backend/drm/surface/{mod,atomic,legacy,gbm}.rs
and re-exports RefusedFlip from src/backend/drm/mod.rs. The additive
DrmSurface::page_flip_async is page_flip with the kernel's ASYNC flag, and
GbmBufferedSurface::flip_framebuffer_async shows a framebuffer that is not of
the swapchain by one. It submits at once or hands the framebuffer, its
keep-alive value and the user data back (RefusedFlip), so that the caller can
use queue_framebuffer instead. page_flip and the existing GbmBufferedSurface
API behave as before; internally the surfaces' page_flip now shares a body
that takes extra flags. The isolated diff applies on top of
DIRECT-SCANOUT-API-PATCH.diff and is retained in ASYNC-FLIP-API-PATCH.diff.

Issue #2659 changes AtomicDrmSurface::use_vrr in
src/backend/drm/surface/atomic.rs. Its atomic tests ran on the state before
the change, so a kernel that refuses VRR_ENABLED was noticed only when the
page flip failed, and a change that needs a modeset was committed without
one. The tests now carry the requested value. The decision is in the helper
stage_vrr, whose unit test needs no device; CI runs it with the backend_drm
feature, for which Cargo.lock moved drm-sys to 0.8.1, the version of the
workspace (drm-ffi 0.9.1 does not build with 0.8.0). The public API is
unchanged. The isolated diff is retained in VRR-TEST-STATE-PATCH.diff.

Issue #3503 additionally changes src/backend/drm/surface/gbm.rs and
re-exports OverlayPlane from src/backend/drm/mod.rs. The additive
GbmBufferedSurface::test_planes and queue_buffer_with_overlays carry placed
overlay PlaneState entries alongside the primary plane, clear previously active
or retired overlay planes when unplaced (retiring both current and pending
handles on discard/reset), and retain each placed Arc<GbmFramebuffer>
and keep-alive value in OverlayState until the next flip replaces it or
frames are discarded/reset. queue_buffer and queue_framebuffer delegate through
the same path with no overlays (clearing any active overlays), and
flip_framebuffer_async declines while overlays are active or retired so the
fallback queue_framebuffer clears them. The isolated diff applies on top of
DIRECT-SCANOUT-API-PATCH.diff and ASYNC-FLIP-API-PATCH.diff and is retained in
OVERLAY-PLANES-API-PATCH.diff.

## Patch count

There are 56 `*-PATCH.diff` files in this directory: the 47 re-applied at the
0.7.1 re-vendor (none was merged into another or dropped; the "48" in notes
from before it does not match the files then on disk), plus nine made
against 0.7.1: X11-SELECTION-API-PATCH.diff (#587),
X11-MODAL-STATE-PATCH.diff (#498), WL-SEAT-10-PATCH.diff (#364),
EGL-ROBUSTNESS-API-PATCH.diff, for GPU reset recovery (#1639),
DIRECT-SCANOUT-API-PATCH.diff (#1045), ASYNC-FLIP-API-PATCH.diff (#2660),
VIEWPORT-EXISTS-ERROR-PATCH.diff, VRR-TEST-STATE-PATCH.diff (#2659) and
OVERLAY-PLANES-API-PATCH.diff (#3503).

In addition to those 56 diffs, several in-tree changes in
`third-party/smithay/` have no `*-PATCH.diff` file (and `MIPMAP-MINIFY-PATCH.diff`
only holds a follow-up delta on top of an earlier un-diffed commit). A future
re-vendor must re-apply the 56 diffs **and** preserve or re-apply every
un-diffed change below (or extract isolated diffs against upstream first):

- `src/wayland/compositor/tree.rs` (commit `586e3a310`, issue #203):
  `PrivateSurfaceData::reorder` rejects self-placement (`surface.id() ==
  relative_to.id()`) and returns `Err(())` for a missing child instead of
  panicking.
- `src/input/keyboard/mod.rs` (commit `e3a9c908a`, issue #346):
  `KeyboardHandle::input_discard` and `KbdInternal::pending_modifiers`
  synchronization, retiring consumed key releases and holding pending modifier
  changes until the next forwarded event.
- `src/input/keyboard/mod.rs` (commit `9c03f4a7e`, #940):
  `KeyboardHandle::clear_forwarded_pressed_keys` to drop client-visible
  forwarded holds at a focus/security boundary without changing physical or XKB
  state.
- `src/input/keyboard/mod.rs` and
  `src/wayland/input_method/{mod.rs,input_method_handle.rs,input_method_keyboard_grab.rs}`
  (commits `33c8dba72`, `998a44507`, `a0490142e`, issue #364): `bind` enforces
  `InputMethodManagerGlobalData::filter`; `InputMethodHandle::add_instance`
  returns `bool`; unavailable/inert objects ignore requests and clean up child
  IDs (`InputMethodUserData::track_child`, `owns_instance`); `blocked_grab`
  prevents late IM grabs from replacing compositor grabs;
  `InputMethodKeyboard::serial` guards grab teardown; and
  `KeyboardHandle::input_forward_to_focus` forwards returned keys while keeping
  the live IM grab (`INPUT-METHOD-REPEAT-API-PATCH.diff` builds on top of
  `998a44507`'s `unset` retiring block).
- `src/backend/egl/display.rs` (commit `72146a2aa`): `EGLDisplay::new` /
  `EGLDisplayHandle::drop` `DISPLAYS` cache and `eglTerminate` race fix
  (`should_terminate` takeover check and `PoisonError::into_inner` recovery).
- `src/input/pointer/mod.rs` and
  `src/wayland/selection/data_device/{device.rs,dnd_grab.rs,mod.rs}` (commits
  `0460eaf1f`, `5e191a5ca`): `PointerHandle::pending_motion`,
  `DnDGrab::with_initial_pointer_focus`, and retaining `surface.clone()` across
  initial DnD motion.
- `src/backend/renderer/gles/{mod.rs,texture.rs}` (commit `47dce90bf`): base
  commit adding `GlesRenderer::generate_mipmaps`, `GlesTextureInternal::mipmapped`,
  and `mipmap_tests`; `MIPMAP-MINIFY-PATCH.diff` only records the follow-up
  `6a70ab144` LOD-bias delta on top of this base.
- `src/xwayland/xserver.rs` (commit `72dc867ac`): `DISPLAY_TEST_LOCK` in
  `socket_preparation_tests` serializing X11 display reuse across parallel
  tests.
- `src/backend/drm/surface/gbm.rs`, `src/backend/session/libseat.rs`,
  `src/backend/winit/mod.rs`, `src/input/keyboard/mod.rs`,
  `src/wayland/seat/keyboard.rs`, and `src/xwayland/xwm/mod.rs` (commit
  `3ca601f89`): unused `tracing::error` import cleanups.
- Outside `src/`: `Cargo.toml` and `Cargo.lock` dependency updates (`libloading`
  `0.9.0` in `a857c9ef1`, `rand` `0.10.0` in `a59d050bb`, and lockfile-only
  Renovate bumps; `XKB-BELL-XSETTINGS-API-PATCH.diff` only covers adding
  `"x11rb/xkb"` to `Cargo.toml`), `.github/workflows/ci.yml` updates (`5e1f0692d`,
  `7a32e210c`), and removal of `Cargo.toml.orig`.

## Upstream candidates

Triage only. No patch below has been sent to Smithay, and none is merged
upstream. Sending them needs a person's upstream account. "Upstream
candidate" means a general Smithay fix or feature that is not tied to
Roost's shell; "tuna-specific" means keep it local.

| Patch | Class | Reason |
| --- | --- | --- |
| ASYNC-FLIP-API-PATCH | upstream candidate | Async page flips on `DrmSurface` and `GbmBufferedSurface`; additive. |
| CLIPBOARD-SOURCE-ALIVE-PATCH | upstream candidate | Selection source liveness check is a general correctness fix. |
| COLOR-DAMAGE-API-PATCH | upstream candidate | Generic renderer damage API for color-managed surfaces. |
| DENIED-SELECTION-CANCEL-PATCH | upstream candidate | Cancels denied selections for clients; protocol-correct behaviour. |
| DND-CANCEL-API-PATCH | upstream candidate | Smithay has no way to cancel a client drag; general API. |
| DIRECT-SCANOUT-API-PATCH | upstream candidate | Scanout of foreign framebuffers on `GbmBufferedSurface`; additive. |
| DRM-LEASE-PATCH | upstream candidate | Fixes and API for DRM lease; usable by any compositor. |
| DRM-SYNCOBJ-PATCH | upstream candidate | Commit-blocking fix in the syncobj protocol handling. |
| FP16-SAMPLER-PRECISION-PATCH | upstream candidate | Shader precision fix for fp16 textures. |
| GBM-KEEP-MAPPED-PATCH | upstream candidate | Additive GBM buffer mapping API. |
| ICON-GEOMETRY-API-PATCH | upstream candidate | Generic `_NET_WM_ICON_GEOMETRY` support in the XWM. |
| INITIAL-API-PATCH | upstream candidate | XWayland socket ownership and `spawn_on_sockets`; additive, existing API unchanged. |
| INPUT-METHOD-EPOCH-API-PATCH | upstream candidate | Generic input-method serial/epoch handling. |
| INPUT-METHOD-REPEAT-API-PATCH | upstream candidate | Key repeat through the input-method grab; general. |
| INSTANCED-TRIANGLES-PATCH | upstream candidate | Renderer performance change with no Roost dependency. |
| KEYBOARD-DELIVERY-OBSERVER-PATCH | tuna-specific | Observer hook shaped around Roost's input pipeline. |
| KEYMAP-STATE-API-PATCH | upstream candidate | `XkbContext::set_modifier_locked`, `KeyboardHandle::set_xkb_config_keeping_locks` and `Xkb::locked_layout` are general keyboard APIs. |
| LOCK-SURFACE-UNMAP-PATCH | upstream candidate | Session-lock surface unmap handling fix. |
| MIPMAP-MINIFY-PATCH | tuna-specific | Rendering-quality choice tuned for Roost's scene (diff holds only the `6a70ab144` LOD-bias delta over `47dce90bf`). |
| NATIVE-HDR-API-PATCH | upstream candidate | Connector HDR transactions; large, would need discussion first. |
| OVERLAY-PLANES-API-PATCH | upstream candidate | Overlay planes on `GbmBufferedSurface` (`test_planes`, `queue_buffer_with_overlays`); additive. |
| PER-FRAME-READ-FENCE-PATCH | upstream candidate | Renderer synchronisation fix. |
| RAW-YUV-PLANES-API-PATCH | tuna-specific | Plane access shaped for Roost's colour pipeline. |
| REGION-RECT-PATCH | upstream candidate | `wl_region` add/subtract correctness fix. |
| SESSION-LOCK-OUTPUTS-PATCH | upstream candidate | Per-output lock surface bookkeeping; general. |
| SHM-EARLY-RELEASE-PATCH | upstream candidate | Buffer release timing fix. |
| SHM-RESIZE-PATCH | upstream candidate | `wl_shm_pool.resize` handling fix. |
| SLEEP-RESET-API-PATCH | upstream candidate | `discard_pending_frames` for suspend recovery; additive. |
| TABLET-PAD-API-PATCH | upstream candidate | Tablet pad support; general feature. |
| TEXT-INPUT-FOCUS-API-PATCH | tuna-specific | Focus routing for Roost's IBus on-screen keyboard. |
| TEXT-INPUT-V3-V2-PATCH | tuna-specific | text-input v2 bridging for Roost's input-method stack. |
| TOUCH-SEQUENCE-API-PATCH | upstream candidate | Touch sequence API and touch DnD fix. |
| UNSCALED-NEAREST-PATCH | tuna-specific | Sampling choice for Roost's scaling policy. |
| VIEWPORT-EXISTS-ERROR-PATCH | upstream candidate | Raises `viewport_exists` on the object that defines it. |
| WINDOW-TYPE-API-PATCH | upstream candidate | Completes EWMH window-type atoms; no match in tree is exhaustive. |
| VRR-TEST-STATE-PATCH | upstream candidate | `use_vrr` tests the state it is about to commit. |
| WL-SEAT-10-PATCH | upstream candidate | Seat-driven key repeat for wl_seat version 10; the compositor's loop calls it. |
| X11-ACTIVE-WINDOW-API-PATCH | upstream candidate | `_NET_ACTIVE_WINDOW` support in the XWM. |
| X11-DEMANDS-ATTENTION-API-PATCH | upstream candidate | Demands-attention state in the XWM. |
| X11-EDGE-CONSTRAINTS-API-PATCH | upstream candidate | Edge-constraint state in the XWM. |
| X11-FRAMES-API-PATCH | tuna-specific | Server-side frames built for Roost's X11 frame renderer. |
| X11-ICONIC-STATE-API-PATCH | upstream candidate | Correct `WM_STATE` for iconic windows. |
| X11-INPUT-FOCUS-API-PATCH | upstream candidate | Input-focus model handling in the XWM. |
| X11-MODAL-STATE-PATCH | upstream candidate | `_NET_WM_STATE_MODAL` tracking behind the existing `is_popup`. |
| X11-PING-API-PATCH | upstream candidate | `_NET_WM_PING` support in the XWM. |
| X11-SELECTION-API-PATCH | upstream candidate | Selection transfer fixes and teardown in the XWM. |
| X11-UNMANAGED-API-PATCH | tuna-specific | Unmanaged-window policy specific to Roost. |
| XDG-DIALOG-CYCLE-PATCH | upstream candidate | Dialog parent cycle fix in xdg-toplevel. |
| XDG-FOREIGN-V1-PATCH | upstream candidate | xdg-foreign v1 handler fixes. |
| XDG-SHELL-FUZZ-PATCH | upstream candidate | Fuzzer-found hangs and panics in xdg-shell; best candidate. |
| XDG-TOPLEVEL-DRAG-PATCH | upstream candidate | Generic xdg-toplevel-drag support. |
| XDG-WM-BASE-7-PATCH | upstream candidate | Advertises xdg_wm_base version 7 once handled. |
| XKB-BELL-XSETTINGS-API-PATCH | tuna-specific | XKB bell and XSETTINGS plumbing for Roost's X11 integration. |
| XWAYLAND-MAY-GRAB-PATCH | upstream candidate | Grab-permission handling in the XWM. |
| YUV-CONVERSION-API-PATCH | tuna-specific | YUV conversion path tied to Roost's EGL setup. |

Un-diffed in-tree changes (no `*-PATCH.diff` file to send yet):

| Un-diffed change | Class | Reason |
| --- | --- | --- |
| `src/wayland/compositor/tree.rs` (`586e3a310`) | upstream candidate | Subsurface self-placement / missing-child panic fix (issue #203). |
| `src/input/keyboard/mod.rs` `input_discard` / `pending_modifiers` (`e3a9c908a`) | upstream candidate | General keyboard API for consumed key releases and retained modifier updates (issue #346). |
| `src/input/keyboard/mod.rs` `clear_forwarded_pressed_keys` (`9c03f4a7e`) | upstream candidate | General keyboard helper to clear forwarded holds at a focus boundary (#940). |
| `src/input/keyboard/mod.rs` & `src/wayland/input_method/` (`33c8dba72`, `998a44507`, `a0490142e`) | upstream candidate | Input-method `bind` filter enforcement, inert resource/child cleanup, grab-replacement guard, and `input_forward_to_focus` (issue #364). |
| `src/backend/egl/display.rs` (`72146a2aa`) | upstream candidate | General thread-safety race fix in `EGLDisplay::new` / `DISPLAYS` / `eglTerminate`. |
| `src/input/pointer/mod.rs` & `src/wayland/selection/data_device/` (`0460eaf1f`, `5e191a5ca`) | upstream candidate | `PointerHandle::pending_motion` and initial DnD target/surface-retention fix. |
| `src/wayland/seat/{mod.rs,pointer.rs}` `PointerHandle::new_pointer` (#4017) | upstream candidate | A wl_pointer created while the pointer rests on its client's surface gets the enter, as `new_kbd` does for the keyboard. |
| `src/xwayland/xserver.rs` `DISPLAY_TEST_LOCK` (`72dc867ac`) | upstream candidate | Serializes `XWaylandSockets` tests against parallel display reuse (depends on `INITIAL-API-PATCH`). |
| `src/xwayland/xserver.rs` `XWaylandClientData::process_id` (#410) | upstream candidate | Additive accessor for the spawned server's PID, which the compositor-made socket pair's peer credentials cannot give. |
| Unused `tracing::error` import cleanups (`3ca601f89`) | upstream candidate | Trivial warning cleanup across 6 files. |
| `src/backend/renderer/gles/{mod.rs,texture.rs}` mipmap base (`47dce90bf`) | tuna-specific | Base for `MIPMAP-MINIFY-PATCH` (`generate_mipmaps`, `mipmapped`, `mipmap_tests`). |
| `Cargo.toml` / `Cargo.lock` / `.github/workflows/ci.yml` maintenance | tuna-specific | Local vendored dependency updates (`libloading`, `rand`, lockfiles) and CI pins. |
