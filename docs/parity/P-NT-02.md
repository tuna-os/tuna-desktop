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
- proof:G-NOTIFY-THREAD
- cargo:notify::group_tests::a_conversation_of_two_leaves_its_apps_group
- cargo:notify::group_tests::a_conversation_is_one_apps_and_one_categorys
- cargo:notify::group_tests::gtk_id_prefixes_group_a_conversation
- cargo:notify::group_tests::notifications_without_a_conversation_group_per_app
- cargo:intake::tests::a_conversation_needs_an_x_tuna_thread_hint
- cargo:intake::tests::conversations_are_advertised_and_filed
- cargo:notifications::tests::gtk_ids_name_a_conversation_by_their_prefix
- cargo:notifications::tests::a_replacement_sets_and_clears_the_conversation
- cargo:notifications::tests::an_oversized_conversation_is_dropped_whole
- cargo:notifications::tests::conversations_survive_a_restart_and_old_queue_files_have_none
- proof:NOTIFY-STACK
- cargo:notify::gtk_action_lifecycle_tests::actual_gtk_captured_actions_obey_resident_lifecycle
- proof:V-NOTIFY-DND
- proof:V-RUNA-NOTIFY

**Evidence:**

DND in quick settings and the calendar holds banners back;
history listed, grouped per app as GNOME 51 does (collapsed stack peeking 10 px then 7 px, 6 px inset per card, at most three; pressing expands under a header with Collapse; closing a collapsed group's top card closes the group; a list taller than the pane scrolls with every message at its natural height, never squeezed or overlapping, #1561);
beyond GNOME 51, a Tuna addition: two or more notifications of one conversation (`category` and `x-tuna-thread` hints, or an `org.gtk.Notifications` id prefix; [rules](../notifications.md#conversations)) stack as their own group with a visible count, and everything else keeps GNOME's per-app groups;
recorded against GNOME 51 in `docs/gnome-parity.md`: the date menu listing a notification 0.5% off;
the quick settings holding the DND toggle 1.2% off;
on the installed Marlin image V-NOTIFY-DND turns DND on from quick settings by keys, holds banners but not critical ones, and expands, collapses and clears a per-app group (`scripts/lib/vm_shell_gates.py`)
On the installed Marlin image: With Do Not Disturb Runa shows no banner and keeps the notification in the list (V-RUNA-NOTIFY, `runa/vm/drive`).
