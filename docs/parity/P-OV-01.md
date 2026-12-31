# P-OV-01

**Behavior:** Super opens the overview with live window previews for the current workspace

**Status:** pass

**Owner:** —

**Tests:**

- journey:J-OV-OPEN
- proof:G-OV-OPEN
- proof:G-HOT-CORNER
- proof:G-OV-PICK
- proof:G-OV-CLOSE
- proof:G-OV-CLOSE-WAYLAND
- proof:G-OV-CLOSE-X11
- proof:G-OV-CLOSE-CONFIRM
- cargo:the_hovered_previews_close_button_keeps_it_hovered
- cargo:spread_previews_never_overlap_and_stay_in_the_picker
- cargo:activities_follow_live_primary_geometry_and_output_disconnect
- cargo:hot_corners_use_exposed_secondary_corners_and_live_gnome_policy
- cargo:hot_corner_regions_use_logical_pixels_at_fractional_output_scales
- proof:G-OVERVIEW-EASING
- cargo:opening_eases_out_sine_and_closing_eases_out_quad
- proof:G-HOT-CORNER-FULLSCREEN
- proof:V-HOT-CORNER-PRESSURE
- proof:V-HOT-CORNER-CONSTRAINTS
- proof:D-HOT-CORNER
- proof:D-HOT-CORNER-RTL
- cargo:native_pressure_barrier_uses_live_logical_scale_geometry
- cargo:hot_corner_follows_gnomes_setting
- cargo:hot_corner_opens_only_when_closed
- proof:V-RUNA-OVERVIEW

**Evidence:**

compositor-drawn workspace card with scaled live previews;
click picks (`crates/compositor/src/overview.rs`);
the hovered preview's close button closes its window (`meta_window_delete`: xdg_toplevel.close or WM_DELETE_WINDOW) and stays hovered while the pointer is on it, and a modal dialog the window then raises takes the overview to it (windowPreview.js `_deleteAll`, `addDialog`; G-OV-CLOSE, #1530);
recorded against GNOME 51 in `docs/gnome-parity.md`: overview with windows 1.3% off, a preview hovered 1.7%;
GNOME's 250 ms ease-out transition: the card grows out of the desktop and windows glide into their previews;
genuine fullscreen blocks the hot corner (G-HOT-CORNER-FULLSCREEN);
on the Marlin image built in CI run 38878636595, real relative-mouse pressure opens and rearms the corner and pointer locks/confinements suppress it (V-HOT-CORNER-PRESSURE, V-HOT-CORNER-CONSTRAINTS; also passed on the published image, nightly 38844351544);
on vkms at 125% an emulated relative mouse checks GNOME 51's 100 px / 1000 ms threshold, the sliding filter, rearm-to-close and the fullscreen guard, and a Hebrew session moves the barrier to the top-right (D-HOT-CORNER, D-HOT-CORNER-RTL)
On the installed Marlin image: Super opens the overview with Runa's search entry (V-RUNA-OVERVIEW, `runa/vm/drive`).
