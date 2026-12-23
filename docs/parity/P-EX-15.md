# P-EX-15

**Behavior:** Editable Quick Settings (Tuna addition ahead of GNOME 51, opt-in): the accessible editor groups toggles, hides and restores them, reorders them, and keeps saved choices across shell restarts; new extension toggles append in registration order

**Status:** deviation

**Owner:** Deliberate opt-in addition; false leaves GNOME 51's fixed grid unchanged and ignores the stored `layout` and `hidden`. Owner: shell; tracked in [#1645](https://github.com/tuna-os/tuna-desktop/issues/1645)

**Tests:**

- proof:G-QS-EDIT
- proof:G-QS-EDIT-RESTART
- proof:QS-DIM
- proof:G-EXTENSIONS
- cargo:configured_layout_reorders_known_items_and_appends_unknown_items
- cargo:stored_layout_applies_only_while_editable
- cargo:a_move_steps_over_other_categories
- cargo:a_move_keeps_an_absent_toggles_place
- cargo:a_move_past_the_end_of_a_category_changes_nothing

**Evidence:**

`org.tuna.shell.quick-settings` (`editable` defaults false; `layout` is the ordered ID list; `hidden` is the hidden ID list);
the GTK shell applies settings live and extension IDs use `extension:<id>:<key>`, one per toggle.
Nested proofs exercise the editor, restart persistence, and an extension toggle appearing and disappearing.
The QS-DIM GTK test covers the open editor: it opens with every menu closed, follows toggles and settings that change under it, keeps the keyboard focus and the moved row in view, marks a move with nowhere to go unavailable, shows and hides a toggle through its check box's accessible toggle action, and gives way to the grid when the panel closes.
