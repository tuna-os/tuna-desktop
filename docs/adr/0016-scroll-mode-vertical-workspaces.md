# ADR 0016: Scroll mode stacks workspaces vertically

- Status: Decision items 4 and 5 (the Page_Down/Up binds) accepted and
  implemented (#2003). The vertical slide (slice 1) and the 300-unit swipe
  (slice 2) are accepted and implemented (#1669), ruled by hive-lite's
  decider under the maintainer's delegation, and revisable. Per-output
  strips (#1669) follow [ADR 0019](0019-scroll-mode-output-model.md),
  accepted the same way; its slices are implemented
- Superseded in part (2026-12-28): no sideways touchpad swipe switches
  workspaces in scroll mode while `touchpad-swipe` is `niri`; one that does
  not scroll the strip moves nothing. This replaces what the Context,
  decision item 3, the swipe table and the last-but-one alternative below
  say of those touchpad swipes. [Touchpad swipes](../niri-parity.md#touchpad-swipes)
  has the current behaviour
- Date: 2026-12-21
- Owner: project
- Related: [scroll mode and niri](../niri-parity.md), ledger rows
  [P-WM-07](../parity/P-WM-07.md) and
  [P-WM-17](../parity/P-WM-17.md), #1648 (touchpad
  swipes), #2028 (`strip-swipe-fingers`), #1652 (Super+wheel), #2183
  (per-workspace view offsets)

## Context

Scroll mode takes niri 26.04 as its reference. In niri each output has its
own workspaces, stacked vertically. Tuna Desktop's scroll mode already
switches workspaces with vertical input: a three-finger up or down swipe
and Super+wheel down or up. When this was decided, the slide it drew was
still GNOME's:

- `crates/compositor/src/workspace_slide.rs` placed workspaces side by
  side, one output width plus 100px apart, so a vertical swipe moved the
  screen sideways.
- A workspace takes 400 touchpad units of travel, GNOME's
  `TOUCHPAD_BASE_WIDTH`. niri's `WORKSPACE_GESTURE_MOVEMENT` is 300
  ([`src/layout/monitor.rs`](https://github.com/YaLTeR/niri/blob/v26.04/src/layout/monitor.rs)).
- When this was written, Super+Shift+Page_Down/Up moved only the focused
  window, as GNOME does. niri binds that chord to `move-workspace-down/up`, and
  Super+Ctrl+Page_Down/Up to `move-column-to-workspace-down/up`
  ([`resources/default-config.kdl`](https://github.com/YaLTeR/niri/blob/v26.04/resources/default-config.kdl)).
  Scroll mode now has both (#2003), the second over GNOME's sideways slide.

Some sideways swipes switch workspaces in scroll mode too, where niri has no
such gesture. On a touchpad, `ScrollModeSwipe::of`
(`crates/compositor/src/touchpad_swipe.rs`) leaves GNOME's workspace swipe
every sideways swipe of three or more fingers that does not scroll the
strip: four fingers by default, three with `strip-swipe-fingers` at `four`,
and both with `disabled`. On a touchscreen, GNOME's three-finger sideways
swipe switches workspaces whatever those settings say.

Each workspace already keeps its own strip offset (#2183), which any
arrangement needs.

## Options

**A. Keep GNOME's horizontal slide in scroll mode.** There is one
arrangement to draw and test. But the strip itself scrolls sideways, so a
sideways slide looks like a jump along the strip, and a vertical swipe never
moves the screen with the fingers.

**B. Use niri's layout in scroll mode.** Workspaces are stacked vertically,
with a vertical slide, a 300-unit vertical swipe and niri's two pairs of
Page_Down/Up binds. The strip's own swipe, arrows and wheel are then
sideways, and the default workspace swipe, keys and wheel vertical. GNOME's
sideways workspace swipes above are the exception: they keep a sideways
slide, so the screen still follows the fingers. The cost is a second slide
axis, that exception, and a chord that changes meaning with the layout
mode.

## Decision

Choose **B, in scroll mode only**, that is, while
`org.tuna.shell.wm layout-mode` is `scrolling`. The other two layouts,
`windowed` and the experimental `mosaic`, keep GNOME's horizontal slide,
400-unit swipe and key bindings unchanged.

In scroll mode:

1. The next workspace is below and the previous one above. Every switch
   except a sideways swipe (item 3) slides each participating output
   vertically by its own height plus a gap. The gap is niri's, a tenth of
   the output's height. Duration, easing, reduced motion and edge feedback
   stay as in `workspace_slide.rs`. Right-to-left text does not mirror a
   vertical slide.
2. A vertical three-finger touchpad swipe moves one workspace per 300
   touchpad units, and the release projection uses the same distance.
3. A sideways swipe that switches workspaces, on a touchpad or a
   touchscreen, stays GNOME's: a sideways slide that follows the fingers,
   one output width plus 100px and 400 units per workspace, mirrored under
   right-to-left text. A touchscreen's travel is scaled to those units, as
   now, so the screen moves with the fingers one to one.
4. Super+Ctrl+Page_Down/Up moves the focused column, with all its windows,
   to the workspace below or above, and focus follows it. (Accepted and
   implemented, #2003.)
5. Super+Shift+Page_Down/Up swaps the active workspace with the one below
   or above. The moved workspace stays active and on screen, so nothing
   slides. Workspace names (`workspace-names`) stay with their index.
   (Accepted and implemented, #2003.)

A motion keeps its axis until it settles. A key press during a sideways
swipe, or during its release, finishes sideways from where the view is
drawn. A swipe along the other axis first settles the running slide at
once, as opening the overview does, then starts on its own axis.

### At the ends of the list

A move that cannot last does nothing, rather than happening and then being
undone when `reconcile_dynamic_workspaces` removes an empty workspace and
renumbers the rest:

- **First workspace.** Moving a column or the workspace up does nothing. It
  does not insert a workspace before the first, as GNOME's window move does.
- **Dynamic workspaces.** GNOME's trailing empty workspace keeps its place:
  no swap involves it. Moving the last occupied workspace down, or the
  trailing empty one up, therefore does nothing. A column can move down onto
  the trailing workspace, which gains a new empty one after it, unless it is
  all that the last occupied workspace holds: that move does nothing either.
  "Occupied" is as `reconcile_dynamic_workspaces` counts it, so a workspace
  where an application is starting is occupied, and a window shown on all
  workspaces occupies none.
- **Fixed workspace count.** Every workspace is a real place, empty or not,
  and none is removed. Swaps and column moves work between any two
  neighbours. Moving down from the last workspace does nothing.

### What this affects

- **Overview.** Its workspace cards and thumbnails stand in a column in
  scroll mode (#2004); this ADR first proposed keeping GNOME's row. The app
  grid's cards stay in a row. A vertical swipe with
  `workspace-swipe-fingers` fingers moves the window picker's column, 300
  units a workspace; sideways swipes there still switch workspaces at 400
  units. Opening it already settles a running
  slide, so the two are never drawn together.
- **Workspace popup.** Super+Page_Down/Up keeps GNOME's popup, with its dots
  in a column in scroll mode, the first workspace on top (#2004); this ADR
  first proposed keeping the row. In Runa the column stands in the middle of
  the monitor's right edge (left in a right-to-left locale), the side of the
  overview's thumbnails (#3992); the GTK shell keeps it at the bottom centre.
  The new binds show it too, since both change the active workspace's position. As with Super+Page_Down/Up at an
  end, it also appears when the move does nothing.
- **`org.tuna.shell.strip touchpad-swipe`** (#1648) and
  **`strip-swipe-fingers`** (#2028). Neither changes meaning. Together they
  decide what a touchpad swipe does in scroll mode, outside the overview:

  (Superseded for sideways swipes under `niri`; see the status above.)

  | `touchpad-swipe` | `strip-swipe-fingers` | Scrolls the strip | Switches workspaces, sideways slide, 400 units | Switches workspaces, vertical slide, 300 units |
  | --- | --- | --- | --- | --- |
  | `niri` (default) | `three` (default) | three fingers sideways | four or more sideways | three up or down |
  | `niri` | `four` | four sideways | three, or five or more, sideways | three up or down |
  | `niri` | `disabled` | none | three or more sideways | three up or down |
  | `gnome` | no effect | none | three or more sideways | none (up and down is the overview) |

  The vertical column assumes `workspace-swipe-fingers` (#2028) at its
  default, `three`.

  Key and wheel switches slide vertically in every row.
- **Touchscreen.** Its three-finger gestures stay GNOME's: sideways switches
  workspaces with a sideways slide, up and down moves the overview.
- **Super+wheel** (#1652). Binds and the 150 ms cooldown do not change.
  Super+wheel down already means the next workspace, and now the slide
  agrees with it.
- **Per-workspace offsets** (#2183). An offset belongs to its workspace, so
  moving a workspace must carry its offset along (`remap_strip_offsets`),
  with the other per-workspace state that `reconcile_dynamic_workspaces`
  remaps. Moving a column leaves the source workspace's offset in place,
  subject to the usual clamp, and scrolls the target's view only as far as
  showing the column requires.
- **GNOME's window-move keys.** Super+Shift+Page_Down/Up no longer moves a
  single window in scroll mode. GNOME's other default accelerators for that
  action take its place. Ctrl+Shift+Alt+Left/Right and Super+Shift with the
  keypad's Page keys already worked there. Super+Shift+Alt+Left/Right and
  Super+Alt+Left/Right, which switches workspace, did not: they were among
  scroll mode's own arrow chords. Its defaults no longer include Left or
  Right with Alt, so both reach the shell.

### Per-output strips stay separate

All outputs share one workspace list. [ADR 0019](0019-scroll-mode-output-model.md) is the output
model: it keeps the shared list and gives each output its own strip. It
does not give each output its own workspaces, as niri does. GNOME's
`workspaces-only-on-primary` still decides which outputs slide.

## Alternatives

- **Also stack the `windowed` and `mosaic` layouts vertically.** Rejected:
  GNOME 51 is the reference for `windowed`. `mosaic` changes how windows
  share a workspace, not how workspaces are arranged, and has no strip for a
  sideways slide to be confused with.
- **Add a setting for the slide's axis.** Rejected: `layout-mode`
  already selects it, and a setting would double the combinations to test.
- **Slide vertically for sideways workspace swipes.** Rejected: the screen
  would move across the fingers, the mismatch that rules out option A.
- **Stop sideways swipes from switching workspaces in scroll mode.**
  Rejected: niri has no such gesture, but #2028 documents it, `gnome`
  exists to keep it, and on a touchscreen it is the only workspace swipe.
- **Wait for per-output strips.** Rejected: the slide, swipe and binds work
  on the shared workspace list and do not depend on the output model.

## Consequences

- `workspace_slide.rs` keeps an axis for each motion, chosen by the input
  that starts it and not by the layout mode alone. Drawing and the state
  snapshot use it: a placement is an offset on both axes.
- With the GTK shell running, Super+Shift+Page_Down/Up is one of the
  accelerators the shell grabs, and the compositor's built-in handler
  stands aside. The scroll-mode chord must win over that grab, and the
  shell's window move must not run as well.
- The shortcuts overlay (`crates/shell-common/src/shortcuts_overlay.rs`) and
  these documents change with the binds: the key table in
  `docs/niri-parity.md`; the Super+PgUp/PgDn row of `docs/keymap.md`, and
  its "Drag a preview to another workspace" row, whose keyboard alternative
  becomes Super+Shift+Alt+Left/Right in scroll mode; and the
  `move-to-workspace-left/right` rows of `docs/keybinding-parity.md`.
- The swipe descriptions in `docs/niri-parity.md` and the `touchpad-swipe`
  and `strip-swipe-fingers` rows of `docs/settings-map.md` change with the
  slide and the swipe distance.
- The decision is reversible. No setting or saved state depends on it, and
  going back to A restores the horizontal axis, the 400-unit distance and
  GNOME's chord.

## Implementation slices

In order, one pull request each, tracked in #1669. All five are implemented,
slice 5 through ADR 0019's slices. Test and assertion names are proposals.
Each slice cites its own in row P-WM-17 when it lands.

1. **Vertical slide drawing.** Implemented.
   - Acceptance test: a `workspace_slide.rs` unit test finds the next
     workspace below, one output height plus the gap away, with no
     horizontal offset in scroll mode, and GNOME's horizontal placement
     unchanged in `windowed` and `mosaic`. In scroll mode a sideways swipe
     keeps the horizontal placement, a key press during it finishes on that
     axis, and a vertical swipe during its release starts settled on the
     vertical one. Right-to-left mirrors only the horizontal placement.
   - Lane: `gtk-shell`, `G-SCROLL-VERTICAL-SLIDE`. A switch frozen
     mid-flight in scroll mode reports and draws a vertical offset; the
     same switch in `windowed` and in `mosaic` is horizontal.
2. **300-unit swipe.** Implemented.
   - Acceptance test: 150 units of vertical travel hold the slide halfway
     between two workspaces with `touchpad-swipe` at `niri`. Halfway takes
     200 sideways units, with a horizontal offset and no vertical one, for
     each sideways workspace swipe: under `niri`, four fingers by default,
     three with `strip-swipe-fingers` at `four`, and three and four with
     `disabled`; three under `gnome`; three in `windowed` and `mosaic`. A
     touchscreen swipe in scroll mode of half the output width plus gap does
     the same.
   - Lane: `gtk-shell`. `G-SCROLL-SWIPE` asserts the vertical axis and
     distance. `G-SCROLL-SWIPE-FINGERS`, which already feeds the sideways
     swipes for `four` and `disabled`, asserts their axis and distance and
     gains the default's four-finger swipe.
3. **Super+Ctrl+Page_Down/Up moves the focused column.**
   - Acceptance test: in `crates/compositor/tests/windows.rs`, a column of
     two windows changes workspace with its order, width and heights
     intact, focus follows, and the source workspace's offset is kept.
     Nothing changes when the column moves up from the first workspace, down
     from the last of a fixed count, or down from the last occupied dynamic
     workspace when it is alone there; with another column beside it, it
     moves. `windowed` and `mosaic` do not consume the chord.
   - Lane: `gtk-shell`, `G-SCROLL-COLUMN-TO-WORKSPACE`, with the shell's
     accelerators grabbed.
4. **Super+Shift+Page_Down/Up moves the workspace.** Done (#2003), before
   slices 1 and 2, since nothing slides. Its proof is part of
   `G-SCROLL-WORKSPACES` rather than an assertion of its own, and
   row P-WM-07 cites it.
   - Acceptance test: in `crates/compositor/tests/windows.rs`, two occupied
     workspaces with different offsets swap places, each keeping its
     windows and offset, and the moved one stays active. After the next
     `reconcile_dynamic_workspaces`, nothing has changed when the first
     workspace moves up, the last occupied one moves down, or the trailing
     empty one moves up. With a fixed count, the last occupied workspace
     swaps with an empty one below it and stays there, and moving down from
     the last workspace does nothing. `windowed` and `mosaic` still move
     only the focused window.
   - The same test file checks that Super+Alt+Left/Right and
     Super+Shift+Alt+Left/Right reach the shell's grab in scroll mode.
   - Lane: `gtk-shell`, `G-SCROLL-MOVE-WORKSPACE`, with the shell's
     accelerators grabbed, checking that the shell does not also move the
     window, and that Super+Shift+Alt+Right moves the window alone.
5. **Per-output strips.** Carried out through
   [ADR 0019's slices](0019-scroll-mode-output-model.md#implementation-slices),
   which narrow the test below: switching workspace on one output leaves the
   other alone only while `workspaces-only-on-primary` is on, and an unplug
   moves columns, not workspaces, to the primary.
   - Acceptance test: in `crates/compositor/tests/windows.rs`, two outputs
     hold separate strips and offsets, scrolling or switching workspace on
     one leaves the other alone, and unplugging an output moves its
     workspaces to the primary without losing columns.
   - Lane: `hotplug`, `H-SCROLL-OUTPUTS`, which has several outputs on vkms
     and already runs for changes to `windows.rs`.

## Evidence

Slice 1, the vertical slide, is implemented:

- Unit tests in `crates/compositor/src/workspace_slide.rs`:
  `a_vertical_switch_stacks_the_next_workspace_below`,
  `right_to_left_mirrors_a_horizontal_switch_without_a_vertical_offset`,
  `a_press_during_a_sideways_swipe_or_its_release_finishes_sideways`,
  `a_vertical_swipe_during_a_sideways_release_settles_it_and_starts_vertical`
  and `a_vertical_slide_stacks_the_wallpapers_with_a_band_between`.
- `scroll_mode_switches_slide_windows_vertically_and_other_layouts_sideways`
  in `crates/compositor/tests/windows.rs`.
- The gtk-shell proof `G-SCROLL-VERTICAL-SLIDE`: the same switch in
  `scrolling`, `windowed` and `mosaic`, sampled half way.

Slice 2, the 300-unit swipe, is implemented:

- Unit tests in `crates/compositor/src/workspace_slide.rs`:
  `a_vertical_swipe_takes_niris_300_units_and_a_sideways_one_gnomes_400`
  and `a_swipes_release_uses_the_distance_of_its_axis`. Where a released
  swipe lands is still GNOME's projection, counted in workspaces; the axis's
  distance sets how far the fingers moved and how long the release takes.
- The gtk-shell proofs `G-SCROLL-SWIPE` (vertical) and
  `G-SCROLL-SWIPE-FINGERS` (sideways).

Items 4 and 5 are covered by the `super_ctrl_page_keys_*`,
`super_shift_page_*` and `reordering_*` tests in
`crates/compositor/tests/windows.rs` and by `G-SCROLL-WORKSPACES`.

Slice 5, per-output strips, is implemented; its tests and proofs are under
[ADR 0019's evidence](0019-scroll-mode-output-model.md).

What the decision started from:

- niri v26.04, read from source: `src/layout/monitor.rs` has
  `WORKSPACE_GESTURE_MOVEMENT` at 300 and `workspace_gap` at a tenth of the
  view's height; `resources/default-config.kdl` has the Page_Down/Up binds.
- GNOME's slide: unit tests in `crates/compositor/src/workspace_slide.rs`,
  among them `each_output_slides_by_its_own_width_plus_spacing` and
  `a_swipe_follows_the_fingers_then_finishes_on_its_velocity`.
- Which swipes switch workspaces:
  `strip_swipe_fingers_pick_the_sideways_swipe_that_scrolls_the_strip` in
  `crates/compositor/src/touchpad_swipe.rs`, and the gtk-shell proofs
  `G-SCROLL-SWIPE` and `G-SCROLL-SWIPE-FINGERS`.
- Per-workspace offsets: `scroll_view_offset_is_restored_per_workspace` in
  `crates/compositor/tests/windows.rs`, reported as
  `G-SCROLL-WORKSPACE-VIEW`.
