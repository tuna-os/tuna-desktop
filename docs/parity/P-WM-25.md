# P-WM-25

**Behavior:** Tuna addition beyond GNOME 51: per-app window rules in scroll mode (niri `window-rule`, PaperWM `winprops`)

**Status:** pass (nested)

**Owner:** Complete: the rules of #2007 are all implemented.

**Tests:**

- proof:G-SCROLL-WINDOW-RULES
- proof:G-SCROLL-WINDOW-RULES-OPEN
- proof:G-SCROLL-WINDOW-RULES-WORKSPACE
- proof:G-SCROLL-WINDOW-RULES-FLOATING
- proof:G-SCROLL-WINDOW-RULES-OUTPUT
- cargo:strip_window_rule_sets_the_width_of_matching_windows_only
- cargo:strip_window_rule_zero_lets_only_the_matching_window_choose
- cargo:strip_window_rule_matches_an_app_id_sent_before_the_first_commit
- cargo:strip_window_rule_opens_matching_windows_maximized
- cargo:strip_window_rule_opens_matching_windows_fullscreen
- cargo:strip_window_rule_opens_by_an_app_id_sent_before_the_first_commit
- cargo:strip_window_rule_and_the_state_a_client_asks_for_as_it_opens
- cargo:strip_window_rule_open_states_leave_shared_columns_and_dialogs_alone
- cargo:strip_window_rule_opens_on_another_workspace_without_taking_focus
- cargo:strip_window_rule_opens_matching_windows_on_a_named_workspace
- cargo:strip_window_rule_opens_on_a_workspace_by_a_late_title_once
- cargo:strip_window_rule_workspace_wins_over_open_on_workspace
- cargo:strip_window_rule_workspace_leaves_a_window_the_user_moved
- cargo:strip_window_rule_workspace_combines_with_the_other_settings
- cargo:strip_window_rule_workspace_leaves_a_dialog_with_its_parent
- cargo:strip_window_rule_workspace_ignores_the_launch_activation
- cargo:strip_window_rule_opens_floating_at_the_size_the_client_chooses
- cargo:strip_window_rule_opens_floating_by_a_late_title_once
- cargo:strip_window_rule_opens_floating_beside_other_opening_windows
- cargo:strip_window_rule_floating_keeps_what_others_chose_meanwhile
- cargo:strip_window_rule_floating_ends_with_the_name_it_matched
- cargo:strip_window_rule_opens_floating_on_a_named_workspace
- cargo:strip_window_rule_floating_combines_with_fullscreen
- cargo:strip_window_rule_floating_wins_over_open_maximized
- cargo:strip_window_rule_floating_leaves_dialogs_and_other_modes_alone
- cargo:strip_window_rule_floating_leaves_a_window_the_user_toggled
- cargo:strip_window_rule_opens_on_a_named_output
- cargo:strip_window_rule_output_follows_the_late_name_once
- cargo:strip_window_rule_output_leaves_a_shared_column_it_joined
- cargo:strip_window_rule_output_combines_with_the_other_settings
- cargo:strip_window_rule_output_combines_with_a_named_workspace
- cargo:strip_window_rule_output_floats_on_the_named_output_later
- cargo:strip_window_rule_output_comes_before_the_workspace_of_a_late_app_id
- cargo:strip_window_rule_output_move_is_no_layout_event
- cargo:a_window_a_rule_sent_to_another_output_is_no_event
- cargo:a_restored_session_wins_over_a_window_rules_output
- cargo:strip_window_rule_output_leaves_dialogs_launchers_and_gnome_mode_alone
- cargo:window_rules_name_an_output_independently_of_the_other_settings
- cargo:a_restored_workspace_wins_over_a_window_rule
- cargo:window_rules_match_the_exact_app_id_or_a_regex_between_slashes
- cargo:window_rules_need_every_matcher_and_the_last_match_wins
- cargo:window_rules_resolve_each_setting_from_the_last_rule_that_sets_it
- cargo:window_rules_name_a_workspace_independently_of_the_other_settings
- cargo:window_rules_open_floating_by_the_last_match_independently
- cargo:window_rules_skip_and_report_each_invalid_rule
- cargo:window_rules_documented_command_survives_the_shell
- cargo:each_strip_key_changed_alone_is_read_live

**Evidence:**

`org.tuna.shell.strip window-rules` matches a window's app id, title or both, exactly or by regular expression, and sets the width its new column opens with, whether it opens maximized (a full-width column) or fullscreen, whether it opens in the floating layer above the strip at the size its client chooses, the named workspace it opens on, in the background, and the connected output whose strip it opens in.
Each setting comes from the last matching rule that sets it.
Read live;
windows already open stay as they are.
Compositor tests with real Wayland clients prove it in the desktop-proofs lane.
