# P-WM-17

**Behavior:** Niri scroll mode keeps a separate view position for each workspace and stacks workspaces vertically

**Status:** partial

**Owner:** per-output strips remain a follow-up tracked in #1669.

**Tests:**

- cargo:scroll_view_offset_is_restored_per_workspace
- proof:G-SCROLL-WORKSPACE-VIEW
- proof:G-SCROLL-VERTICAL-SLIDE
- proof:G-SCROLL-SWIPE
- proof:G-SCROLL-SWIPE-FINGERS
- cargo:a_vertical_swipe_takes_niris_300_units_and_a_sideways_one_gnomes_400
- cargo:a_swipes_release_uses_the_distance_of_its_axis
- cargo:a_vertical_switch_stacks_the_next_workspace_below
- cargo:right_to_left_mirrors_a_horizontal_switch_without_a_vertical_offset
- cargo:a_press_during_a_sideways_swipe_or_its_release_finishes_sideways
- cargo:a_vertical_swipe_during_a_sideways_release_settles_it_and_starts_vertical
- cargo:a_vertical_slide_stacks_the_wallpapers_with_a_band_between
- cargo:scroll_mode_switches_slide_windows_vertically_and_other_layouts_sideways

**Evidence:**

Scroll mode stores strip offsets per workspace, restores them when switching back, and keeps each offset with its workspace when insertion shifts indices.
The desktop proof runs the workspace-view regression.
Key, wheel and vertical-swipe switches slide vertically by the output's height plus a tenth; a sideways workspace swipe keeps GNOME's sideways slide (`docs/adr/0016-scroll-mode-vertical-workspaces.md`).
A vertical desktop swipe takes niri's 300 touchpad units per workspace, a sideways one GNOME's 400.
