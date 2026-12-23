# P-AN-06

**Behavior:** Parent window dims behind an attached modal dialog (500 ms in, 250 ms out)

**Status:** pass

**Owner:** —

**Tests:**

- proof:MP-DIALOG-DIM
- proof:MD-X11
- proof:MD-OVERVIEW
- proof:V-MODAL-DIM
- cargo:a_nested_modal_stack_dims_every_parent_and_closing_the_top_restores_one
- cargo:x11_modal_dialogs_dim_their_parent_as_mutter_attaches_them
- cargo:window_clones_keep_the_modal_dim_of_their_window
- cargo:parent_dims_500ms_and_undims_250ms_quad
- cargo:overlapping_modal_membership_does_not_restart_and_reversal_is_continuous
- cargo:reduced_motion_preserves_fade_off_and_suppression_snap_and_parent_death_clears
- cargo:parent_brightness_change_invalidates_native_repaint_and_damage_layout
- cargo:live_attach_preference_gates_effect_without_restarting_logical_fade

**Evidence:**

Native xdg-dialog parent RGB shader and 500/250 ms fades;
transparent alpha preserved, overlapping children keep parent dimmed, and each level of a nested modal stack dims its own parent.
The brightness follows Clutter's truncated 8-bit CoglColor (97/127 a quarter-curve in), paired with GNOME 51 at 0/25/50/100/250/500 ms dimming and 0/25/50/100/125/250 ms undimming, full and reduced motion, on the multiplier and the parent's measured pixels (MP-DIALOG-DIM).
X11 dialogs with `_NET_WM_STATE_MODAL` dim their parent as Mutter attaches them (MD-X11, GTK3 on XWayland), and overview previews, workspace thumbnails and switcher images keep the dim as GNOME's actor clones do (MD-OVERVIEW).
On the installed Marlin image V-MODAL-DIM switches `attach-modal-dialogs` live under a GTK modal dialog and reads the parent's pixels (`scripts/lib/vm_wm_gates.py`).
Native GPU/DRM runs and the Marlin performance measurement are not made here and are tracked in [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049);
ADR 0008 item 3 waives the GPU performance comparison for v1 ([#498](https://github.com/tuna-os/tuna-desktop/issues/498));
[scope and focused proof](../modal-dim.md).
