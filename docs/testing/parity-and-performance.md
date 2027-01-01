# Parity, animation and frame cost

Captures compared with GNOME 51, the animation clock they use, and frame cost.
Part of [running tests locally](../testing.md).

## Pixel parity capture (not in CI)

`scripts/tuna-parity-capture` captures Tuna Desktop in the states
`scripts/tuna-gnome-reference` captures GNOME 51 in, for comparison with
`scripts/lib/tuna-parity-compare.py`. CI does not run it on a pull request;
the dispatched `gnome-reference-capture` workflow runs its
`--close-dialog-only` and `--keyring-prompt-only` pairs. The workflow and the states are in
[pixel parity with GNOME 51](../gnome-parity.md).

`scripts/tuna-gnome-reference --orca` records a real GNOME 51 Orca session on
a host with podman: Orca (Fedora 45's, installed beside GNOME Shell 51) is
turned on through `screen-reader-enabled` and driven by
`tests/gnome-reference/orca.js`. It first hides the overview GNOME opens at
login, and returns to the desktop before each part. First come the dash (Super,
a quick Ctrl+Alt+Tab onto its first item, Right twice), the app grid (opened and
closed; no app tile is focused), the calendar and a held Ctrl+Alt+Tab, on the
desktop and again with the overview open. In the calendar, Super+V focuses the
message list's Clear button; five Tabs go to the today button, Previous month,
the month, Next month and today's weekday heading, the first of seven headings
that come before the days. Down then moves to the first day under that heading
(`calendar-day`), and Down again to the day a week later (`calendar-arrow`).
The script then opens the speech proof's two windows and walks the top bar,
overview search, window previews, app grid tiles, quick settings, Alt+Tab and a
notification with that proof's keys, for comparison with its gates. It then
opens and closes Run a Command and opens the Log Out dialog through the shell's
own `EndSessionDialog.Open`, since the container has no gnome-session, moves
through its buttons with Tab and leaves it with Escape, pressing none of them.
Next the real gnome-keyring asks for a locked login keyring's password; the
script presses Tab twice and then Escape, typing nothing and never unlocking.
It ends with the lock screen up to typing in the unlock prompt. The container's
GDM is a stub, so the script sets the prompt's question and records no unlock.
The job log says
whether the overview was open and which window had the focus as each step started.
`target/gnome-reference-orca/spoken.log` holds what it
said, one `=== <step>` mark per step, and `image.txt` the package versions. The
script prints both, keeps the speech as `spoken-report.txt`, and fails when a
step is missing or Orca said nothing; it asserts no utterance. The
`gnome-orca-reference` workflow runs it on demand and on pull requests that
touch the recorder. The recording is the reference for `G-ORCA-SPEECH-DASH` and
`G-ORCA-SPEECH-CALENDAR` in `scripts/tuna-orca-speech-proof`. The top bar,
search, window previews, app grid tiles, quick settings, Alt+Tab and
notification gates there are compared with run 51472733960. Where a gate
differs from the recording its comment says so, and
[P-A11Y-06](../parity/P-A11Y-06.md) lists the differences. App names differ
because the two sessions have different apps installed. The Run a Command and
lock screen speech is compared with run 51635268514.

`scripts/tuna-gnome-reference --swipe-motion` records GNOME 51's three-finger
touchpad swipes on a host with podman (`tests/gnome-reference/swipe-motion.js`).
The input is synthetic events handed to GNOME's own `TouchpadSwipeGesture`, with
fixed timestamps and natural scrolling on: it exercises GNOME's recogniser,
tracker and drawing, not libinput or a physical touchpad. Four swipes start on
the desktop: a slow one up and a slow one sideways, each held at two positions
and released to settle back, and a flick each way that opens the overview or
switches workspace. `swipe-motion.json` has every event, what GNOME drew at each
hold (the overview state, or the workspace strip's progress and x), the
release's duration and target, and the settled state, with a frame per hold and
per settled state. `scripts/tuna-swipe-motion-reference` distils it to
`swipe-motion-reference.json` and rejects a failed or incomplete capture, a hold
that never moved and a swipe that ended in the wrong place. The manual
`gnome-motion-reference` workflow runs both, prints the distilled JSON in its
log and also publishes it as a job notice (one per swipe if it is too long for a
single notice) and in the step summary.

The recorded reference is `tests/gnome-reference/swipe-motion-reference.json`.
`G-SWIPE-GNOME51` replays its events, with their times, through
`TUNA_PROOF_SWIPE_INPUT` and requires the held progress within 0.001, the same
release target and settled state, and the release duration within 1 ms.
`cargo:a_swipe_matches_the_gnome_51_capture` replays them through the trackers
and also compares the workspace strip's offset, within 1 px. Both compare
positions and timing from synthetic events, not pixels or a physical touchpad.

`scripts/tuna-gnome-reference --desktop-motion` records three GNOME 51 desktop
transitions (`tests/gnome-reference/desktop-motion.js`): the screenshot flash
over the screen and over one area, the wallpaper crossfade after a
`picture-uri` change, and the hot-corner ripples. GNOME's own code starts each
one: a call of its screenshot service (as the portal, by owning its bus name,
for which `run.sh` keeps the real portal backend from starting in the capture
container: GNOME's unsafe mode would put an icon and a notification in the
frames), the setting, and the hot corner's pressure trigger (no pointer moves).
The script pauses every transition and seeks it to fixed times, each ripple ring after its
own delay, and records opacity, scale, position and the flash's colour with a
frame per time. `scripts/tuna-desktop-motion-reference` distils
`desktop-motion.json` and rejects a failed, incomplete or implausible capture,
but not one that differs from Tuna Desktop. The `gnome-motion-reference`
workflow runs both and publishes the result as above, with one notice per
transition if it is too long.

The recorded reference is `tests/gnome-reference/desktop-motion-reference.json`.
`cargo:flashes_match_the_gnome_51_capture`,
`cargo:the_crossfade_matches_the_gnome_51_capture` and
`cargo:ripples_match_the_gnome_51_capture` compare Tuna Desktop's timing,
opacity and scale with it.
`cargo:a_wallpaper_swap_matches_the_gnome_51_capture` and
`cargo:hot_corner_ripples_match_the_gnome_51_capture` do so through the state
that draws the wallpaper swap and the hot-corner ripples.
`G-SCREENSHOT-FLASH-CLOCK` takes the opacities it
expects in the output pixels from it. The wallpaper's and the ripples' pixels
are not compared with GNOME's.

`scripts/tuna-gnome-reference --shield-motion` records the lock curtain and the
screen transition (the monitor-change fade) in the same way
(`tests/gnome-reference/shield-motion.js`), full motion only: the
`org.gnome.Shell.ScreenTransition` method, called as the portal
(0/250/375/500/625/750 ms), the curtain coming down after `ScreenShield.lock`
(0/62/125/187/250 ms), and lifting after `ScreenShield.deactivate`
(0/62/125/187/250/300 ms). GNOME eases the lifting curtain twice in a row with
different durations; the script records the transition left on the actor. It
turns off the lightboxes that would black out the frames, and records opacity,
translation, position, size and scale. `scripts/tuna-shield-motion-reference`
distils `shield-motion.json` under the same rules, and the
`gnome-motion-reference` workflow runs both and publishes the result. The
committed reference is
`tests/gnome-reference/shield-motion-reference.json` (run 51594609699), which
`cargo:the_curtain_lowers_as_in_the_gnome_51_capture`,
`cargo:the_curtain_lifts_as_in_the_gnome_51_capture` and
`cargo:a_monitor_change_fades_as_in_the_gnome_51_capture` compare Tuna Desktop's
timing, translation and opacity with. The startup capture is not scripted
([#1455](https://github.com/tuna-os/tuna-desktop/issues/1455)).
gnome-shell calls an automation script's exported `init()` before the startup
animation, while `run()` starts only after it, so that capture has to hold its
transitions from `init()`.

`scripts/tuna-gnome-reference --transient-motion` records GNOME 51's transient
surfaces in the same way (`tests/gnome-reference/transient-motion.js`), full
motion only: the date menu opening and closing (0/38/75/113/150 ms), the OSD
showing, changing its level and hiding (0/25/50/75/100 ms), a notification
banner coming in and going out (0/50/100/150/200 ms), and the end-session dialog
with its lightbox opening and closing (0/25/50/75/100 ms). GNOME's own menu,
OSD, message-tray and D-Bus entry points start each one; the script only
lengthens the OSD's 1.5 s hide timeout, which would end it between two frames.
It records opacity, scale, pivot, position and size, the OSD level's bar value
and the lightbox's vignette, with a frame per time.
`scripts/tuna-transient-motion-reference` distils `transient-motion.json` under
the same rules, and the `gnome-motion-reference` workflow runs both and
publishes the result. The recorded reference is
`tests/gnome-reference/transient-motion-reference.json`: GNOME Shell 51.2 in
image `13a32a18b239`, from workflow run 51555991016. The unit tests of
`crates/shell-gtk/src/transient.rs` and `crates/compositor/src/menu_close.rs`
compare Tuna Desktop's motion with every sample, except the banner going out,
and `G-TRANSIENT-CLOSE-CLOCK` compares the running compositor's menu close at
75 ms. It also checks that the date menu's rendered 75 ms frame follows that
curve from Tuna's own 0 and 150 ms frames, and `G-TRANSIENT-OPEN-CLOCK` the
same of its open from the closed screen and the 150 ms frame.
`gnome-motion-reference.yml` holds GNOME's own date-menu frames to the same
open and close checks, so the two shells' pixels are compared indirectly, never
diffed frame to frame.
[P-AN-09](../parity/P-AN-09.md) records what differs or is not compared.

`scripts/tuna-gnome-reference --popup-motion` scripts the capture of two more
surfaces (`tests/gnome-reference/popup-motion.js`): a quick-settings submenu
opening and closing with the dim on the rest of the menu (every 50 ms from 0 to
400 ms), and Alt+Tab's thumbnail strip fading in and its popup fading out
(0/25/50/75/100 ms). The script adds its own GNOME `QuickMenuToggle`, so the
submenu does not depend on the session's devices, and holds Alt+Tab on a virtual
keyboard over two windows of GNOME's perf helper. A submenu moves in two steps,
so the sampler lets the first finish and freezes the second on the same
timeline. `scripts/tuna-popup-motion-reference` distils `popup-motion.json`
under the same rules, and the `gnome-motion-reference` workflow runs both. The
recorded reference is `tests/gnome-reference/popup-motion-reference.json`:
GNOME Shell 51.2 in image `526d2a699eb5` (`gnome-shell-51.2-1.fc45`,
`mutter-51.2-1.fc45`), from run 51628801683. Tests in `transient.rs` compare
the submenu's two steps (ease-out cubic, 200 ms each) and the menu's dim with
what Tuna draws, and tests in `switcher.rs` compare the two Alt+Tab fades. They
pair values and timing, not pixels
([P-AN-09](../parity/P-AN-09.md)).

`scripts/tuna-gnome-reference --message-motion` captures three
more (`tests/gnome-reference/message-motion.js`): a message added to and removed
from the date menu's list (0/25/50/75/100 ms), a notification card expanding and
collapsing (0/50/100/150/200 ms), and the on-screen keyboard's extended-key
popup opening and closing (0/50/75/100/150 ms). The script adds its own
notifications, acknowledged so that no banner covers the list, and expands the
card and shows the popup with the methods GNOME's expand button and long press
call, not with pointer input. `scripts/tuna-message-motion-reference` distils
`message-motion.json` under the same rules, and the `gnome-motion-reference`
workflow runs both. The
recorded reference is `tests/gnome-reference/message-motion-reference.json`:
GNOME Shell 51.2 in image `0b8d9a0bebf1` (`gnome-shell-51.2-1.fc45`,
`mutter-51.2-1.fc45`), from run 51721747047. Tests in `transient.rs`,
`card_expand.rs` and the compositor's `menu_close.rs` compare it with what Tuna
computes. The differences Tuna keeps are listed in
[P-AN-09](../parity/P-AN-09.md).

`scripts/tuna-gnome-reference --ibus-candidates` records GNOME 51's own IBus
candidate popup under a GTK 4 entry, and `scripts/tuna-ibus-candidates-reference`
validates and distils it
([details](../gnome-parity.md#ibus-candidate-popup-p-in-01)). The dispatched
`gnome-reference-capture` workflow runs both with mode `ibus-candidates`. Tuna
Desktop's popup is compared with run 51494957184's figures; the distilled
reference is not committed yet.

`scripts/tuna-gnome-reference --overview-transitions` samples two more pairs of
GNOME 51 overview transitions on a host with podman
(`tests/gnome-reference/overview-transitions.js`): the window picker to app grid
swap and back, and search shown and cleared. Every transition GNOME starts is
paused and seeked to the sample time minus its own delay. The sampled search is
the session's second: GNOME shows the results of the first without a fade.
The search is also shown and cleared from Show Apps (`search-show-app-grid`,
`search-clear-app-grid`), because `search-clear` runs on the window picker,
where the app display is hidden. Run 52004968303 (GNOME 51.2, image
`9cf717a8bf1677ed151419bebb4cd140a3f07fe4489902b3951557b558d3e685`) captured
both: 250 ms ease-out-quad on the results and the app display, no delay, and
Tuna's search fade matches within one byte level.
`overview-transitions.json` lists each transition's target, property, duration,
easing and delay, and at each sample and once settled the overview state and the
opacity and rectangle of the active workspace's card, the app display, the
thumbnails and the search results, with a frame.
The grid is then shown and hidden again with a landscape and a portrait window
open (`app-grid-show-windows`, `app-grid-hide-windows`), which also record each
window's frame and, at each sample, its preview's window rectangle and opacity.
Run 51927462332 (GNOME 51.2) captured both, and
`the_app_grid_swap_previews_match_the_gnome_51_capture`
(`crates/compositor/src/overview.rs`) holds Tuna's previews to them.
A third window on the second workspace is then added and the grid shown and hidden
once more (`app-grid-show-neighbour`, `app-grid-hide-neighbour`), which also
record that window and, at each sample, the second workspace's card and its
preview. These two `-neighbour` directions have not been captured yet.
It also holds a three-finger touchpad swipe from the window picker towards the app
grid (`app_grid_swipe`, `app-grid-swipe-return`), which `swipe-motion.js` does not.
The input is synthetic, as there: events handed to the overview's own swipe tracker
(natural scrolling set and read back), resting at about state 1.2 and 1.4 for a
frame each, then released back to the window picker. It records the tracker's
progress, the overview state and the card, app display, thumbnails and search
results at each hold, the release and the settled picker. Run 52026252748
(GNOME 51.2, image
`f34243522b1fdaea21486b02973f59154b2493f9ccdbe05f5d3064220e82ba74`, artifact
`gnome51-overview-transitions`, not committed) captured it:
`an_app_grid_swipe_draws_the_card_and_releases_as_the_gnome_51_capture`
(`crates/compositor/src/overview.rs`) checks the compositor's held progress,
card rectangle, corner radius and shadow levels against the held PNGs, and
release target/duration;
`a_held_app_grid_swipe_and_release_match_the_gnome_51_capture`
(`crates/shell-gtk/src/grid_slide.rs`) checks `app_display` visibility, y
offset and full opacity (`255`) at both holds and on release.
The script also records the search entry and dash at each hold and at the
settled picker, and the distiller requires them. Run 52968978065 (GNOME 51.2,
image `b257748b7c0dc6269c33ab2d287d6c606dd2e22e92c6478c0ea25ec60c83eff3`,
artifact `gnome51-overview-transitions`, not committed) captured them:
`the_entry_and_dash_stay_put_through_an_app_grid_swipe_as_in_the_gnome_51_capture`
(`runa/src/tests/transitions.rs`) holds Runa's to them at both holds and on
release. The GTK shell's are not compared.
`scripts/tuna-overview-transitions-reference` distils the capture and rejects a failed or
incomplete capture, a direction that never moved and a preview that is missing,
comes or goes, or never moves. The
`gnome-reference-capture` workflow runs both with mode `overview-transitions`
and publishes the distilled JSON in its log, one job notice per direction and
the step summary.

`scripts/tuna-gnome-reference --overview-thumbnails`
(`tests/gnome-reference/overview-thumbnails.js`) samples a workspace thumbnail
being added to the overview's strip and one collapsing. GNOME issues each step
from the completion of the one before, so the sampler completes a held
transition once the sample time reaches its end and holds the next one from
there. `scripts/tuna-overview-thumbnails-reference` distils it, and the
`gnome-reference-capture` workflow runs both with mode `overview-thumbnails`.
The sampled values from run 51787792910 are written into
`thumbnail_add_and_collapse_match_the_gnome_51_capture`
(`crates/compositor/src/overview.rs`); no reference file is committed.
The same script also takes the strip appearing (`strip-appear`) and going
(`strip-disappear`), with the window previews and the active card. Every
transition must finish in these two, so they are sampled to 600 ms, past the
500 ms the panel's workspace dot takes (the other two stop at 450 ms). These two
directions have not been run on GNOME yet.

`scripts/tuna-gnome-reference --overview-drag`
(`tests/gnome-reference/overview-drag.js`) presses a window preview with a
virtual pointer, drags it, and releases it over the wallpaper (`drag-begin`,
`drag-cancel`), then drags it again and releases it over another preview of its
workspace, which accepts the drop without moving the window (`drag-revert`, the
750 ms revert, sampled to 950 ms with the dash's fade back and the overview
labels' and buttons' 200 ms return that follow it),
sampling the preview, the dash and the thumbnails strip the same way.
`scripts/tuna-overview-drag-reference` distils it, and the
`gnome-reference-capture` workflow runs both with mode `overview-drag`. Run
51813661867 measured GNOME 51.2 pressing, dragging and dropping a preview on
nothing (`drag-begin`, `drag-cancel`, image
`0027cb1d8eafe6f93e72f28034f61eec7a627641ba7a89c31f34cb485ae9a3b8`);
`the_window_drag_matches_the_gnome_51_capture`
(`crates/compositor/src/overview.rs`) and
`the_window_drag_dash_fade_matches_the_gnome_51_capture`
(`crates/shell-gtk/src/dash_motion.rs`) compare Tuna with copies of its values.
Run 52192615687 measured the 750 ms revert of an accepted drop (`drag-revert`,
GNOME 51.2, image
`b8a58560a79d4fb8e372dd266feadbc5f7ff2dd28de963822e983b36487c5f4e`),
sampled to 950 ms; `the_window_drag_revert_matches_the_gnome_51_capture` and
`the_window_drag_revert_hover_matches_the_gnome_51_capture`
(`crates/compositor/src/overview.rs`) compare Tuna with copies of its values
for the 750 ms revert and the post-revert 750–950 ms hover scale return, while
`crates/shell-gtk/src/preview_chrome.rs` (`the_hover_overlay_matches_the_gnome_51_capture`,
`the_hover_chrome_travel_matches_the_rectangles_gnome_51_drew`) covers the
200 ms `EASE_OUT_QUAD` caption/close-button fade and chrome travel once hover
enables at 750 ms,
`runtime::overview_revert_publish_tests::republish_after_overview_revert_into_updates_control_hub_and_requests_state_publish`
exercises the extracted `republish_after_overview_revert_into` helper with
`ControlHub::flush` across 749 ms, 750 ms, and settled ticks (updating
`hovered` and `OverviewWindowDrag(false)` and requesting `publish_state` when
the revert ends), and `G-OV-DRAG-REVERT-HOVER` verifies via `cstate` polling on
the frozen proof clock that preview hover and overlays stay suppressed through
749 ms and return after the 750 ms revert completes.
The capture values are written into the tests; no reference file is committed.
Still open: paired GNOME 51 panel captures (`docs/parity/P-AN-07.md`).

`scripts/tuna-gnome-reference --overview-dash`
(`tests/gnome-reference/overview-dash.js`) starts and quits an app that is not a
favorite, moves a virtual pointer onto a favorite and off it, and drags a
favorite's icon to another place and off the dash, sampling the dash item, its
label or the drag placeholder, and the neighbouring items, the same way.
`scripts/tuna-overview-dash-reference` distils it, and the
`gnome-reference-capture` workflow runs both with mode `overview-dash`. Where
pointer motion starts no label fade, the sampler sets the item's hover and
records `input: signal`. Run 51888072513 measured GNOME 51.2: an item is added
and removed over 200 ms, and its label shows over 150 ms and hides over 100 ms,
all ease-out-quad with 0 ms delay; both label directions recorded
`input: pointer`. The run's file is
`tests/gnome-reference/overview-dash-reference.json`.
`items_match_the_gnome_51_capture` and `labels_match_the_gnome_51_capture`
(`crates/shell-gtk/src/dash_motion.rs`) compare Tuna with copies of its values;
they do not read the file.
Run 51915584814 also sampled the drag placeholder (200 ms ease-out-quad on
scale and opacity, delay 0, shown and hidden);
`the_placeholder_matches_the_gnome_51_capture` holds copies of those values,
and no file of that run is committed.

`scripts/tuna-gnome-reference --overview-hover-panel`
(`tests/gnome-reference/overview-hover-panel.js`) moves a virtual pointer onto a
window preview in the window picker and off it again, and samples the preview's
window, title and close button the same way.
It does this for a 640x480 window (`hover-enter`, `hover-leave`) and then, with
that window replaced, for a 360x560 one (`hover-enter-portrait`,
`hover-leave-portrait`) and for a 480x480 one (`hover-enter-square`,
`hover-leave-square`; run 51979835509), and records each preview's resting size
(608x456, 342x532 and 456x456).
`scripts/tuna-overview-hover-panel-reference` distils it, and the
`gnome-reference-capture` workflow runs both with mode `overview-hover-panel`.
The panel background is not captured: St runs that CSS transition on a timeline
private to `StWidget`, which a script cannot pause or seek. Where the pointer
starts no transition, the sampler calls the preview's `showOverlay` or
`hideOverlay`, and the reference records `input` as `signal`, not `pointer`. The
first run (51712503001) timed out before any transition. Run 51723243515
(GNOME 51.2) succeeded; its values are written into
`hover_matches_the_gnome_51_capture` and
`the_hover_overlay_matches_the_gnome_51_capture`, and no reference file is
committed. Run 51956783548 added the portrait (342x532) directions,
`hover-enter-portrait` and `hover-leave-portrait`, which the same tests and
`the_hover_chrome_travel_matches_the_rectangles_gnome_51_drew` hold. Run
51979835509 (image `277c3fc17fec0dbdd0f1b362983652e61c00c44ee30c4e17c589c0393c9ab572`)
added the square (456x456) directions, `hover-enter-square` and
`hover-leave-square`, held by the same three tests.

The committed reference,
`tests/gnome-reference/overview-transitions-reference.json`, is run 51590356307
(GNOME 51.2). Run 51627310092 measured the same values; only the image digest
differs. All four of its directions are paired with what the compositor draws:
`the_app_grid_swap_matches_the_gnome_51_capture` (grid shown and hidden:
duration, delay, easing, controls state, active workspace card) and
`search_fades_match_the_gnome_51_capture` (search shown and cleared: duration,
delay, easing, card rectangle and paint opacity). The `check` job runs both.
`the_app_grid_card_radius_matches_the_gnome_51_capture` holds the drawn corner
radius to values measured from that run's frames, written into the test, and
`app_grid_cards_are_square_over_the_gnome_51_shadow` does the same for the
card shadow at the picker and grid rests. The
GTK shell's search fades are paired too:
`the_search_fades_match_the_gnome_51_capture` holds the results'
opacity (search shown and cleared) and the app display's (search shown) within
one byte level, `the_search_fades_over_show_apps_match_the_gnome_51_capture`
does the same for both directions from Show Apps (run 52004968303), and
`G-SEARCH-FADE` samples the running shell.
`the_app_grid_slide_matches_the_gnome_51_capture` holds the app display's
slide on Show Apps and back within 2 px, and `G-OV-APPGRID` samples the running
shell ([P-AN-07](../parity/P-AN-07.md)).

## Runa against the GTK shell

Runa, the shell on Rune that will replace the GTK shell ([ADR 0027](../adr/0027-rune-shell.md)),
is in `runa/`. The `runa` workflow (`.github/workflows/runa.yml`)
runs Runa's format check, clippy and tests, then compares its pixels with the
GTK shell's and fails when an element is further off than `runa/parity` allows.
The pairs are in the `runa-parity` artifact for 7 days. No pull request runs it, pushes to
`main` that touch Runa or the crates it shares do. The merge queue runs the
unit tests alone ([runa-tests](ci-lanes.md#runas-unit-tests-in-the-merge-group)). By hand:

```sh
gh workflow run runa.yml --ref main
gh workflow run runa.yml --ref main -f prove_limits=true
```

The second sets every limit to 0 in the runner's checkout. Its step "Compare
with the GTK shell" must fail with lines ending in `0.0% allowed`, which shows
that an exceeded limit fails the run; a run that is red for another reason
shows nothing. An earlier step fails, and the comparison does not run, when a
setting it needs, such as `org.gnome.shell favorite-apps`, is not installed.
`-f ref=<branch or commit>` tests something else than `main`.

## Rounded background blur parity

The `blur-parity` lane runs `scripts/tuna-blur-parity --candidate DIR`
on the `arch-package` build: one Fedora 45 container
([`tests/blur-reference`](../../tests/blur-reference/Containerfile)) runs GNOME
Shell 51 headless and the candidate compositor nested on Xvfb, each at
1920×1200 and at scales 1, 1.25 and 1.5, with the same GTK 4.24 clients
(`blur-client.py`): a maximized window of one-device-pixel black and white
columns, and over it a clear 480×320 window whose box, 16 px inside it,
has `border-radius: 32px` and `backdrop-filter: blur(24px)`. GTK sends
that box as its `ext_background_effect_surface_v1` region: cairo's
one-bit fill of the rounded rectangle, a rectangle per corner row. The
gtk-shell lane cannot run this: Ubuntu 24.04's GTK 4.14 sends no region.

GNOME's frames come from a screen cast of its monitor
(`cast-shot.py`, Mutter's `RecordMonitor` through PipeWire), which reads
the monitor's own framebuffer; `Shell.Screenshot` paints the stage again
offscreen and is kept beside them as `gnome-<scale>-screenshot.png`.
Tuna Desktop's are the Xvfb frame; its pointer sprite stays at the
output's centre (no input reaches the nested window), so both captures
skip a 40-logical-pixel box there. `scripts/lib/tuna-blur-parity.py`
then writes `assertions.txt` and `report.json`, a pixel being unblurred
when it and a neighbour show the stripes:

- G-BACKGROUND-BLUR-ROUNDED-REGION: the region GTK sent (the frost
  client's `WAYLAND_DEBUG` log) is the rounded box rebuilt with cairo, and
  the compositor committed exactly it (the state file's `blur_region`).
- G-BACKGROUND-BLUR-ROUNDED: every device pixel whose centre lies in the
  region is blurred and none outside it, corner cut-outs included. Mutter
  paints each region rectangle as a quad at its exact fractional position,
  so a half-pixel edge (every odd logical pixel at 150%) starts at the
  pixel whose centre it touches.
- G-BACKGROUND-BLUR-ROUNDED-GNOME: GNOME 51 blurs the same pixels for the
  same client, and at scale 1 to the same grey and grain (mean and
  standard deviation within 1). At 125% and 150% GNOME 51.1 fills those
  pixels from the wrong part of the frame (a gradient instead of the
  stripes' grey, in the cast and the screenshot alike); the report records
  it and the gate compares only the pixels.

Each gate has `-125` and `-15` variants for the fractional scales.

### Background-effect lifetime

The same lane runs `scripts/tuna-background-effect-proof` against real
candidate compositor output pixels at scale 1, checking the effect before
commit, while its object lives and after destruction. The baseline capture
repeats, for up to about 15 seconds, until the window-open animation has
settled: the window is found unscaled and two consecutive captures hold the
same pixels inside it. The harness first parks the pointer in the
bottom-right corner: its sprite starts over the window, and the top-left hot
corner would open the overview, which scales the window. The capture is
blocking: one that fails, is unsupported or lacks a lifetime assertion fails
blur-parity. Run the complete gate locally with `scripts/tuna-blur-parity
--candidate cand --out blur-artifacts` (requires podman); the captures and
`result.json` are in `blur-artifacts/background-effect/`, and
`background-effect-status.txt` in the blur-parity artifact holds the outcome
(`exit_code`) and its `reason`, which a failed run also prints as its last
line. `assertions.txt` records `G-BACKGROUND-EFFECT-LIFETIME` as pass or
fail.

The same lane then proves Tuna's opt-in shell blur
(`org.tuna.shell.blur`, [settings map](../settings-map.md#tuna-desktop-shell-settings)):
`tests/blur-reference/run-shell.sh` runs the candidate compositor with
its own GTK shell (the frost runs above start none, `no-shell.sh`) at
1920×1200, scale 1, over a wallpaper of one-pixel black and white
columns, changes the key live through dconf, and
`scripts/lib/tuna-shell-blur.py` appends to `assertions.txt`
(`shell-report.json`, `shell-<step>.png` for off, off-overview, on,
overview, near, on-again, parts, parts-menu, dialog, dialog-off,
screenshot, screenshot-off, resize, resize-off, osk, osk-off, osk-disabled, off-again, lock,
lock-pipeline and lock-off):

- G-SHELL-BLUR-OFF: with the key unset, GNOME 51's default, no shell
  surface commits a blur region with the overview open or closed, the
  shell's `WAYLAND_DEBUG` requests hold no `set_blur_region`, and the bar
  is opaque black.
- G-SHELL-BLUR-PANEL: enabled live, the bar commits its whole box as its
  region and the stripes behind its glyph-free columns are blurred (mean
  neighbour step under 16, against 255 in the wallpaper) and tinted.
- G-SHELL-BLUR-DASH: in the overview the bar commits nothing (GNOME's
  see-through bar). The dash commits nothing while Blur my Shell's component
  style tints it over the blurred backdrop, and its rounded background box
  with `override-overview-component-style false`.
- G-SHELL-BLUR-NEAR: a maximized window turns the bar opaque (no region),
  and the blur returns once the window is gone (`WindowNearPanel`).
- G-SHELL-BLUR-LIVE: disabled live, the region goes and the bar is opaque.
- G-SHELL-BLUR-MENU: the date menu popup (a bar layer popup in the snapshot) commits a blur region over smoothed stripes and keeps 4.5:1 for white text.
- G-SHELL-BLUR-BANNER: a notification makes the banners layer commit a blur region (stripes smoothed against the unblurred capture, 4.5:1); `popup blur-notifications false` removes it.
- G-SHELL-BLUR-PART-STYLES: the panel's red pipeline and its date-menu popup's distinct green pipeline render as different colours through the shell's own tints (72% black, 80% `#36363a`), set live on an idle session; `scripts/lib/tuna-shell-blur-tests.py` holds the gate's colours to `blur.rs`.
- G-SHELL-BLUR-DIALOG: Alt+F2 opens the run dialog, whose full-screen
  layer commits a blur region covering all of it; the stripes beside the
  card, dimmed by the vignette, step by under an eighth of what they do
  with `popup blur-behind-dialogs false`, and the card keeps 4.5:1 for
  white text. The switch leaves the dialog showing with only its card's
  region (`blur-dialogs` is still on). Its judge is unit-tested by
  `scripts/lib/tuna-shell-blur-tests.py`.
- G-SHELL-BLUR-SCREENSHOT: Print opens the screenshot UI, which paints the
  frozen screen in its own window, so GTK blurs it there and the gate
  reads pixels alone (a `blur_region` is only recorded). In frame
  `screenshot` the stripes in the panel's side padding, which holds no
  glyph, are smooth (mean step under 16) and lighter than the opaque
  panel, with 4.5:1 for white text, while the stripes beside the panel
  stay sharp (over 64: the selection's shade halves them). In
  `screenshot-off`, reopened with `popup blur-screenshot false`, the
  panel is flat and opaque. Its judge is unit-tested by
  `scripts/lib/tuna-shell-blur-tests.py`.
- G-SHELL-BLUR-RESIZE: Alt+F8 and the pointer resize a striped X11 window
  with 10×20 resize increments (`tests/blur-reference/x11-grid-client.py`, on
  XWayland) from 80 by 20 to 100 by 25; `tuna-resize-popup` shows in the
  middle of it (`resize_popup` in the state snapshot holds the count) and
  commits a blur region. The window's stripes in the popup's side padding
  (GNOME's 12px), which holds no glyph, are smooth (mean step under 16) with
  4.5:1 for white text, those beside it sharp (over 128). `popup
  blur-resize-popups false` removes the region and leaves the popup showing,
  flat and opaque. Its judge is unit-tested by
  `scripts/lib/tuna-shell-blur-tests.py`.
- G-SHELL-BLUR-SWITCHER: with `switch-windows` bound to Control+Tab (GNOME
  binds it to no key) and Control held over a maximized striped window,
  `tuna-shell-switcher` commits a blur region and
  `tuna-shell-switcher-icons` none. The stripes in the list's side padding
  are smooth (mean step under 16) with 4.5:1 for white text, those beside
  it sharp (over 128). `popup blur-switchers false` removes the region and
  leaves the list showing, flat and opaque. Its judge is unit-tested by
  `scripts/lib/tuna-shell-blur-tests.py`.
- G-SHELL-BLUR-STATIC: with `panel-opaque-near-windows` false and the root
  `sigma` at 30, a maximized all-white window
  (`tests/blur-reference/blur-client.py solid`) under the bar. With `panel
  static-blur` false the live blur reaches into the window and the bar's
  lowest rows get at least 8 of 255 lighter than without it; with the
  default they stay within 2. The stripes behind the bar are smooth in every
  capture (mean step under 16), and each layer's `blur_source` in the state
  snapshot says `live` or `static`. Its judge is unit-tested by
  `scripts/lib/tuna-shell-blur-tests.py`, equal captures failing. The lane's
  other captures of the bar wait for its default, static blur, but
  G-SHELL-BLUR-PART-STYLES', which is live for its colour effect.
- G-SHELL-BLUR-POWER-SAVER: with the blur on, a stand-in power-profiles-daemon
  (`scripts/lib/tuna-service-stubs.py`, on a private system bus) switches
  to `power-saver`: no layer keeps a blur region and the bar is opaque
  black. `blur-my-shell power-saver false` brings the bar's whole region
  back in that profile, the stripes behind it smooth (mean step under 16);
  with the key reset the region goes, and the `balanced` profile brings it
  back. Its judge is unit-tested by `scripts/lib/tuna-shell-blur-tests.py`.
- G-SHELL-BLUR-OSK: with `screen-keyboard-enabled` on, a tap into a GTK
  entry (`GTK_DEBUG=touch-ui`: GTK 4.24 does not ask for the keyboard on a
  mouse click) opens `tuna-osk`, whose layer commits a blur region; the stripes
  behind its keyless side margins are blurred (mean step under 16; the tint
  alone leaves 51) with 4.5:1 for white text. `popup blur-keyboard false`,
  and then disabling the whole blur live, each remove the region and leave
  the keyboard showing, opaque. Its judge is
  unit-tested by `scripts/lib/tuna-shell-blur-tests.py`.
- G-SHELL-BLUR-LOCK, last, as nothing unlocks: with the blur on and no
  pipelines Super+L shows GNOME's lock background (`lock_blur` null in the
  state snapshot, the stripes blurred at 0.65 of the wallpaper's mean); a
  lockscreen pipeline of brightness 0.3 set while locked draws it at 0.3,
  still smooth; `lockscreen blur false` brings GNOME's back. It reads the
  side margins, clear of the clock, once pointer motion has lit off the
  manual lock's fade to black. Its judge is unit-tested by
  `scripts/lib/tuna-shell-blur-tests.py`.

Run it all locally on a build with `mkdir -p
cand/usr/bin cand/usr/share/glib-2.0/schemas && cp
target/debug/tuna-compositor target/debug/tuna-shell-gtk cand/usr/bin/ &&
cp share/glib-2.0/schemas/org.tuna.shell.gschema.xml
cand/usr/share/glib-2.0/schemas/ && scripts/tuna-blur-parity --candidate
cand`.

## Animation clock and motion policy

Compositor animations (the overview transition, the scroll-strip springs and
the tile preview) read time from one animation clock
(`crates/compositor/src/animation_clock.rs`). Two environment variables
make their timing reproducible on slow CI renderers such as llvmpipe:

| Variable | Read by | Effect |
|---|---|---|
| `TUNA_ANIMATION_CLOCK` | compositor, only when `TUNA_COMPOSITOR_STATE` is also set | Absolute path of a clock file. While the file is absent, animations run on real time. When it first holds a whole number of milliseconds `N`, animation time freezes at that moment plus `N`. Rewriting it with `M` moves time to that moment plus `M`. Removing it resumes real time. Time never runs backwards across these switches. |
| `GNOME_SHELL_SLOWDOWN_FACTOR` | shell (sent to the compositor in `InputSettings`) | GNOME Shell's own slow-down factor: a positive number multiplies every animation duration, as GNOME's `adjustAnimationTime` does. Anything else keeps 1. Read at shell start. |

Write the clock file atomically (write a temporary file, then `mv`), as
`anim_clock` in `scripts/tuna-gtk-shell-proof` does. The compositor state
file reports `animation_clock_manual` and, while the clock is frozen, `animation_clock_ms`, plus the
effective `motion_policy` (`full`, `fade-only` or `off`),
`animation_slowdown` and `animations_enabled` (GNOME's
`enable-animations`, which Reduced Motion leaves on). For example, the
overview transition takes 250 ms each way, so after Super:

```sh
echo 0 > clock.tmp && mv clock.tmp "$TUNA_ANIMATION_CLOCK"    # freeze
xdotool key Super_L                                            # progress 0
echo 125 > clock.tmp && mv clock.tmp "$TUNA_ANIMATION_CLOCK"  # progress 0.5
rm "$TUNA_ANIMATION_CLOCK"                                    # real time again
```

Proof `G-ANIMATION-CLOCK` samples the overview this way at 125 and 250 ms
in both directions. `G-ANIMATIONS-OFF` and `G-INTROSPECT-MOTION` check the
live motion policy: animations off snaps everything, Reduced Motion
(fade-only) snaps overview and strip motion but keeps the idle-shield fade.
`scripts/tuna-motion-pairing-proof` compares every window effect with the
GNOME 51 capture at its fixed delays (`MP-*`). With `--slowdown 2` it runs the
session at that factor and expects the same values at twice each delay
(`MP-SLOWDOWN`).
A held touchpad swipe is not an animation. As in GNOME 51 (overview.js:359-380,
animationUtils.js:23-33), the overview follows the fingers under every
policy, across the desktop, the window picker and the app grid, and so do
the overview's workspaces under a sideways swipe. The release eases under
full motion and Reduced Motion, with the slow-down factor applied, and
lands at once with animations off (`G-SWIPE-REDUCED-MOTION`,
`G-SWIPE-APPGRID`, `G-SWIPE-OVERVIEW-SCROLL`, `D-TOUCHPAD-SWIPE`).

The GTK shell reads the same clock file (`crates/shell-gtk/src/anim_clock.rs`)
for the animations proofs sample from its side. With `TUNA_TRANSIENT_TRACE`
set, the workspace switcher popup and the Activities dots log each fade,
swipe phase and changed frame (`tuna-shell-gtk: ws-popup ...`,
`tuna-shell-gtk: ws-dots ...`, one write per line), and
`scripts/lib/ws-anim-proof.py` recomputes GNOME 51's values from
`workspaceSwitcherPopup.js` and `panel.js` to check them. The popup's
600 ms hold is measured on this clock too, so a frozen clock holds it.
Gates `G-WS-POPUP-CLOCK`, `G-WS-DOTS-CLOCK`, `G-WS-DOTS-SWIPE` and their
`-POLICY` variants sample them; the swipe gates check the dots against the
release time the compositor records for the strip.

`G-WORKSPACE-SLIDE-GNOME51` steps the same clock through a Super+Page_Down and
compares the strip's progress with a gnome-shell 51.2 capture
(`tests/gnome-reference/workspace-motion-reference.json`) at 31, 62, 125 and
188 ms, within 0.001, and requires the slide to be settled at 250 ms.
`cargo:a_key_switch_matches_the_gnome_51_capture` also compares the drawn
offset, within 2 px. Both pair positions and timing, not pixels, and not the
popup's fade: the capture's popup is opaque at every sample. The
`gnome-motion-reference` workflow records the capture and
`scripts/tuna-workspace-motion-reference` distils it. `G-SWIPE-GNOME51`, described
below, pairs the finger-following swipe's holds, release target and release time.
`cargo:a_swipe_matches_the_gnome_51_capture` also checks the strip's positions
part way through a release, within 0.005 of a workspace, against the measured
key-switch curve applied to the captured release target and time. GNOME's
release itself was not sampled part way;
`tests/gnome-reference/workspace-swipe.js` can record it as optional
confirmation.

The workspace popup's 100 ms fade starts at the display/fade request, not
the first GTK tick. A delayed first frame therefore samples the fade's
elapsed time rather than restarting it while the independent 600 ms hide
timer is already running (GNOME 51 `workspaceSwitcherPopup.js:93-121`).
`cargo:a_late_first_frame_samples_the_requested_fade_not_a_new_one` covers
that boundary, slow-down scaling, animations off and fade-out.
`G-WS-POPUP` keeps its original 300 ms capture delay and RGB thresholds;
a partially faded pill is not accepted as an opaque one.

The shell's Alt+Tab fades read the same clock (`crates/shell-gtk/src/anim_clock.rs`),
and the compositor state lists `switcher_thumbnail_alphas`, the opacity each
switcher window image is drawn at. `G-SWITCHER-FADE` freezes the clock and
samples them at 0, 50 and 100 ms of the thumbnails' fade in and 50 ms into
the fade out (Alt+Escape, which cancels without moving focus), where GNOME's
ease-out quad gives 0, 191/255 and 1, then 64/255. The grid-cancel comparison
slice skips the sampling: its old binaries predate the published alphas.

`scripts/tuna-startup-animation-proof` (`scripts/lib/startup_anim_proof.py`)
launches `tuna-compositor --startup-overview` with `TUNA_ANIMATION_CLOCK`
frozen from startup and `TUNA_GRID_TRACE=1`, verifying GNOME 51's
`runStartupAnimation` (`crates/shell-gtk/src/startup_animation.rs`,
`crates/shell-gtk/src/overview.rs`) by layer geometry and `scrot` pixels at 0,
250, 500, 750 and 1000 ms (`G-STARTUP-ANIM-CLOCK`), one-shot behaviour across
reopen and desktop-first sessions (`G-STARTUP-ANIM-ONESHOT`), and Reduced
Motion, animations off, `GNOME_SHELL_SLOWDOWN_FACTOR=2` and Dash to Dock
(`G-STARTUP-ANIM-POLICY`).

The native grid cancellation proof admits its held drag only after the
neighboring-page preview is showing **and** the normal page arrows have
disappeared. GTK creates the preview before its arrow fade finishes, so
preview presence alone is not a settled first-page tree. This transition
uses the existing 10-second preview budget; the owner-bound geometry,
neutral pointer, unchanged page contents and pre-release cancellation
checks remain mandatory. A gap chosen before the drag is provisional:
the proof selects again from the live preview allocation, moves the held
pointer there within the same budget, then validates a fresh tree. This
also covers old comparison binaries whose preview occupies more than
the nominal edge width; no guessed hint clipping is accepted.

The edge-tiling-off restore gesture waits for the native move owner,
`interactive_move_window`, and delivery of its seed motion before sending
the restore motions. This excludes a stale grab from the preceding drag.
GTK must request the move while the pointer button is held; physical
pointer delivery alone does not establish the client round trip. The
admission snapshot is retained, and the final target is derived from its
pointer and window geometry. Admission, final pointer delivery, button
release and work-area restoration share the original 20-second restore
budget. The owner observation is null while locked.

## Frame cost

The compositor state (`TUNA_COMPOSITOR_STATE`) carries `frame_cost`, one
entry per output describing its last drawn frame: `rendered` and `culled`
element counts, `damage_rects` and `damage_area` against `output_area`,
the box around the damage (`damage_bounds`, `[x, y, w, h]`),
and the window ids the frame shows (`drawn_windows`) or wholly hides
behind opaque surfaces (`culled_windows`). Both cover the whole output, so
a frame that repaints only the panel or the cursor still lists the windows
it leaves on screen as drawn. `throttled_windows` lists the windows
whose frame callbacks run at the hidden rate (about 1 Hz): off the scene
or wholly culled, unless the overview, the switcher or a cast shows them;
every window while locked. After 3 s hidden a window is suspended
(`suspended_windows`, the xdg_toplevel `suspended` state) and a client
told so gets no frame callbacks until it shows again.
Proof `G-OCCLUSION-CULL` fullscreens an opaque window over another and
requires the lower one to be culled and throttled, then drawn at full
rate again once the upper window's translucent shadow returns.
Proof `G-CLOCK-DAMAGE` (#1154) turns on clock-show-seconds and requires
a frame whose damage lies inside the panel bar and covers under 2% of the
output: the clock's rectangle. Before #1154 the nested output's buffer
age read as 0 after every client commit, so each one repainted the whole
output.

## Release screenshots

The `docs-shots` job runs `scripts/tuna-docs-shots collect` over the
`journey` artifacts and the `desktop-proofs` app content and scroll-mode
strip shots, and uploads the curated frames as the `docs-shots` artifact.
Nothing in the repository is refreshed from it. The docs show the GTK
shell through the [walkthrough](../walkthrough.md), which the GTK shell proof
captures.
