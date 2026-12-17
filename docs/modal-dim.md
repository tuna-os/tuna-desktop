# Attached modal parent dimming

The native compositor applies GNOME Shell 51's parent brightness transition:
500 ms entering dim, 250 ms leaving, both ease-out-quad. [GNOME's WindowDimmer](https://github.com/GNOME/gnome-shell/blob/51.0/js/ui/windowManager.js)
sets brightness to -0.3 through an eight-bit color; the endpoint multiplier is
88/127. [Mutter's brightness shader](https://github.com/GNOME/mutter/blob/51.0/clutter/clutter/clutter-brightness-contrast-effect.c)
multiplies RGB and preserves premultiplied alpha.

Only native toplevels that actually request `xdg-dialog-v1.set_modal` (or
attach to an X11 parent through `mutter_x11_interop.set_x11_parent`) and have
a committed buffer trigger their managed parent's dimming. A transient parent
alone is insufficient. An X11 dialog carrying `_NET_WM_STATE_MODAL` (either at
map or via `_NET_WM_STATE` client messages) with `WM_TRANSIENT_FOR` pointing to
a managed X11 parent and a committed buffer dims that parent the same way.
Multiple attached modals keep one parent dimmed; closing
one cannot undim it while another remains. Removing the modal flag, minimizing
or unmapping the last modal restores brightness. Removing a parent releases its
transition. Reversing a fade starts from the current multiplier.

Full and reduced motion keep this brightness fade. Animations off snap to the
correct brightness. Overview, lock, gestures and keyboard workspace slides
settle the current target without animation; the hidden normal scene is not
painted over the overview or lock. Overview window previews carry the parent's
settled dim multiplier (`88/127` when attached, `1.0` when disabled or
detached). The shared slowdown factor scales new fades.

Rendering overrides the GLES texture shader only while drawing the parent's
surface elements, associated popup elements, overview preview elements, or
size-change snapshot. RGB is
dimmed while alpha, geometry, texture import, occlusion and higher windows remain
unchanged. Closing snapshots retain the last parent brightness. No extra
surface traversal, texture copy or per-frame shader compile is needed. One
program is cached per EGL context. A compile failure logs that dim rendering is
unavailable; this is a qualification failure, not parity evidence.

Native repaint signatures include the brightness uniforms (for both normal
windows and overview previews), so stationary parent buffers still repaint
throughout the fade and when live settings toggle in the overview. Changing
brightness currently requests full output damage. This transient cost requires
measurement on Marlin; steady state does not request frames solely for a stable
dim multiplier.

## Focused qualification

`scripts/tuna-modal-dim-proof --bin-dir OWNED_BINARIES --artifacts ARTIFACTS`
uses a real SHM Wayland peer (`tuna-modal-dim-client`), explicit xdg-dialog
requests, a real GTK3 X11 client (`scripts/lib/tuna-modal-dim-x11-client.py`)
over XWayland, a private Xvfb display and private session/accessibility buses.
Build the compositor, GTK shell and compositor example from one checkout under
the shared build-and-freeze lock; freeze all three before releasing it. With a
shared Cargo cache, clear every workspace package before switching checkouts.
The proof records binary hashes, source identity, state samples and actual
screenshots. It checks normal transient exclusion, 500/250 ms pixels, two-modal
overlap, transparent pixels, the actual GTK reduced/off settings bridge, parent
removal, live attach-modal settings disable/enable (both on the desktop and in
overview previews), real X11 `_NET_WM_STATE_MODAL` / `WM_TRANSIENT_FOR` dimming
and exclusion, and verified owned cleanup.

The GTK settings bridge watches `org.gnome.mutter attach-modal-dialogs` live.
Disabling it removes parent dimming immediately. Logical brightness transitions
continue independently, matching GNOME's `_syncEnabled` gate; enabling it reveals
the current logical brightness without restarting the fade. A missing schema uses GNOME's
enabled default. The proof records fixture schemas when this host lacks GNOME
51 settings; this does not qualify installed-image schema delivery. This setting
controls brightness here; modal placement and focus policy remain separate.

This implements the native normal scene, X11 modal roles, and overview preview
dimming. Paired native GPU/DRM, installed settings delivery (`#1072`),
color-management precision, nested modal stacks and Marlin performance
(`#1049`) remain unqualified. The ledger therefore remains partial.
