# ADR 0019: Scroll mode keeps a strip per output on one shared workspace list

- Status: Accepted (#1669), ruled by hive-lite's decider under the
  maintainer's delegation, and revisable. All eight slices are implemented
- Date: 2026-12-23
- Owner: project
- Related: #1669 (per-output strips), #2005 (monitor chords),
  [ADR 0016](0016-scroll-mode-vertical-workspaces.md) slice 5,
  [scroll mode and niri](../niri-parity.md#multiple-monitors), ledger rows
  [P-WM-07](../parity/P-WM-07.md), [P-WM-17](../parity/P-WM-17.md) and
  [P-SY-02](../parity/P-SY-02.md)

This ADR supplies the output model that ADR 0016 asks for, and carries out
that ADR's slice 5 in slices of its own. All eight are implemented:
views are keyed by output and
workspace, and every output has a strip, clipped to it.

## Context

### The code before slice 1

Everything below is in `crates/compositor/src/windows.rs` unless another
file is named.

- **One work area.** `strip_layout` takes a workspace but no output. It uses
  `strip_work_area`, which is `work_area`, less the struts. `work_area` is
  built from the primary output's size alone, without its position.
- **One view per workspace.** `strip_offsets` is keyed by workspace, and
  `strip_offset` and `set_strip_offset` read and write the active
  workspace's entry. The drawn view (`strip_shown`, `strip_anim`) and the
  swipe (`strip_gesture`) exist once for the whole session.
- **Columns have no output.** `strip_columns_on(workspace)` collects columns
  from `stacking`, whose order is the column order. A column is an id in
  `ManagedWindow::strip_column`; `strip_widths` and `strip_tabbed` are keyed
  by that id, and `strip_height` is on the window.
- **One workspace list.** The model has one list and one active workspace.
  With `workspaces-only-on-primary` on, GNOME's default,
  `on_all_workspaces` makes a window on a secondary output show on every
  workspace. It judges "on a secondary output" by the window's rectangle.
- **Monitor moves are off.** `move_to_monitor` returns false in scroll mode,
  and `set_fullscreen_on` ignores the output a client names there.

Outside scroll mode, windows already follow outputs as in Mutter:
`preferred_output` is the output the user last put a window on, and
`relocate_for_monitors_changed` sends it there when that output is
connected, else leaves it where it is, else sends it to the primary. Mosaic
already keeps one layout per output name on the shared workspace list, and
keeps an unplugged output's order
(`crates/compositor/src/windows/mosaic.rs`, `OutputLayout`).

### Two problems a second strip would inherit

1. **The primary's position is ignored.** `work_area` starts at x = 0. When
   the primary is not at the layout's origin, the strip is laid out over
   whichever output is. `placement_work_area` adds the position for floating
   windows and Mosaic; the strip does not use it.
2. **Columns spill.** A column scrolled past the primary's edge has a
   rectangle on the neighbouring output. It is drawn there and takes the
   pointer there: `slide_output_rect` clips windows only while a workspace
   slide runs, and `window_at` has no clip. `on_all_workspaces` also takes
   it for a secondary-output window, and shows it on every workspace. A
   rectangle therefore cannot say which output a column belongs to.

## Options

**A. One shared workspace list, a strip per (output, workspace).** Each
column belongs to one output. The strip of an output and workspace has its
own columns, order and offset. Switching workspace stays session-wide, as in
GNOME, and `workspaces-only-on-primary` keeps its meaning.

**B. niri's independent workspaces per output.** Each output has its own
list and its own active workspace, and a workspace moves between outputs
whole. In niri v26.04
([`src/layout/mod.rs`](https://github.com/YaLTeR/niri/blob/v26.04/src/layout/mod.rs)),
`remove_output` appends the output's workspaces to the primary's, and
`add_output` takes back those whose `original_output` matches.

| | A. Shared list | B. List per output |
| --- | --- | --- |
| Workspace model | unchanged | list, active workspace, numbering and compaction per output |
| Shell | unchanged | panel dots, popup, overview, workspace names and shortcuts must each name an output |
| `workspaces-only-on-primary` | keeps its meaning | has no meaning in scroll mode |
| Leaving scroll mode | nothing to convert | lists must be merged into GNOME's one list |
| Unplug | columns join the primary's strips | workspaces join the primary's list, strips intact |
| Switch workspace on one secondary output only | not possible | yes |
| Work | the strip code | the strip code, plus everything above |

**C. Keep one strip on the primary.** No work, but the chords in #2005 have
nothing to act on, and a second monitor shows no columns.

## Decision

Choose **A**. It is the smaller step, and B needs all of it anyway: column
ownership, a work area, a view and clipping per output. It is reversible. It
stores nothing on disk and adds no setting, and going back means giving
every column the primary as its owner.

With GNOME's default setting, A already gives the part of niri's behaviour
people notice most: switching workspace on the primary leaves the other
outputs alone. What it does not give is several workspaces on a secondary
output. B can be reconsidered if that is asked for.

This narrows ADR 0016's slice 5, whose acceptance test has switching
workspace on one output leave the other alone. Under A that holds while
`workspaces-only-on-primary` is on. With it off, every output switches
together, as in GNOME. That slice's "moves its workspaces to the primary"
becomes "moves its columns".

### Who owns what

- **A column belongs to one output**, by connector name, stored on its
  windows as `strip_output`. All members of a column share it, as they share
  a workspace. It is never worked out from a rectangle, because a scrolled
  column's rectangle can lie on another output.
- **Its home is `preferred_output`**, as for floating windows. Only the user
  changes the home: by opening the window there, dragging it, using a
  monitor chord, or joining it to a column, whose home it then takes.
  `strip_output` differs from the home only while the home is disconnected.
  A column has one home. Its windows can be moved to different monitors
  or resized across them outside scroll mode, so entering it gives the whole
  column one home: its first window's while that output is disconnected, and
  otherwise the output the column lands on. Tiling a floating window again
  follows the same rule. On leaving scroll mode, every window of a column is
  on the output the column stands on: a floating or restore rectangle on
  another connected output is moved there, and the home does not change.
- **A strip is identified by a key**, `StripKey { output, workspace }`. The
  workspace is `None` for a secondary output while
  `workspaces-only-on-primary` is on: that output has one strip, shown on
  every workspace. Otherwise it is the workspace's number.
- **The strip owns its view:** offset, drawn position and running animation,
  in one map by key. A workspace renumbering remaps every key, those of
  disconnected outputs included (`remap_strip_offsets`).
- **Order, widths, tabs and heights do not move.** They stay keyed by
  column or window, with order in `stacking`. A strip is the columns in
  that order whose key matches.
- **Dialogs** follow their parent's column, so they have its output and its
  home. They keep both on leaving scroll mode, and as a column of their own
  if they lose their parent.

Entering scroll mode puts each window in the strip of the output it is on,
or the primary's if it is on none. Leaving restores each window's floating
rectangle. If its column changed output meanwhile, that rectangle is moved to
the new output first, as `move_to_output` does.

### The focused output

`focused_output` is a stored connector name, because an output with no
window can be focused. It changes when:

- a window gets focus: the output of its column, or of the window itself if
  it has no column;
- a button, touch or stylus presses on an output, on a window or not. On a
  window or its popup, the output is the window's, also where it reaches onto
  another;
- a monitor chord names an output;
- the focused output is disconnected: the output of the window that then has
  focus, else the primary.

Pointer motion alone does not change it, except where `focus-mode` makes
hovering focus a window. Nor does focus handed back without a choice: when a
launcher closes, is unfocused or is minimized, when the overview closes, and
when a window rule sends a new window to another workspace.

Keys and the Super+wheel column binds act on the focused output's strip,
passing over minimized windows. The focus ring, border and selection stay on
the window with the keyboard, wherever the focused output is.
New windows open there too, where GNOME uses the pointer's output. That
choice belongs in `State::new_window_output`, which also picks the scale a
new window is told first. A sideways touchpad swipe acts
on the output under the pointer, as in niri and as GNOME's own swipes do, and
a finger's swipe on the output under the finger; when either settles, it
focuses a column there. Workspace keys, wheel steps and
swipes still act on the one shared list, and `swipe_over_secondary` keeps
its rule. A swipe ends a strip navigation before it picks the output.

### When outputs change

| Change | What happens |
| --- | --- |
| Unplug a secondary | Its columns go to the end of the primary's strip, in their order. Widths, heights, tabs and homes are kept. The primary's offset does not change, unless focus was on a moved column: then the view scrolls just enough to show it. The unplugged output's own views are kept by name. |
| Unplug the primary | The next primary is chosen as now (`State::remove_output`, or the stored configuration), then the same rule applies. |
| Replug | Every column whose home is that output returns, in its current relative order, and the kept offset is restored, clamped. Columns the user re-homed meanwhile stay. |
| Unplug everything | Nothing moves and every key is kept, as `reapply_derived_layouts` already does. The first output back applies the rules above. |
| Primary changes | No column changes output. The dock and other reserved space move, so both strips are laid out again. While `workspaces-only-on-primary` is on, both keys change too: the new primary's view becomes its active workspace's, and the old primary's strip keeps the view it was showing. Both are clamped. |
| Rearrangement | Strips follow their output's position. Offsets are relative to the strip, so they do not change. |
| Scale or mode change | Preset and full widths follow the new logical work area. Widths set in pixels stay as set; `strip_column_pixels` already bounds them. Offsets are clamped. |

This is the target rule in `relocate_for_monitors_changed` (home, else
where it is, else the primary) applied to columns instead of rectangles.
Owners must be updated before `refresh_workspace_affinity` runs, so that
unplugging the primary does not briefly turn its columns into
secondary-output ones and lose their workspaces.

A kept view is dropped once its output is disconnected and no window has its
home there.

A primary that is plugged back in, with `workspaces-only-on-primary` on or
off, takes each returning column on the workspace the column is on at the
time of the replug. Its view keys follow the "Primary changes" row. If it
comes back as a secondary while the setting is on, its one strip takes the
view it kept for the active workspace, and its columns are on every
workspace again.

A window that joins a column, or is dragged to a new place in a strip, takes
its home from there, with `move-leaves-layout` on or off; so does a floating
window dragged into a strip. A column dropped in its own place keeps the home
it had. Floating a window and tiling it again does not change
its home.

### What this affects

- **`workspaces-only-on-primary`.** `on_all_workspaces` asks the column's
  owner, not its rectangle. The rest is Mutter's behaviour, as today: a
  column that becomes a primary column lands on the active workspace. Making
  another output primary therefore gathers the new primary's columns on the
  active workspace, and gathers the old primary's columns, from all
  workspaces, in its single strip. No column is lost, but which workspace
  each was on is. Turning the setting off lands secondary columns on the
  active workspace.
- **Overview.** It stays GNOME's and stays on the primary
  (`overview_base` in `crates/compositor/src/runtime.rs`). It lists windows
  from every output today (`overview_windows`), and that does not change
  here: the window picker shows a secondary output's columns with the active
  workspace. In the thumbnails and neighbouring cards, miniatures are placed
  relative to the primary and clipped to their card, so a secondary column
  does not show there. Overviews on the other outputs are separate work.
  Dropping a preview on a workspace changes the workspace, never the output.
- **Fullscreen.** A fullscreen column covers its owner's output and returns
  to its place there. `fullscreen_area` picks the output by overlap, so for
  columns it must take the owner. `fullscreen_outputs` must likewise count a
  column only on its owner. A client that names an output moves its column
  there first, as `set_fullscreen_on` does outside scroll mode; a window
  sharing a column leaves it and moves alone.
- **Struts and reserved space.** The `strut-*` keys stay one setting and
  inset every output's strip separately. Each output's work area is
  `placement_work_area`: the primary's also keeps clear of a fixed dock, the
  others only of the top bar's height, as for floating windows and Mosaic.
- **Clipping.** A column, with its shadow, focus mark, tab indicator and
  dialogs, is drawn and takes input only on its owner's output.
- **Dragging a column's window.** The strip under the pointer shows the
  insert hint and scrolls at its edges. Dropping puts the window there, as a
  new column or into one, and makes that output its home. A gap on an empty
  output gives its first column. Escape, or an output change during the
  drag, cancels it back to its old place (`strip_pointer_valid`). A client's
  xdg-toplevel drag of a column's window does the same, scrolling at the
  edges as other client drags do. A resize stays on its own output.
- **Pointer crossing outputs.** Crossing alone focuses nothing in `click`
  mode. In `sloppy` and `mouse` modes, `focus-follows-mouse-max-scroll` is
  measured against the hovered column's own strip.

### The monitor chords (#2005)

The bindings are decided in
[Multiple monitors](../niri-parity.md#multiple-monitors). "The focused one"
there is `focused_output`, and neighbours come from `monitor_neighbor`.

| Chord | On this model |
| --- | --- |
| Super+Ctrl+arrows | Unchanged: they reorder `stacking` within the focused strip, or a window within its column. They never change output. |
| Super+Shift+arrows, an output on that axis | Set `focused_output` to the neighbour and focus the column last focused in its visible strip. On an empty output no window has focus, and the chord still works from there. No neighbour in that direction: consumed, nothing happens. |
| Super+Shift+arrows, no output on that axis | Today's meaning: move the column, or the window in a shared column. |
| Super+Shift+Ctrl+arrows | Move the focused column to the neighbour's visible strip, right of the column last focused there, as `move_column_to_workspace` places one. Members, order, width, heights and tabs are kept; the home becomes that output and focus follows. No neighbour: consumed, nothing happens. |
| Move a workspace between monitors | Still no chord: outputs share the list, so there is nothing to move. |

A chord first commits a strip navigation in progress, as other Super chords
do. Neither chord moves the pointer.

## Alternatives

- **Derive the owner from the rectangle, as Mosaic does.** Rejected: Mosaic
  keeps its windows inside their output, but strip columns overflow it.
- **Derive the owner from `preferred_output` alone.** Rejected: a column
  whose home is unplugged would jump to each new primary, where Mutter
  leaves a window where it is.
- **Interleave an unplugged output's columns with the primary's.** This is
  what `stacking` order alone would give. Rejected: it changes what is on
  the primary's screen.
- **Do not track an empty focused output.** Rejected: the focus chord could
  not reach an empty monitor, nor open the first window on it.
- **Do B now.** Rejected for its size; see the table above.

## Consequences

- With a second monitor, scroll mode no longer gathers every window in the
  primary's strip. That is a visible change for current users, and it
  arrives in slice 3.
- Every call to `strip_work_area` and every use of `strip_active_columns`
  must say which strip it means. With one output there is only one answer.
- `strip_offset` and `strip_view` in the state snapshot
  (`crates/compositor/src/runtime.rs`) keep describing the focused strip, so
  existing proofs keep working. A new `strips` list describes each strip.
- Two strips can animate at once, so `strip_animating` must cover both.

## Implementation slices

In order, one pull request each. All eight are implemented. Each names
its acceptance test in `crates/compositor/tests/windows.rs` and an assertion
that `scripts/tuna-hotplug-stress` adds to the `hotplug` lane, which already
runs for changes to `windows.rs` (`scripts/ci-select-lanes`). Test and
assertion names are proposals. The storm's clients check that each window is
on its home output, so a scroll-mode step turns the mode on with
Super+Shift+T, checks, and turns it off again. Each slice cites its test and
assertion in ledger row P-WM-17 and updates `docs/niri-parity.md`.

1. **Key views by output; lay the strip out where the primary is.** Every
   column still belongs to the primary. Implemented. The edge preview, which
   also measured from x = 0, follows the primary too.
   - Add `StripKey { output: String, workspace: u32 }` and key
     `strip_offsets` by it. `remap_strip_offsets` changes the workspace and
     keeps the output.
   - `strip_offset` takes no `State`, so keep the primary's name in the
     manager, as `strip_primary`. Refresh it in `set_scroll`,
     `reapply_derived_layouts` and `refresh_workspace_affinity`. When it
     changes, move the entries to the new name, so the view stays with the
     columns. With no output connected, keep the last name.
   - Add `strip_work_area_on(state, output)`: `strip_area` of
     `placement_work_area` for that output's rectangle. Make
     `strip_work_area` call it for the primary. Give the primary's position
     to the strip's other users of `work_area` as well:
     `center_scroll_dialogs`, `strip_pointer_owner`, `strip_pointer_valid`,
     `set_client_dnd_edge`, and the right-hand limit in
     `strip_insert_hint`.
   - Lay a fullscreen column, too, on the primary's rectangle, so that it
     follows a change of primary with the others.
   - Add `strips` to the state snapshot: output, workspace, offset and
     column window ids.
   - Acceptance test: `strip_is_laid_out_on_a_primary_away_from_the_origin`.
     With a second output to the right made primary, the first column starts
     a gap inside that output, its width comes from that output's work area,
     and the offset survives the change. It fails on today's code. The
     existing strip tests pass unedited, which shows that one output behaves
     as before.
   - Lane: `H-SCROLL-ORIGIN`. With B primary to the right of A, the strip
     starts on B.
2. **Clip the strip to its output.**
   - Drawing, `window_at`, `fullscreen_outputs`, `fullscreen_area` and
     `on_all_workspaces` treat a column and its dialogs as on the strip's
     output, whatever their rectangles say.
   - Acceptance test: `strip_columns_stay_off_the_neighbouring_output`. A
     column overflowing the primary takes no input on the output beside it
     and does not become an all-workspaces window. `window_clip`, a new
     accessor the renderer uses, gives the primary's rectangle.
   - Lane: `H-SCROLL-CLIP`. A click on B, where a column of A overflows,
     does not focus that column.
   - Implemented. A column being moved under the pointer is not clipped,
     so that it does not vanish before slice 6 can drop it there. Input is
     refused on other outputs only. Popups of a strip window are clipped
     too, and are constrained to the primary, submenus included. The other
     output's dock, the window selector, surface scales and the preferred
     output also take such a window as the primary's. So do the edges a
     moved floating window resists, window placement, panel proximity,
     frame pacing, the work area a column maximizes into and the close
     dialog's monitor. The size-change snapshot and a closing window's
     ghost are clipped too (#3389). So are an X11 window's
     override-redirect menus: the dropdown menu, popup menu, menu and
     combo types, whose `WM_TRANSIENT_FOR` chain leads to the window. They
     take no input where they are cut off. The X server still has the menu
     there, so while the pointer, a finger or a pen is on that part,
     Xwayland is told a point outside every X11 window: a press there, on
     an X11 window or under the menu's pointer grab, closes the menu like
     any click outside it. It is told the position anew when a menu opens
     or closes under a still one, or under a held button or finger. When
     X11 windows cover the whole X screen, a press on that part reaches no
     X11 window. No other override-redirect
     window is clipped (drag icons, notifications, tooltips, untyped ones),
     nor a menu tied to the window only by its process.
3. **A strip on every output.**
   - Add `strip_output`, the `None` workspace key, and a view per strip:
     offset, drawn position and animation. Entering scroll mode and opening
     a window choose the output. An unplug moves columns to the primary.
     The active strip is the focused window's, else the primary's.
   - Implemented: the view per strip (offset, drawn position and
     animation), stored `strip_output`, a strip on every output and the
     `None` workspace key for a secondary while
     `workspaces-only-on-primary` is on. Edge previews show at every
     output's left and right edges, for its own strip.
   - Acceptance test for those:
     `strip_edge_preview_shows_on_a_secondary_outputs_strip`, and
     `H-SCROLL-EDGE-SECONDARY` in the lane.
   - Acceptance test: `each_output_keeps_its_own_strip_and_offset`.
     Scrolling one strip leaves the other alone. Switching workspace leaves
     the secondary's alone while `workspaces-only-on-primary` is on, and
     switches both when it is off. Unplugging loses no column.
   - Lane: `H-SCROLL-OUTPUTS`, the name ADR 0016 proposes. Each client's
     column is on its own output, or on the primary while that is unplugged.
4. **Restore strips after output changes.**
   - Append on unplug, return on replug, keep views by name, and cover each
     row of the table above.
   - Acceptance test: `strips_survive_unplug_replug_primary_and_scale_changes`.
     Order, widths, a tabbed column, heights and offsets are the same after
     an unplug and replug, after unplugging everything, and after a scale
     change and back. A primary change moves no column between outputs.
     Implemented.
   - Lane: `H-SCROLL-REPLUG`. The `strips` list has the same entries before
     and after an unplug and replug of B, and of every connector.
5. **The focused output.**
   - Add `focused_output` and its rules. Keys, wheel, swipes and new windows
     use the output they should.
   - Acceptance test: `strip_input_and_new_windows_follow_the_focused_output`,
     including a press on an empty output.
   - Lane: `H-SCROLL-FOCUSED-OUTPUT`. After a click on empty B, a new client
     opens as a column on B.
   - Implemented. A press moves no keyboard focus by itself: while the
     focused window is on another output, column commands act on the column
     last focused in the focused output's strip that is not minimized, and do
     nothing on an empty one.
6. **Drag between outputs.**
   - Acceptance test: `a_strip_window_dropped_on_another_output_joins_its_strip`.
     It covers a gap, a column, an empty output, Escape, and an unplug
     during the drag.
   - Lane: `H-SCROLL-DRAG`. A Super+drag from A to B moves the column, and
     it returns to B after a replug.
   - Implemented, for a client's xdg-toplevel drag too:
     `a_toplevel_dragged_strip_window_drops_into_another_outputs_strip` and
     `H-SCROLL-TOPLEVEL-DRAG`.
7. **Super+Shift+Ctrl+arrows move the column (#2005).**
   - `move_to_monitor` uses the same move in scroll mode.
     `set_fullscreen_on` keeps `move_to_strip`, which takes one window out of
     a shared column and appends it at the end.
   - Acceptance test: `column_moves_to_the_neighbouring_monitor_whole`. Two
     tabbed windows keep their order, width and tabs, focus follows, and
     with no neighbour nothing changes.
   - Lane: `H-SCROLL-MOVE-MONITOR`. The chord moves a column from A to B and
     back.
   - Implemented.
8. **Super+Shift+arrows focus a monitor (#2005).**
   - Acceptance test:
     `super_shift_arrows_focus_a_monitor_only_on_an_axis_with_one`. It
     covers a neighbour, an axis whose only output is the other way, an axis
     with none, and an empty output.
   - Lane: `H-SCROLL-FOCUS-MONITOR`. The chord moves focus from A to B, and
     with B unplugged it moves the column.
   - Implemented, as `focus-monitor-left/right/up/down` over the move
     actions' chords. A move action set to other than its default keeps its
     chord.

## Evidence

Slice 1 is implemented:

- `strip_is_laid_out_on_a_primary_away_from_the_origin` and
  `strip_edge_preview_is_at_the_edges_of_a_primary_away_from_the_origin` in
  `crates/compositor/tests/windows.rs`.
- `H-SCROLL-ORIGIN` in `scripts/tuna-hotplug-stress`.
- `overview_miniatures_of_a_strip_away_from_the_origin_stay_in_their_cards`
  in `crates/compositor/tests/windows.rs`: the overview's thumbnails,
  neighbouring cards and app grid place strip windows and their dialogs from
  the primary's position.
- `strip_fullscreen_column_follows_the_primary`, in the same file: a
  fullscreen column is laid out on the primary and moves to a new one.

The overview itself still lays out from the global origin, not from the
primary's position, and its miniatures of floating windows are measured from
there too, so on a primary away from the origin those are not in their
cards. That is older than this ADR and not part of its slices.

Slice 2 is implemented:

- `strip_columns_stay_off_the_neighbouring_output` in
  `crates/compositor/tests/windows.rs`.
- `H-SCROLL-CLIP` in `scripts/tuna-hotplug-stress`.
- `a_closing_strip_windows_ghost_stays_off_the_neighbouring_output` and
  `a_strip_size_change_snapshot_is_cut_to_the_strips_output` in
  `crates/compositor/src/runtime_surface_order_tests.rs`, and
  `an_x11_strip_windows_menu_stays_off_the_neighbouring_output`,
  `an_x11_strip_windows_drag_icon_notification_and_tooltip_are_not_clipped`,
  `an_x11_menu_owned_only_by_process_is_not_clipped_to_a_strip`,
  `a_grabbed_menu_gets_a_press_on_its_cut_off_part_as_one_outside`,
  `a_drag_released_on_a_menus_cut_off_part_does_not_release_inside_it`,
  `a_press_on_an_x11_window_under_a_menus_cut_off_part_does_not_reach_the_menu`,
  `a_touch_on_an_x11_window_under_a_menus_cut_off_part_does_not_reach_the_menu`,
  `a_pen_on_an_x11_window_under_a_menus_cut_off_part_does_not_reach_the_menu`,
  `a_wheel_turn_after_a_menu_opens_under_a_still_pointer_does_not_reach_it`,
  `a_menu_closing_under_a_still_pointer_gives_x11_the_real_position_again`,
  `a_button_held_while_a_menu_opens_under_it_is_not_released_inside_it`,
  `a_finger_held_while_a_menu_opens_under_it_is_not_released_inside_it`,
  `a_pen_held_still_while_a_menu_opens_under_it_does_not_tip_inside_it`,
  `a_pen_held_still_while_a_menu_opens_with_x11_windows_everywhere_does_not_tip_into_x11`,
  `a_pen_tip_at_a_new_position_without_motion_is_told_to_xwayland_there`,
  `a_pen_held_still_while_a_menu_opens_over_a_window_tips_into_the_menu`,
  `a_press_on_a_menus_cut_off_part_reaches_no_window_under_a_fullscreen_owner`,
  `a_press_on_a_menus_cut_off_part_reaches_no_window_with_x11_windows_everywhere`,
  `a_press_on_a_menus_cut_off_part_reaches_no_window_under_a_fullscreen_owner_on_a_shorter_output`
  and
  `a_press_on_a_menus_cut_off_part_reaches_no_window_with_x11_windows_on_outputs_of_unequal_height`
  in `crates/compositor/src/runtime_x11_menu_clip_tests.rs`.

Slice 3 is implemented (the view per strip, stored column ownership, a strip
on every output and its edge previews):
`a_secondary_strip_is_on_every_workspace_by_default`,
`default_setting_strips_survive_primary_setting_and_output_changes`,
`unplugging_the_primary_keeps_its_columns_on_their_workspaces`,
`a_window_of_a_secondary_column_goes_to_no_other_workspace`,
`each_workspace_strip_keeps_its_own_drawn_view`,
`strip_columns_keep_one_owner_and_follow_the_primary` and
`each_output_keeps_its_own_strip_and_offset` and
`strip_edge_preview_shows_on_a_secondary_outputs_strip` in
`crates/compositor/tests/windows.rs`, and `H-SCROLL-OUTPUTS` and
`H-SCROLL-EDGE-SECONDARY` in `scripts/tuna-hotplug-stress`.

Slice 4 is implemented:

- `strips_survive_unplug_replug_primary_and_scale_changes` in
  `crates/compositor/tests/windows.rs`.
- `H-SCROLL-REPLUG` in `scripts/tuna-hotplug-stress`.

Slice 5 is implemented:

- `strip_input_and_new_windows_follow_the_focused_output` in
  `crates/compositor/tests/windows.rs`.
- `H-SCROLL-FOCUSED-OUTPUT` in `scripts/tuna-hotplug-stress`.

Slice 6 is implemented:

- `a_strip_window_dropped_on_another_output_joins_its_strip` and
  `a_strip_move_over_another_output_scrolls_that_strip_at_its_edges` in
  `crates/compositor/tests/windows.rs`.
- `H-SCROLL-DRAG` in `scripts/tuna-hotplug-stress`.
- For a client's xdg-toplevel drag:
  `a_toplevel_dragged_strip_window_drops_into_another_outputs_strip`,
  `a_cancelled_toplevel_drag_over_another_output_puts_the_window_back` and
  `a_toplevel_drag_over_another_output_scrolls_that_strip_at_its_edges` in
  `crates/compositor/tests/windows.rs`, and `H-SCROLL-TOPLEVEL-DRAG` in
  `scripts/tuna-hotplug-stress`.

Slice 7 is implemented:

- `column_moves_to_the_neighbouring_monitor_whole` in
  `crates/compositor/tests/windows.rs`.
- `H-SCROLL-MOVE-MONITOR` in `scripts/tuna-hotplug-stress`.

Slice 8 is implemented:

- `super_shift_arrows_focus_a_monitor_only_on_an_axis_with_one` in
  `crates/compositor/tests/windows.rs`.
- `H-SCROLL-FOCUS-MONITOR` in `scripts/tuna-hotplug-stress`.

What the decision started from:

- The code before slice 1, as named above. The two inherited problems were reproduced
  with a throwaway test on commit `9635fcc78`: a 1280x800 output at x = 0,
  a 1024x768 one at x = 1280, and three half-width columns. With the first
  output primary, the third column was at x = 1280, `window_at` found it on
  the second output, and it was marked as on all workspaces. With the second
  output primary, the columns were sized for it but laid out from x = 16, on
  the first.
- One strip resized for a new primary:
  `strip_columns_resize_on_primary_output_failover_without_losing_focus` in
  `crates/compositor/tests/windows.rs`.
- The same model working for another layout: `mosaic_output_layouts_survive_hotplug`
  and `mosaic_lays_out_each_output_separately` in the same file.
- `workspaces-only-on-primary` today:
  `secondary_output_windows_are_sticky_and_unstick_onto_the_active_workspace`
  in the same file.
- niri v26.04, read from source: `remove_output`, `add_output` and
  `move_column_to_output` in `src/layout/mod.rs`; the swipe's output under
  the cursor and `focus_output` on a press in `src/input/mod.rs`; the
  monitor binds in `resources/default-config.kdl`.
