# P-SY-09

**Behavior:** Clients find the remaining Mutter protocols and versions, including native DRM lease, explicit sync and dmabuf feedback

**Status:** partial

**Owner:** Remaining: explicit sync on a physical GPU (emulated virgl timeline syncobjs and feedback are proven by V-SYNCOBJ without virtio QMP surface capture; physical GPU drivers remain hardware-only), direct scanout of a fullscreen client and its dmabuf scanout tranche are off by default (`TUNA_DIRECT_SCANOUT=1`) and unmeasured on a GPU, as is the cursor plane (#1045; the tool for both, D-SCANOUT-COST and D-CURSOR-COST, is proven on vkms only, and the [GPU run](../testing/nested-proofs.md#measuring-direct-scanout-on-a-physical-gpu) remains), KMS overlay planes for non-fullscreen clients (`TUNA_OVERLAY_PLANES=1`, #3503, [ADR 0031](../adr/0031-kms-overlay-planes.md)) commit placed overlay planes alongside the primary plane and report `overlay_planes` in `TUNA_COMPOSITOR_STATE` (`D-OVERLAY-PLANES-STATE` verifies state-file omission and schema on vkms, and `D-OVERLAY-PLANES` that a vkms overlay plane reads a windowed client's own buffer; the composed pixels are not read back), while GPU/performance measurement remains pending; async page flips on a physical GPU (`TUNA_TEARING_CONTROL=1`, beyond GNOME 51; vkms has none; #2660); the colour protocols are tracked under P-DS-03. DRM lease: leasing a real VR headset (`non-desktop`) is hardware-only and unqualified; per-GPU lease devices on multi-GPU systems are not implemented (Tuna Desktop drives one DRM device). Text-input v2 never sends action, language or preedit_hint (Mutter sends no language and no reachable action; preedit hints need IBus attributes input-method-v2 lacks). Toplevel drag: Chromium and Firefox tab detach proven nested only, not on native hardware. Hardware-only and not needed for v1 ([maintainer, #364](https://github.com/tuna-os/tuna-desktop/issues/364#issuecomment-8060770958)): explicit sync on a physical GPU, direct scanout (#1045), async page flips (#2660), leasing a real headset and multiple GPUs

**Tests:**

- cargo:edge_states_follow_mutters_edge_constraints
- cargo:a_dmabuf_the_renderer_cannot_import_is_refused
- cargo:windows_take_planes_nearest_on_the_highest
- cargo:a_frame_only_the_renderer_can_draw_is_composited_whole
- cargo:a_buffer_the_plane_cannot_read_as_it_is_stays_composited
- cargo:what_passes_alone_but_not_with_the_placements_before_is_composited
- cargo:an_element_reaching_outside_the_output_stays_composited
- cargo:a_nearer_element_on_a_lower_plane_leaves_the_farther_one_composited
- proof:D-OVERLAY-PLANES-STATE
- proof:D-OVERLAY-PLANES
- cargo:overlay_planes_snapshot_reports_placements_counts_and_composited_reasons
- cargo:overlay_planes_commit_failure_records_refusal_and_falls_back
- cargo:overlay_planes_caches_fb_and_verdict_across_steady_frames_and_invalidates_on_change
- cargo:overlay_planes_refuses_failed_import_per_format_not_per_plane
- cargo:overlay_planes_deferred_commit_failure_recovers_queued_plan
- cargo:frame_cost_mark_shown_keeps_overlay_windows_visible_and_unculled
- cargo:scene_skip_placed_updates_real_scene_including_stills_blur_snapshots_and_bell
- cargo:runtime_overlay_wiring_skips_placed_marks_shown_and_recovers_on_commit_error
- cargo:deferred_frame_submitted_error_recovers_overlays_and_marks_frame_owed
- cargo:a_regular_file_fails_the_real_renderer_import_check
- cargo:software_gl_refuses_a_buffer_it_cannot_map
- cargo:gtk3_v1_exports_import_through_either_version_and_revoke
- cargo:wl_fixes_destroys_a_registry_and_its_announcements_stop
- cargo:dmabuf_feedback_names_the_renderer_device_like_mutter
- cargo:dmabuf_is_advertised_only_with_renderer_formats
- cargo:advertised_globals_match_the_golden_list
- cargo:background_blur_regions_apply_on_commit_like_mutter
- cargo:a_blur_region_for_a_destroyed_surface_is_a_protocol_error
- cargo:background_blur::tests::blur_smooths_what_is_behind_the_region_and_nothing_else
- cargo:background_blur::tests::damage_touching_a_sample_repaints_all_of_it
- cargo:background_blur::tests::region_edges_cover_the_pixels_whose_centres_mutters_quads_hold
- cargo:occlusion::tests::a_blur_sample_area_repaints_beneath_opaque_surfaces
- proof:G-WAYLAND-INFO
- proof:G-XDG-WM-BASE-7
- proof:G-XDG-FOREIGN-V1
- proof:V-GTK3-PORTAL
- proof:G-WL-FIXES
- proof:G-WL-SEAT-10
- cargo:a_version_10_keyboard_hears_the_seat_repeat_a_held_key
- cargo:older_keyboards_never_arm_the_seat_repeat
- cargo:a_key_the_input_method_hands_back_repeats_while_it_is_held
- proof:G-BACKGROUND-BLUR
- cargo:window_clones_blur_what_is_behind_their_blur_region
- proof:G-BACKGROUND-BLUR-CLONE
- proof:G-BACKGROUND-BLUR-ROUNDED-REGION
- proof:G-BACKGROUND-BLUR-ROUNDED
- proof:G-BACKGROUND-BLUR-ROUNDED-GNOME
- proof:G-BACKGROUND-BLUR-ROUNDED-REGION-125
- proof:G-BACKGROUND-BLUR-ROUNDED-125
- proof:G-BACKGROUND-BLUR-ROUNDED-GNOME-125
- proof:G-BACKGROUND-BLUR-ROUNDED-REGION-15
- proof:G-BACKGROUND-BLUR-ROUNDED-15
- proof:G-BACKGROUND-BLUR-ROUNDED-GNOME-15
- proof:G-BACKGROUND-EFFECT-LIFETIME
- proof:D-LEASE
- proof:D-LEASE-CONFIGURED
- cargo:monitors_for_lease_round_trip_in_mutter_format
- cargo:a_monitor_for_lease_that_is_not_disabled_invalidates_its_configuration
- cargo:saving_keeps_and_clears_the_lease_flag_of_a_monitor_set
- cargo:verify_leases_only_switched_off_known_monitors
- cargo:layouts_offer_only_switched_off_connected_monitors_for_lease
- cargo:the_lease_flag_follows_a_monitor_that_stays_off
- cargo:monitors_for_lease_are_read_and_reported
- cargo:only_switched_off_monitors_for_lease_give_up_their_resources
- cargo:a_configured_monitor_leases_its_own_crtc
- cargo:mutter_debug_list_syntax
- cargo:non_desktop_connectors_are_for_lease
- cargo:named_desktop_connectors_are_for_lease
- cargo:other_desktop_connectors_stay_on_the_desktop
- cargo:descriptions_follow_mutter
- cargo:toplevel_drag_places_a_detached_window_under_the_pointer_and_drops_it_in_place
- cargo:toplevel_drag_accepted_drop_reports_drop_performed_once
- cargo:toplevel_drag_escape_returns_the_window_to_its_start
- cargo:toplevel_drag_ends_cleanly_when_its_toplevel_drag_or_source_goes
- cargo:toplevel_drag_protocol_errors_match_mutter
- cargo:toplevel_drag_frees_a_maximized_window_at_48_px_of_vertical_travel
- cargo:toplevel_drag_frees_a_tiled_window_at_48_px_on_either_axis
- cargo:toplevel_drag_measures_the_travel_from_the_attach_offset
- cargo:toplevel_drag_escape_keeps_or_returns_the_layout
- cargo:toplevel_drag_keeps_the_attach_point_when_a_held_window_changes_layout
- cargo:toplevel_drag_drop_after_a_held_window_changes_layout_keeps_the_change
- cargo:toplevel_drag_holds_a_window_maximized_while_it_follows
- cargo:toplevel_drag_leaves_a_window_made_fullscreen_while_held
- cargo:toplevel_drag_drop_before_the_threshold_keeps_the_layout
- cargo:toplevel_drag_ending_before_the_threshold_keeps_the_layout
- cargo:toplevel_drag_moves_a_maximized_window_to_the_output_the_pointer_enters
- cargo:toplevel_drag_keeps_a_maximized_window_when_the_pointer_enters_an_output_lower_down
- cargo:toplevel_drag_counts_the_travel_from_the_crossing
- cargo:toplevel_drag_escape_keeps_the_output_a_maximized_window_moved_to
- cargo:toplevel_drag_moves_no_tiled_or_fullscreen_window_to_another_output
- cargo:toplevel_drag_remaximizes_a_shaken_window_on_another_output
- cargo:toplevel_drag_escape_after_remaximizing_keeps_that_output
- cargo:toplevel_drag_remaximizes_a_shaken_window_only_in_the_top_48_px
- cargo:toplevel_drag_holds_a_shaken_window_in_the_band_of_its_own_output
- cargo:toplevel_drag_remaximizes_no_other_window
- cargo:toplevel_drag_remaximizes_a_window_shaken_from_a_tile
- cargo:toplevel_drag_only_restores_a_tile_on_the_motion_that_frees_it
- cargo:toplevel_drag_keeps_a_window_shaken_from_a_tile_floating_outside_the_band
- cargo:toplevel_drag_escape_after_remaximizing_a_tile_tiles_it_where_it_was
- cargo:toplevel_drag_escape_maximizes_a_window_still_shaken_from_a_tile
- cargo:toplevel_drag_end_notes_the_output_the_window_is_left_on
- cargo:toplevel_drag_in_scroll_mode_follows_a_detached_window_and_drops_it_into_the_strip
- cargo:toplevel_drag_in_scroll_mode_moves_a_shown_column
- cargo:toplevel_drag_in_scroll_mode_escape_returns_the_column_and_view
- cargo:toplevel_drag_in_scroll_mode_moves_a_floating_layer_window_like_gnome
- cargo:toplevel_drag_in_scroll_mode_ends_cleanly_when_its_source_or_toplevel_goes
- cargo:toplevel_drag_in_scroll_mode_lets_go_on_a_workspace_or_mode_change
- cargo:toplevel_drag_in_scroll_mode_keeps_the_window_at_the_pointer_while_the_edge_scrolls
- cargo:toplevel_drag_in_scroll_mode_passes_over_the_dialogs_of_the_lifted_window
- cargo:toplevel_drag_in_scroll_mode_leaves_a_dialog_on_its_parent
- cargo:toplevel_drag_in_scroll_mode_keeps_hold_while_a_workspace_empties
- cargo:toplevel_drag_in_scroll_mode_follows_the_finger_of_a_touch_drag
- cargo:toplevel_drag_in_scroll_mode_drops_a_detached_window_where_the_finger_lifts
- cargo:toplevel_drag_moves_a_floating_window_with_the_finger
- cargo:toplevel_drag_tiles_a_window_dropped_at_the_edge_by_a_finger
- cargo:toplevel_drag_in_scroll_mode_returns_the_column_when_the_touch_is_cancelled
- cargo:toplevel_drag_does_not_tile_a_window_when_the_touch_is_cancelled_at_the_edge
- proof:G-TOPLEVEL-DRAG
- proof:G-TOPLEVEL-DRAG-SHAKE
- proof:D-TOPLEVEL-DRAG-MONITOR
- proof:D-TOPLEVEL-DRAG-REMAXIMIZE
- proof:G-TOPLEVEL-DRAG-BROWSER
- proof:G-TOPLEVEL-DRAG-FIREFOX
- proof:G-TOPLEVEL-DRAG-SCROLL
- cargo:explicit_sync_is_advertised_only_with_timeline_syncobj
- cargo:explicit_sync_needs_every_capability_mutter_checks
- cargo:explicit_sync_commit_checks_follow_mutters_order
- cargo:a_destroyed_surface_releases_applied_held_and_pending_points_once
- cargo:a_second_syncobj_surface_is_surface_exists
- cargo:a_second_syncobj_surface_after_a_recreated_one_is_surface_exists
- cargo:a_timeline_that_does_not_import_is_invalid_timeline
- cargo:an_shm_buffer_under_explicit_sync_is_unsupported_buffer
- cargo:a_dmabuf_without_points_is_no_acquire_point
- cargo:a_dmabuf_without_points_on_a_recreated_syncobj_surface_is_no_acquire_point
- cargo:bufferless_commits_and_shm_after_destroy_are_accepted
- proof:D-SYNCOBJ
- proof:G-SYNCOBJ
- proof:V-SYNCOBJ
- proof:G-XWAYLAND-GRAB
- proof:G-XWAYLAND-GRAB-LOCK
- cargo:without_xwayland_allow_grabs_an_override_redirect_grab_takes_no_focus
- cargo:a_denied_window_is_never_locked_onto
- cargo:an_allowed_grab_locks_focus_until_the_grab_is_destroyed
- cargo:unmapping_or_destroying_the_locked_window_gives_the_keyboard_back
- cargo:super_escape_ends_the_focus_lock
- cargo:the_lock_screen_keeps_its_keys_and_ends_the_focus_lock
- cargo:xwayland_grabs_follow_mutters_access_rules_end_to_end
- cargo:the_xwayland_keyboard_grab_global_is_hidden_from_ordinary_clients
- cargo:mutters_default_list_grants_its_viewers_by_class_or_instance
- cargo:deny_rules_win_over_allow_rules_and_the_client_message
- cargo:the_client_message_grants_an_unlisted_window
- cargo:a_lone_bang_is_ignored_and_globs_apply_to_rules
- cargo:gpatternspec_globs_match_the_whole_string
- cargo:actual_gio_watch_delivers_live_focus_mode_changes_on_the_owned_context
- proof:G-OSK-INPUT-PANEL
- cargo:text_input_v2_panel_requests_reach_the_shell_like_mutter
- cargo:text_input_v1_binds_keep_mutters_reenable_panel_request
- cargo:set_available_actions_raises_mutters_invalid_action_errors
- cargo:presence_input_panel_off_hides_at_once
- cargo:hide_input_panel_follows_the_0_61_osk_gesture_and_round_trips
- cargo:input_panel_off_follows_its_keyboard_update
- proof:D-DIRECT-SCANOUT
- cargo:direct_scanout_is_off_unless_the_flag_is_exactly_one
- cargo:direct_scanout_takes_one_opaque_element_covering_the_output
- cargo:direct_scanout_leaves_what_only_the_renderer_can_do_to_it
- cargo:direct_scanout_takes_only_a_whole_unscaled_buffer_of_a_known_layout
- cargo:direct_scanout_asks_a_refusing_kernel_again_only_for_a_new_scene
- cargo:direct_scanout_refuses_a_layout_only_for_errors_that_reject_the_buffer
- cargo:a_failed_drm_commit_names_its_errno
- cargo:direct_scanout_retries_an_import_that_failed_for_want_of_resources
- cargo:direct_scanout_counts_client_frames_and_reports_the_last_queued
- cargo:direct_scanout_is_not_in_use_once_the_output_stops_showing_it
- proof:D-SCANOUT-TRANCHE
- proof:D-SCANOUT-COST
- proof:D-CURSOR-COST
- cargo:direct_scanout_reports_its_tranche_whatever_the_global_can_carry
- cargo:a_scanout_tranche_is_what_the_renderer_and_the_plane_both_read
- cargo:a_scanout_tranche_outlives_interruptions_but_not_fullscreen
- cargo:a_window_is_fullscreen_on_its_own_output_until_it_leaves
- cargo:a_fullscreen_window_moved_to_another_output_is_fullscreen_only_there
- cargo:a_floating_window_that_covers_its_output_counts_as_fullscreen_there
- cargo:a_fullscreen_column_stays_fullscreen_on_its_output_wherever_the_strip_scrolls
- cargo:a_scanout_candidates_feedback_gains_a_scanout_tranche_and_loses_it_again
- cargo:a_surface_asking_while_a_scanout_candidate_gets_the_tranche_at_once
- cargo:a_version_3_dmabuf_global_sends_no_scanout_feedback
- proof:D-TEARING-CONTROL
- cargo:tearing_control_is_off_unless_the_flag_is_exactly_one
- cargo:tearing_control_is_advertised_only_with_the_flag_and_async_page_flips
- cargo:tearing_hint_is_double_buffered_and_reverts_when_its_object_goes
- cargo:a_second_tearing_control_for_a_surface_is_a_protocol_error
- cargo:async_flip_needs_the_offered_protocol_and_the_surfaces_hint
- cargo:a_refused_async_flip_falls_back_to_a_normal_one_with_the_same_frame
- cargo:an_async_flip_claims_neither_vsync_nor_the_vblanks_time
- cargo:async_flips_are_not_taken_for_a_device_without_vblanks

**Evidence:**

At Mutter 51's versions now: xdg_wm_base 7 (constrained states from Mutter's edge constraints, version-gated), zxdg_exporter_v1/zxdg_importer_v1 sharing v2's handle table (GTK 3 export, portal v2 import; revoke destroys imports), wl_fixes 1 (destroy_registry), wl_seat 10 (the seat repeats a held key as `repeated` for version 10 keyboards, which are told rate 0; older ones repeat by themselves; unlike Mutter the repeat ends when the focus moves), zwp_linux_dmabuf_v1 5 with default feedback naming the renderer's EGL render (else DRM) node, 3 without one, zwp_text_input_manager_v3 2 (show_input_panel/hide_input_panel set input-panel ON/OFF at commit as text_input_commit_state; OFF reaches 0.62 shells as `HideInputPanel` and closes GNOME's keyboard at once; version 1 re-enable stays ON; set_available_actions raises Mutter's invalid_action errors), xdg_toplevel_drag_manager_v1 1 as meta-wayland-toplevel-drag.c (an attached toplevel follows the drag pointer at its offset, shown under it when attached unmapped, outside the drop-target hit test; drop leaves it, Escape returns it; `dnd_drop_performed` on release; Mutter's two errors) (`docs/protocols.md`, [#364](https://github.com/tuna-os/tuna-desktop/issues/364));
ext_background_effect_manager_v1 1 (blur capability, double-buffered region, Mutter's errors) with the blur drawn on the GLES path as Mutter's meta-background-effect.
GTK 4.24's rounded regions (CSS backdrop-filter with border-radius, one rectangle per corner row) blur exactly the device pixels whose centres Mutter's quads hold at 100%, 125% and 150%, the same pixels GNOME 51 blurs for the same client (blur-parity lane, `scripts/tuna-blur-parity`);
GNOME 51.1 fills them from the wrong part of the frame at fractional scales, so only scale 1's grey is compared.c/clutter-blur.c (gaussian, sigma radius/2 at radius 24, downscaled, saturation 1.25, grain), proven by a headless GPU pixel test and in the nested session, not on hardware;
Overview previews and Alt+Tab thumbnails blur a client's region scaled and clipped with the clone, as Mutter 51's surface actor paints it in every clone (G-BACKGROUND-BLUR-CLONE: in a real overview preview the bars behind a window's half-width region are smoothed, beside it they stay sharp; the thumbnail, clip and region removal are read back from a headless GPU test; not on hardware);
G-BACKGROUND-EFFECT-LIFETIME (blur-parity lane) proves from captured compositor output that the blur is absent before its commit, present while the effect object lives and gone after destroy.
The nested `--protocols-only` slice drives each with a real client (`crates/compositor/examples/protocol-probe.rs`): G-XDG-WM-BASE-7 (a version 7 bind's maximized window is tiled and constrained on every edge, a version 6 bind's tiled only), G-XDG-FOREIGN-V1 (a v1 export imported through v2 parents the dialog, revoke destroys the import and unparents, v2 export imports through v1, unknown handles are destroyed), G-WL-FIXES (destroy_registry), G-WL-SEAT-10 (a real key held for two seconds repeats for a version 10 keyboard until its release and never for a version 9 one), G-BACKGROUND-BLUR (one-pixel stripes behind a clear blur-region window are smoothed, beside it they stay sharp) and G-OSK-INPUT-PANEL (with the on-screen keyboard enabled, a text-input version 2 field opens no keyboard until show_input_panel; hide_input_panel closes the shell's keyboard while the field keeps focus, show_input_panel opens it again; set_available_actions with none raises invalid_action);
G-WAYLAND-INFO holds these globals at GNOME's versions.
The dmabuf v5 path is exercised by a headless client test only (the nested renderer names no DRM node, so it offers v3);
GPU-capable native and installed-image qualification remain open.
wp_drm_lease_device_v1 1 on the native backend only, as Mutter: one global for the session's DRM device even with nothing to lease;
non-desktop connectors and those named in `TUNA_DEBUG_LEASE_CONNECTORS` (Mutter's `MUTTER_DEBUG_LEASE_CONNECTORS` syntax) stay off the desktop and are offered;
a lease takes a free CRTC with its primary (and cursor) plane, withdraws the connector, and ends on destroy, lease-fd close, hotplug removal or VT switch.
D-LEASE on vkms: the normal session advertises the global with no connector;
with the env var the vkms connector is offered, leased (the lessee fd holds it and a CRTC), withdrawn and offered again after destroy and after the fd closes.
A monitor switched off and configured for lease (`monitors-for-lease`, monitors.xml `<forlease>`) is offered as in Mutter 51 and stays listed with `is-for-lease`.
D-LEASE-CONFIGURED on two emulated vkms outputs (`scripts/tuna-drm-dual`): B off without the property is not offered; with it B's CRTC is off and B alone is offered, leased, withdrawn and offered again while A scans out; kept on the dialog, the next session offers it; extending to B while a client scans out on its lease ends the lease, withdraws B and relights it in the kernel. No physical hardware is claimed.
wp_linux_drm_syncobj_manager_v1 1 behind Mutter's checks (meta-wayland-linux-drm-syncobj.c: native fence sync, EGL device node, DRM_CAP_SYNCOBJ_TIMELINE, syncobj eventfd) on either backend;
commit errors in Mutter's order via `third-party/smithay/DRM-SYNCOBJ-PATCH.diff`;
acquire points hold commits on the event loop, release points signal when the buffer is dropped, or at once for commits still held when their surface is destroyed.
Gate and errors without a timeline are tested headless against a stand-in device;
vkms (D-SYNCOBJ), the nested session's software renderer (G-SYNCOBJ: Mutter's reason logged, no global for a real client) and bochs report no timeline syncobjs, so the global stays absent there.
On the `marlin-vm` job's `explicit-sync` dual-GPU leg (`scripts/tuna-vm-lane` `--profile explicit-sync`, `scripts/lib/explicit_sync_vm.py`, `scripts/lib/tuna-explicit-sync-guest.py`, `scripts/lib/tuna-explicit-sync-client.c`, `packaging/marlin/vm-lane/Containerfile.explicit-sync`, artifact `native-explicit-sync`), std VGA carries boot, QMP captures and the display session on bochs, while after lifecycle admission a second shipped `tuna-compositor` launches via `seatd` with `TUNA_DRM_DEVICE` bound to the `virtio-gpu-gl-pci` card, modesets unwatched and records V-SYNCOBJ across all 19 real DRM/GBM/EGL timeline, dmabuf-feedback, presentation-ordering, buffer-reuse, discard-release, error and legacy-v3 cases against its Wayland socket with both instances disambiguated in the receipt.
zwp_xwayland_keyboard_grab_manager_v1 1 is offered to Xwayland only (Mutter's global filter) and grants as `meta_xwayland_grab_is_granted`: `!` rules deny, then `_XWAYLAND_MAY_GRAB_KEYBOARD` or an allow rule grants;
rules are Mutter's built-in list plus `org.gnome.mutter.wayland xwayland-grab-access-rules`, GLib globs on WM_CLASS class or instance.
A granted grab inhibits shortcuts on its surface;
Super+Escape ends it.
With `org.gnome.mutter.wayland xwayland-allow-grabs` true (default false), a granted grab on an override-redirect window also locks keyboard focus on it, as `meta_xwayland_grab_should_lock_focus` ([meta-xwayland-grab-keyboard.c](https://gitlab.gnome.org/GNOME/mutter/-/blob/51.0/src/wayland/meta-xwayland-grab-keyboard.c)): the focus window is unchanged, and the lock ends with the grab or its window, on Super+Escape, or when the lock screen, overview, a shell dialog or menu, a popup grab or the close dialog takes the keyboard.
Headless real-X11-client tests cover off, allowed, denied, unmap, destroy, Super+Escape and lock screen;
in the nested session G-XWAYLAND-GRAB-LOCK has an override-redirect X11 window's grab get no real key with the key false, and a key and a Super tap with it true, until Super+Escape.
A real Xwayland and X11 client exercise it in the check job;
in the nested session G-XWAYLAND-GRAB has an X11 remote-viewer's `XGrabKeyboard` take a real Super tap with the overview shut until Super+Escape, while XTerm's grab is refused and Super opens the overview.
Toplevel drag is proven by headless real-client tests (touch drags included: the window follows the finger, not the mouse, and a cancelled touch drops nothing: it ends as Escape does) and in the nested session by G-TOPLEVEL-DRAG (a real pointer drag: a toplevel attached unmapped shows at the pointer less its offset and follows it; a release over nothing sends `dnd_drop_performed` then `cancelled` and leaves it where it fell);
G-TOPLEVEL-DRAG-SHAKE does the same with a shown, maximized window: as Mutter's `update_move` it keeps its layout and rectangle until 48 px of vertical travel (a tiled one 48 px on either axis), then floats with the pointer at the same proportion of its frame and stays where dropped; Escape, a drop or the drag's end before that leaves the layout alone, and a window restored, re-tiled or maximized by its client or a shortcut during the drag keeps its attach point and returns to its first layout on Escape (headless tests);
D-TOPLEVEL-DRAG-MONITOR (hotplug lane, `scripts/tuna-dock-monitors-proof`) drags such a window between two DRM outputs, which are vkms, with a uinput mouse: still maximized, it moves to the output the pointer enters near the top, and 48 px further down floats and is dropped there;
D-TOPLEVEL-DRAG-REMAXIMIZE, with `edge-tiling` off, shakes it loose on its own output, then has it maximized again on the other as the pointer enters near the top, and does the same with one tiled by Super+Left (Mutter 51.0 `update_move`, `shaken_loose`);
G-TOPLEVEL-DRAG-BROWSER (blur-parity lane, `scripts/tuna-toplevel-drag-proof`) is a nested Chromium proof on the packaged compositor: Fedora's Chromium, driven by pointer and keyboard input alone, detaches a tab through `get_xdg_toplevel_drag` and `attach`, the window follows the pointer and stays where dropped, the tab reattaches over the original strip, Escape cancels, and the browser exiting mid-drag releases the grab;
Scroll mode, which Mutter has no counterpart for, drags a floating-layer window the same way; a strip window leaves the layout, follows the pointer and joins the strip where dropped, and Escape brings it back to its column and view (headless tests). Launchers, dialogs on their parent and fullscreen columns stay put.
G-TOPLEVEL-DRAG-SCROLL (same lane, the same script with `--scroll`) runs the Chromium journey in scroll mode, entered with a real Super+Shift+T: the torn-off tab follows the pointer and becomes a column at the drop position, reattaches, comes back on Escape and releases on browser exit;
G-TOPLEVEL-DRAG-FIREFOX (same lane, `scripts/tuna-toplevel-drag-firefox-proof`) is a nested Firefox proof: Fedora's Firefox, a Wayland client driven by pointer and keyboard input alone, drags a tab out into a second window that stays mapped and drags it back onto the first tab strip; after an Escape-ended drag and after exiting mid-drag, clicks and keys work. It uses a plain `wl_data_device` drag (no `xdg_toplevel_drag` request is required; the observed counts are recorded), so no window follows the pointer, and Firefox 162.0.2 tears the tab off on Escape too (recorded, not asserted, and not compared with GNOME);
native hardware remains unproven;
D-DIRECT-SCANOUT (drm-smoke, vkms) has the kernel's primary plane read a fullscreen client's own dmabuf with `TUNA_DIRECT_SCANOUT=1` (`crates/compositor/src/drm/direct_scanout.rs`), and the compositor's buffer once the window leaves fullscreen;
D-SCANOUT-TRANCHE, in the same session, has the output's scanout tranche list the XRGB8888 LINEAR layout that plane is reading. Where the global is version 4 or later the client must also get the tranche while fullscreen and lose it after; with a version 3 global the pass message says that delivery was not exercised, and headless client tests cover it;
D-SCANOUT-COST (drm-smoke, vkms) samples the compositor's CPU time, and GPU engine time where the driver counts it, per client frame (`scripts/lib/drm_frame_cost.py`) with that client scanned out directly and again composited in a session without the flag. It proves the measurement, not a saving: vkms renders in software and has no engine counters;
D-CURSOR-COST (drm-smoke, vkms) does the same for pointer motion from an emulated mouse, per second and per motion event, with the pointer on the cursor plane (`TUNA_HW_CURSOR=1`, which also moves libinput to its own thread) and composited without the flag; `scripts/tuna-drm-cost` takes all four samples in one run on a physical GPU, which has not been done;
D-TEARING-CONTROL (drm-smoke, vkms) sets `TUNA_TEARING_CONTROL=1` too: the kernel reports no async page flips, so `wp_tearing_control_manager_v1` is absent and every direct frame is a normal flip. The hint, the flip decision, its fallback and the feedback flags are covered by headless and unit tests (`crates/compositor/src/tearing_control.rs`, `crates/compositor/src/drm/async_flip.rs`); a real async flip needs a physical GPU and is unproven
