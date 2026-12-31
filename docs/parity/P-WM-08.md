# P-WM-08

**Behavior:** Multitasking preferences: fixed workspace count, workspaces on primary only, edge tiling, new-window centering and current-workspace-only app switching

**Status:** partial

**Owner:** —

**Tests:**

- cargo:fixed_workspaces_keep_empty_slots_and_reject_out_of_range_commands
- cargo:shrinking_fixed_workspaces_preserves_window_ids_titles_and_focus
- cargo:fixed_count_clamps_to_schema_range_and_insertion_uses_last_valid_slot
- cargo:removing_last_window_preserves_fixed_slots_and_dynamic_reenable_prunes_them
- cargo:fixed_workspace_layout_has_exact_slots_and_no_insertion_placeholder
- cargo:gaps_compact_without_changing_window_identity_contents_or_focus
- cargo:dialog_grace_expires_at_one_second_and_has_no_past_due_deadline
- cargo:greatest_overlap_selects_secondary_and_primary_wins_ties
- cargo:primary_change_moves_workspace_affinity_without_moving_windows
- cargo:all_workspace_window_state_survives_delta_wire
- cargo:multitasking_preferences_survive_positional_wire
- cargo:application_workspace_filter_scopes_groups_counts_and_thumbnails
- cargo:window_workspace_filter_is_independent_and_changes_live
- cargo:enabling_filter_reconciles_an_open_remote_selection
- runa:keys_are_watched_before_they_are_first_read_and_stay_applied
- proof:G-TILE-PREVIEW
- proof:G-WS-INSERT
- cargo:secondary_output_windows_are_sticky_and_unstick_onto_the_active_workspace
- cargo:edge_tiling_off_shows_no_preview_and_drops_floating
- cargo:uncentred_placement_takes_mutters_first_fit_then_corner_cascade
- cargo:center_new_windows_survives_positional_control_wire
- proof:G-EDGE-TILING-OFF
- proof:G-SWITCHER-WORKSPACE
- proof:G-WS-FIXED
- proof:G-CENTER-NEW-WINDOWS
- proof:D-WORKSPACES-PRIMARY
- proof:V-WORKSPACES-FIXED
- proof:V-WORKSPACES-SETTINGS
- proof:V-MULTITASKING-SETTINGS-APPS-EDGES
- proof:V-WORKSPACES-PERSIST
- proof:S-RUNA-DEFAULTS

**Evidence:**

The shell reads `num-workspaces` (1–36), `dynamic-workspaces`, `workspaces-only-on-primary`, `edge-tiling` and `center-new-windows` (protocol 0.41) live into InputSettings (`crates/shell-gtk/src/main.rs`);
the compositor keeps fixed slots, moves windows from removed workspaces to the new last one, compacts dynamic ones with GNOME's 1 s dialog grace and departed-workspace keep-alive leases woken by the idle scheduler (`state.rs`, `workspace_tracker.rs`), shows secondary-output windows on every workspace and lands them on the active workspace when they leave that state (mutter `meta_window_on_all_workspaces_changed`), gates pointer edge tiling, and places new windows centred or by mutter's `find_first_fit` (`windows.rs`);
the app and window switchers apply their independent `current-workspace-only` keys live (`crates/shell-host/src/model.rs`).
Nested gates G-WS-FIXED, G-EDGE-TILING-OFF, G-SWITCHER-WORKSPACE and G-CENTER-NEW-WINDOWS prove each toggle's visible effect.
D-WORKSPACES-PRIMARY (drm-smoke, two vkms configfs connectors, `scripts/tuna-drm-dual`) runs `workspaces-only-on-primary` on real DRM with GTK clients: Super+Page_Down hides the primary's window while the secondary's stays shown and drawing, with the key false both hide, and a window dragged from the secondary onto the primary stays on the workspace it was carried on.
On the source-built Marlin image, the V-WORKSPACES-SETTINGS gate works the workspace controls of stock GNOME Settings' Multitasking page by real keys beside a second virtual output: fixed and dynamic counts with the window on a removed workspace moving to the new last one, and workspaces on the primary display only or on all displays, read from the second output's pixels ([vm-proofs.md](../testing/vm-proofs.md)).
V-WORKSPACES-SETTINGS passed on the source-built Marlin image in main run [51686116723](https://github.com/tuna-os/tuna-desktop/actions/runs/51686116723) (commit `3c39bebe2c5ddfe87c95846336e2c03de83a55e8`), on two virtual outputs and the page's workspace controls only.
This is per-gate evidence, not a green run: the marlin-vm-integration job and the run as a whole concluded failure on other gates.
A main run containing the merged gate is accepted here in place of a pull request's own marlin-vm leg.
It passed again in main run [51728625142](https://github.com/tuna-os/tuna-desktop/actions/runs/51728625142) (commit `d834e368d127c9d1b9057a18b123861f9a1fd3af`), whose marlin-vm-integration job concluded success; the run as a whole concluded failure on other jobs.
Earlier, in main run 51658806339, the gate failed, its keyboard walk never recognising focus in the Number of Workspaces field.
V-WORKSPACES-FIXED sets the count keys as the session user there, and V-WORKSPACES-PERSIST reads all three workspace keys back from the next session's compositor after a real restart ([vm-lifecycle.md](../vm-lifecycle.md)).
V-WORKSPACES-PERSIST, in its earlier form covering those three keys only, passed on the source-built Marlin image in main run [51686116723](https://github.com/tuna-os/tuna-desktop/actions/runs/51686116723), whose marlin-vm job concluded success.
In run 51728625142 it was not reached: the lifecycle stopped at the unrelated V-LOCK-SMARTCARD-MISSING gate.
Still missing: physical multiple-output qualification ([#1049](https://github.com/tuna-os/tuna-desktop/issues/1049)), a run on the published image (beta.4 or later), and a side-by-side GNOME 51 comparison.
The V-MULTITASKING-SETTINGS-APPS-EDGES gate is added for the page's App Switching and Window Resize (edge tiling) controls ([vm-proofs.md](../testing/vm-proofs.md)) but not yet shown passing on the installed image: in run [51732395603](https://github.com/tuna-os/tuna-desktop/actions/runs/51732395603) it failed because it pressed Alt+Tab, which this image binds to the window switcher, not the app switcher (it now presses Super+Tab), and in run [51741356456](https://github.com/tuna-os/tuna-desktop/actions/runs/51741356456) the session had already logged out during V-INTROSPECT-X11. Main run [51756905775](https://github.com/tuna-os/tuna-desktop/actions/runs/51756905775) failed with the switcher listing only Settings; its commit `53ba036dd` predates the Super+Tab fix and its guest log shows the window switcher stepping, so it is the Alt+Tab failure again. The shell now also watches the switcher and input keys before first reading them (hardening, not a demonstrated cause). Until it passes, they are covered only by the nested G-SWITCHER-WORKSPACE and G-EDGE-TILING-OFF gates.
V-WORKSPACES-PERSIST now also checks restart persistence of those keys (`edge-tiling` stored and applied, app switching's `current-workspace-only` stored value only, not the switcher's behaviour), but the extended gate is not yet shown passing.
Also not verified: `center-new-windows`, covered only by cargo tests and the nested G-CENTER-NEW-WINDOWS.
Startup-sequence workspace leases are not applicable: GNOME produces them only for launches onto a named workspace, a path Tuna's overview lacks ([#337](https://github.com/tuna-os/tuna-desktop/issues/337); [scope](../testing/multitasking-preferences.md))

Runa Tuna opens an app from the dock, the overview or a shortcut at its window on this workspace first, by the same rule (`ShellModel::raise_order`), checked in a session by `runa/defaults`.
