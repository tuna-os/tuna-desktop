# P-EX-15

**Behavior:** Editable Quick Settings (Tuna addition ahead of GNOME 51, opt-in): toggles are edited in place by dragging (reorder in the grid, hide on the tray below, drag back to restore, Escape cancels) and by each toggle's context menu (Move Earlier, Move Later, Hide/Show), and saved choices survive shell restarts; new extension toggles append in registration order

**Status:** deviation

**Owner:** Deliberate opt-in addition; false leaves GNOME 51's fixed grid unchanged and ignores the stored `layout` and `hidden`. Owner: shell; tracked in [#1645](https://github.com/tuna-os/tuna-desktop/issues/1645)

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-QS-EDIT
- proof:G-QS-EDIT-RESTART
- proof:QS-DIM
- proof:G-EXTENSIONS
- runa:configured_layout_reorders_known_items_and_appends_unknown_items
- runa:stored_layout_applies_only_while_editable
- proof:QS-TOP-ROW
- runa:a_move_swaps_with_the_next_shown_toggle
- runa:a_move_keeps_an_absent_toggles_place
- runa:a_move_past_either_end_changes_nothing
- runa:a_drop_puts_the_toggle_before_the_slot
- runa:a_drop_keeps_hidden_and_absent_toggles_in_place
- runa:a_held_toggle_sits_at_the_slot_or_leaves_over_the_tray
- runa:hiding_adds_once_and_showing_removes

**Evidence:**

`org.tuna.shell.quick-settings` (`editable` defaults false; `layout` is the ordered ID list; `hidden` is the hidden ID list);
the GTK shell applies settings live and extension IDs use `extension:<id>:<key>`, one per toggle.
Nested proofs drag toggles with real pointer input: Escape cancels, a drop before another toggle saves the order, a drop on the hidden tray hides it, and a drag back from the tray restores it; the order and hidden toggle survive a restart, and an extension toggle comes and goes.
The QS-DIM GTK test covers the grid's drag and context-menu paths (pick-up closes every menu, the others move aside, cancel saves nothing, a fixed grid has neither) and its dimming. QS-TOP-ROW checks that the top row fits the panel at text scale 1 and 1.5 now that the Edit button is gone.
