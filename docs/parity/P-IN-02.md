# P-IN-02

**Behavior:** Touchpad gestures (three-finger overview, workspace swipe)

**Status:** pass

**Owner:** passes for v1 on emulated clickpad input through real libinput (drm-smoke on vkms and the installed Marlin image); a physical touchpad is not measured, and the GNOME 51 gate compares held progress, release target and duration, not pixels (a one-off comparison of its saved frames found differences in held overview chrome (since fixed), the workspace gap (since drawn) and the search entry's size (a recorded deviation), and is not a pixel gate); both are tracked in [#2825](https://github.com/tuna-os/tuna-desktop/issues/2825)

**Tests:**

- proof:D-TOUCHPAD-SWIPE
- proof:V-TOUCHPAD-SWIPE
- proof:OV-SWIPE-STACK
- cargo:a_held_swipe_keeps_window_clones_in_stacking_order
- cargo:three_or_more_fingers_are_the_shells_and_fewer_propagate
- cargo:travel_under_the_drag_threshold_moves_nothing_and_is_dropped
- cargo:an_exact_diagonal_commits_to_the_vertical_tracker
- cargo:natural_scrolling_off_reverses_the_gestures
- cargo:a_held_swipe_follows_the_fingers_under_every_motion_policy
- cargo:a_swipe_point_belongs_to_the_monitor_under_it
- cargo:the_transition_grows_the_card_and_glides_windows_like_gnome
- cargo:neighboring_workspaces_and_thumbnails_follow_intermediate_swipe_progress
- proof:G-SWIPE-PROGRESS
- proof:G-SWIPE-DIRECTIONS
- proof:G-SWIPE-REDUCED-MOTION
- proof:G-SWIPE-FOLLOW
- proof:G-SWIPE-VELOCITY
- proof:G-SWIPE-GNOME51
- cargo:a_swipe_matches_the_gnome_51_capture
- cargo:a_held_swipe_shows_the_search_entry_and_dash
- cargo:the_gap_between_workspaces_follows_the_strip
- cargo:a_swipe_follows_the_fingers_then_finishes_on_its_velocity
- cargo:a_flick_completes_faster_than_a_drag
- cargo:velocity_is_the_last_150_ms_of_travel
- proof:G-SWIPE-MOMENTUM
- cargo:swipe_release_projects_velocity_like_gnome
- cargo:a_released_swipe_keeps_its_momentum
- cargo:right_to_left_reverses_only_the_horizontal_trackers
- cargo:the_swipe_runs_from_the_desktop_through_the_window_picker_to_the_app_grid
- cargo:a_swipe_up_from_the_window_picker_snaps_to_the_app_grid
- cargo:a_held_app_grid_swipe_draws_between_the_picker_and_the_grid
- cargo:a_held_swipe_draws_the_grid_rising_with_the_fingers
- cargo:an_overview_workspace_swipe_follows_and_settles_across_workspaces
- cargo:overview_swipe_follows_workspace_progress_and_is_bounded
- proof:G-SWIPE-APPGRID
- proof:G-SWIPE-OVERVIEW-SCROLL
- cargo:rtl_mirrors_neighbors_thumbnails_and_app_grid_row
- cargo:pinch_and_hold_reach_the_client_under_the_pointer
- cargo:a_pinch_cut_by_a_focus_change_ends_cancelled
- cargo:no_client_hears_a_pinch_or_hold_while_locked
- proof:D-TOUCHPAD-PINCH-HOLD
- proof:D-SWIPE-MULTI
- proof:D-SWIPE-RTL
- cargo:right_to_left_mirrors_the_workspace_strip_under_a_held_swipe
- cargo:a_held_overview_swipe_scrolls_the_cards_the_other_way_right_to_left

**Evidence:**

three-finger swipe up/down toggles the overview, sideways switches workspace;
other swipes, and every pinch and hold, reach apps;
the overview follows a vertical three-finger swipe and settles where GNOME's swipe tracker projects the release, finishing with an out-cubic whose duration follows the fingers' velocity.
While a swipe holds the overview part-way, the window clones keep window stacking order (workspace.js `syncStacking`), so the focused window stays over the windows below it: OV-SWIPE-STACK holds a swipe at progress 0, 0.1 and 0.5 over a focused linux-dmabuf window opened before the window under it and eases a slow release back to the same desktop (#1512).
Four swipes are paired with a GNOME 51 capture (`tests/gnome-reference/swipe-motion-reference.json`, recorded by `.github/workflows/gnome-motion-reference.yml`): a slow one and a flick on each axis, as synthetic events handed to GNOME's own swipe trackers (`swipe-motion.js`), not libinput.
G-SWIPE-GNOME51 replays the same events through the nested session's gesture handler and `a_swipe_matches_the_gnome_51_capture` through the trackers: held progress within 0.001, the same release target and settled state, the release duration within 1 ms, and in the unit test the strip's offset within 1 px of GNOME's on a 1280 px monitor.
Frames of both sides are now recorded.
GNOME 51's are `swipe-<case>-held-<n>.png` and `swipe-<case>-settled.png` in the `gnome-reference-swipe-motion` artifact of `.github/workflows/gnome-motion-reference.yml`;
Tuna's are `swipe-gnome51-<case>-held-<n>.png` and `swipe-gnome51-<case>-settled.png` in the gtk-shell proof's artifacts (`.github/workflows/ci.yml`), saved by G-SWIPE-GNOME51.
Both sets cover `overview-return` and `workspace-return` (two held points and the settled state each) and `overview-flick` and `workspace-flick` (settled only).
The gate fails on a frame that is missing, blank or not 1280x800, and on a held frame that does not differ below the top bar from its settled frame (`scripts/lib/tuna-swipe-frames.py`).
The output size is the same, 1280x800; the scenes are not: GNOME's fixture is one test window on each of the first two workspaces over its default wallpaper, Tuna's frames show the nested proof session as its earlier gates left it (its own windows, wallpaper and shell).
The frames were compared once by eye and by edge measurement ([#2825](https://github.com/tuna-os/tuna-desktop/issues/2825)): GNOME 51's from run 51628801683, Tuna's from shard 3 of run 51628235206, in pixels on 1280x800.
This is not a passed pixel gate: the scenes differ, only shell geometry was compared, and three differences were found.
`overview-return`, held at 0.2 and 0.4: GNOME's card spans x 43-1236, y 56-771 and x 86-1193, y 80-743; Tuna's x 36-1243, y 47-771 and x 72-1208, y 62-743.
Each is within 1 px of the straight line from the work area to its own side's picker card, but GNOME draws the search entry, the dash and (at 0.4) the neighbouring workspace at x 1266, and Tuna draws no search entry or dash at either point, where the gate reads the overview as not yet open.
Tuna's missing neighbour follows from its larger card: `overview::transition` puts it past the right edge at 0.4.
Settled, both are back on the desktop.
The missing search entry and dash were a Tuna bug, fixed since that comparison ([#2915](https://github.com/tuna-os/tuna-desktop/issues/2915)): GNOME 51 shows the overview from a swipe's first non-zero progress (overview.js `_gestureUpdate`) and allocates the entry and dash at the same places in every controls state (overviewControls.js `ControlsManagerLayout.vfunc_allocate`).
The shell now maps both, without the keyboard, while a swipe holds the overview, and drops them when a release back to the desktop has eased; G-SWIPE-GNOME51 requires both surfaces at each held point of `overview-return` and neither on the desktop it settles to.
That gate reads the compositor's mapped layers, not GNOME's pixels, and the paint order between the card and the entry or dash at held points has not been compared.
The missing neighbour is not a separate difference: the two sides' picker cards differ with their thumbnail counts, and the held card is interpolated to them.
`overview-flick`, settled: both are in the window picker; the dash is at y 688-787 on both (x 385-893 GNOME, 390-889 Tuna, with different icons).
The search entry is x 455-824 on both, but y 44-80 on GNOME and 46-85 on Tuna (2 px lower, 3 px taller).
This is a recorded deviation: it was measured once on saved frames, its cause is not established and Tuna's entry keeps its size.
The card is 849x509 at (215, 152) on GNOME and 922x553 at (179, 108) on Tuna; GNOME's three workspaces have a thumbnail strip (x 567-710, y 99-130) and Tuna's two have none, so card size and position, thumbnails and neighbour cannot be compared here.
`workspace-return`, held at 0.2 and 0.4: the strip is 276 px and 552 px over on both; GNOME draws a 100 px dark gap between the workspaces (x 1004-1103, then 728-827), Tuna's frames of that run showed unbroken wallpaper there and no gap.
The gap follows from GNOME's source, not from the two scenes ([#2916](https://github.com/tuna-os/tuna-desktop/issues/2916)): each workspace carries its own wallpaper (`WorkspaceBackground`, workspaceAnimation.js at 51.0), the workspaces are `WORKSPACE_SPACING` (100) apart, and `.workspace-animation` fills between them with `$system_bg_color` (#222226 lightened 5%, `_misc.scss`, `_colors.scss`).
Tuna now does the same while the strip slides, leaving the one wallpaper in place in a crossfade: `a_swipe_matches_the_gnome_51_capture` puts the gap within 1 px of GNOME's at both held points, and G-SWIPE-GNOME51 fails when a held workspace frame lacks the gap's colour at the captured offset.
Settled, both are on the first workspace at offset 0.
`workspace-flick`, settled: both are on the second workspace at offset 0; its contents differ (GNOME has a window there, Tuna's is empty).
Not compared: whole frames, colors, window placement inside the cards, and the dash's width and icons.
Real libinput (proof:D-TOUCHPAD-SWIPE, drm-smoke on vkms): a uinput Synaptics TM3053-004 clickpad (the rmi4 driver's capabilities, libinput's litest-device-synaptics-rmi4.c) whose kernel-timestamped finger motion libinput classifies as a touchpad and turns into GESTURE_SWIPE events.
Through it, three fingers up hold the overview part way (0.42, then 0.77) and open it eased;
down closes it;
left/right slide to the next workspace and back;
a slow half swipe settles back (velocity 0);
a short 8 mm flick completes from 0.21 at 3.2 units/ms;
four fingers are the shell's too;
two-finger scrolling and pointer motion reach a GTK 4 client, no three- or four-finger swipe does;
natural-scroll off reverses scrolling and both gestures;
reduced motion keeps following and the eased release;
animations off follow and land at once.
Interrupted (the same gate): the emulated clickpad unplugged under a held vertical or sideways swipe leaves the overview and the workspaces settled where they began (libinput ends the gesture before it reports the removal) and works again once replugged, and locking under a held swipe closes the overview, which the same fingers moving on and lifting do not reopen.
On the installed Marlin image V-TOUCHPAD-SWIPE (marlin-vm, `scripts/lib/vm_shell_gates.py`) makes the same emulated clickpad in the guest (uinput, not hardware; ADR 0008 item 5): three fingers up hold the overview part way and open it, down closes it, a slow swipe released at rest short of half way settles back, and left/right slide to the next workspace and back.
Scope: that installed-image gate covers overview open, close and cancel, and workspace next and previous; the multi-output rule (D-SWIPE-MULTI), right-to-left (D-SWIPE-RTL), device loss and lock interruption (D-TOUCHPAD-SWIPE), and pinch and hold (D-TOUCHPAD-PINCH-HOLD) are proven on vkms in drm-smoke, not on the installed image. [P-IN-05](P-IN-05.md) is the precedent for a row that passes on emulated input.
Two resting fingers reach the GTK 4 client as a hold (begin, then end on lifting), and two- and three-finger pinches reach it with their finger count and a growing scale, while the shell stays at rest (proof:D-TOUCHPAD-PINCH-HOLD).
The same gate measures their effect in GTK 4 widgets: a hold stops a GtkScrolledWindow's kinetic scroll within 50 ms of its begin, at a time after the lift when the same fling without a hold is still coasting, and a GtkGestureZoom's scale passes 1.2 as two fingers spread and falls below 0.8 as they close.
GNOME 51's shell takes no pinch or hold: its swipe trackers read only TOUCHPAD_SWIPE (swipeTracker.js:120-204), and Mutter forwards TOUCHPAD_PINCH and TOUCHPAD_HOLD at every finger count to the client under the pointer through pointer-gestures (meta-wayland-pointer.c:999-1005 at 51.0).
A pinch cut by a pointer focus change ends cancelled on the surface it began on, as in `meta_wayland_pointer_client_maybe_cancel_gesture` (meta-wayland-pointer.c:237-256);
while the session is locked no client hears a pinch or hold.
A long swipe up from the desktop stops at the window picker;
from the window picker three fingers up draw the app grid part way (its shell surface maps and follows) and the release lands on the app grid, the shell's grid easing over the swipe's settle time;
down comes back to the picker.
The grid slides up from below the monitor with the fingers as it fades in, as GNOME 51's app display does (overviewControls.js:113-134, 221-239): G-SWIPE-APPGRID reads the shell's grid trace mid-swipe (partly opaque and partly shifted down) and at rest (fully shown and in place, or hidden), and `grid_animation::tests::a_held_swipe_draws_the_grid_rising_with_the_fingers` pins the slide.
In the open overview (four fixed workspaces) held fingers scroll the workspaces part way and past the next one with the active workspace unchanged, a held release settles on the nearest, and a fast flick crosses two or more in one ease.
Compositor matches GNOME 51's TouchpadSwipeGesture (js/ui/swipeTracker.js:120-204 at 51.0): three or more fingers (:35, :127), unaccelerated deltas (:142), a 16-unit drag threshold that commits to one axis and drops the travel before it (:153-179), the natural-scroll sign (:188-189), libinput cancel landing as a release (:194-198), a still history sample at begin (:509-513), and a horizontal swipe over a non-primary monitor moving nothing while workspaces are only on the primary (workspaceAnimation.js:509-512, workspacesView.js:961-962).
The vertical swipe drives GNOME's controls state across the desktop, the window picker and the app grid (ControlsState 0-2, overviewControls.js:33-37, 757-797; overview.js:355-397), kept within the snap points either side of where it began (swipeTracker.js:547-576, no long swipes for the overview), its release projected over those three points (:601-658);
the workspaces lerp between the window picker and app grid layouts with the state (overviewControls.js:588-600) and the shell's grid follows it (wire 0.49 OverviewSwipe: shown above the window picker, `_updateAppDisplayVisibility` :576-586; Show Apps set on release, `gestureEnd` :781-786).
In the open overview a sideways swipe drives the workspaces' scroll position live, every workspace a snap point with long swipes (workspacesView.js:876, 960-1002), settling with the projected velocity in an EASE_OUT_CUBIC;
a swipe caught mid-ease starts from where it is drawn.
Under an RTL shell text direction (InputSettings.right_to_left) the horizontal delta is negated (swipeTracker.js:593-595) and the desktop workspace strip runs right to left (workspaceAnimation.js:247, 287-317), as the overview's neighbouring cards, thumbnails strip and app grid row do (#1322): D-SWIPE-RTL (drm-smoke, `scripts/tuna-drm-dual`) swipes through the strip and the overview in a Hebrew session, then up to the app grid, where it reads its row of four workspace cards running right to left, all with the emulated clickpad.
D-SWIPE-MULTI, on two vkms outputs, proves the primary-only rule with the emulated clickpad: with the pointer on the secondary, sideways swipes move nothing on the desktop or in the overview, and with `workspaces-only-on-primary` false they slide both outputs.
The overview follows the fingers under every motion policy (overview.js:359-380, overviewControls.js:777-779) and its release takes animationUtils.js:23-33 durations;
locking mid-swipe interrupts it (swipeTracker.js:487-491).
