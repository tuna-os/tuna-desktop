# P-NT-02

**Behavior:** Do Not Disturb toggle and notification history

**Status:** pass (nested)

**Owner:** —

**Tests:**

- cargo:notifications::tests::dnd_gates_banners_but_not_critical_or_history
- proof:G-NOTIFY-DND
- proof:G-NOTIFY-LIST
- cargo:notify::group_tests::notifications_group_per_app_newest_first
- cargo:notify::group_tests::collapsed_stack_peeks_like_gnome
- cargo:group_animation::tests::notification_groups_expand_and_collapse_with_200_ms_ease_out_quad
- proof:G-NOTIFY-GROUP
- proof:NOTIFY-STACK
- cargo:notify::gtk_action_lifecycle_tests::actual_gtk_captured_actions_obey_resident_lifecycle
- proof:V-NOTIFY-DND

**Evidence:**

DND in quick settings and the calendar holds banners back;
history listed, grouped per app as GNOME 51 does (collapsed stack peeking 10 px then 7 px, 6 px inset per card, at most three; pressing expands under a header with Collapse; closing a collapsed group's top card closes the group; a list taller than the pane scrolls with every message at its natural height, never squeezed or overlapping, #1561);
recorded against GNOME 51 in `docs/gnome-parity.md`: the date menu listing a notification 0.5% off;
the quick settings holding the DND toggle 1.2% off;
on the installed Marlin image V-NOTIFY-DND turns DND on from quick settings by keys, holds banners but not critical ones, and expands, collapses and clears a per-app group (`scripts/lib/vm_shell_gates.py`)
