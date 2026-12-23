# P-OV-08

**Behavior:** An app's drag-and-drop runs through the overview: the hot corner and the Activities button toggles it, a window preview held 750 ms is activated so the drop lands there, a hovered workspace thumbnail is activated, and a cancel or a drop returns an overview still showing to the starting workspace

**Status:** partial

**Owner:** No GNOME 51 capture or installed-image gate yet; owner: overview

**Tests:**

- proof:G-DND-HOT-CORNER
- proof:G-DND-ACTIVITIES
- proof:G-DND-ACTIVITIES-CLOSE
- proof:G-DND-WINDOW-SWITCH
- proof:G-DND-CANCEL-RETURNS
- proof:G-DND-DROP-RETURNS
- proof:G-DND-TOUCH
- proof:G-DND-OVERVIEW
- cargo:a_client_drag_opens_the_hot_corner_even_where_only_pressure_does
- cargo:a_drag_resting_on_the_activities_button_opens_the_overview
- cargo:a_drag_resting_on_a_window_preview_activates_that_window
- cargo:a_preview_the_pointer_leaves_never_activates
- cargo:the_window_under_a_stationary_drag_takes_it_when_the_overview_closes
- cargo:hovering_a_thumbnail_activates_its_workspace
- cargo:cancelling_a_drag_returns_to_the_starting_workspace
- cargo:dropping_a_drag_returns_to_the_starting_workspace
- cargo:the_shells_own_drags_are_not_the_overviews
- cargo:a_window_preview_activates_after_750_ms_of_rest
- cargo:the_button_opens_the_overview_once_the_drag_rests_250_ms
- cargo:an_open_overview_is_closed_by_the_button
- cargo:a_thumbnail_miniature_is_not_a_window_target
- cargo:the_end_returns_an_open_overview_to_where_the_drag_began
- cargo:a_client_drag_opens_a_pressure_only_corner_by_hover_and_pressure_never_closes_it
- cargo:touch_motion_opens_hot_corner_only_during_client_drag
- cargo:a_touch_drag_opens_the_hot_corner_activates_a_preview_and_drops_stationary
- cargo:a_touch_drag_toggles_activities_switches_thumbnails_and_returns_on_drop
- cargo:a_touch_drag_ignores_a_second_fingers_corner_motion

**Evidence:**

Real `wl_data_device` pointer and touch drags between two protocol clients (`crates/compositor/tests/data_device.rs`) and real GTK 4 drags in the nested session (`scripts/lib/tuna-dnd-overview-proof.sh`) follow GNOME 51's `overview.js` (`_onDragBegin`, `_onDragMotion`, `_onDragEnd`, `DND_WINDOW_SWITCH_TIMEOUT` 750 ms), `panel.js` (`ActivitiesButton.handleDragOver`, 250 ms), `layout.js` (`HotCorner.handleDragOver`) and `workspaceThumbnail.js` (`handleDragOverInternal`) (`crates/compositor/src/dnd_overview.rs`, `WindowManager::client_dnd_pos`);
the supervised shell's own dash and grid drags are left to the shell.
Recorded against GNOME's source, not a GNOME 51 capture
