# P-WM-25

**Behavior:** Tuna addition beyond GNOME 51: per-app window rules in scroll mode (niri `window-rule`, PaperWM `winprops`)

**Status:** partial

**Owner:** Rules that open a window floating (#1668), or on a given workspace or output, are tracked in #2007.

**Tests:**

- proof:G-SCROLL-WINDOW-RULES
- proof:G-SCROLL-WINDOW-RULES-OPEN
- cargo:strip_window_rule_sets_the_width_of_matching_windows_only
- cargo:strip_window_rule_zero_lets_only_the_matching_window_choose
- cargo:strip_window_rule_matches_an_app_id_sent_before_the_first_commit
- cargo:strip_window_rule_opens_matching_windows_maximized
- cargo:strip_window_rule_opens_matching_windows_fullscreen
- cargo:strip_window_rule_opens_by_an_app_id_sent_before_the_first_commit
- cargo:strip_window_rule_and_the_state_a_client_asks_for_as_it_opens
- cargo:strip_window_rule_open_states_leave_shared_columns_and_dialogs_alone
- cargo:strip_window_rule_opens_on_another_workspace_without_taking_focus
- cargo:window_rules_match_the_exact_app_id_or_a_regex_between_slashes
- cargo:window_rules_need_every_matcher_and_the_last_match_wins
- cargo:window_rules_resolve_each_setting_from_the_last_rule_that_sets_it
- cargo:window_rules_skip_and_report_each_invalid_rule
- cargo:window_rules_documented_command_survives_the_shell
- cargo:each_strip_key_changed_alone_is_read_live

**Evidence:**

`org.tuna.shell.strip window-rules` matches a window's app id, title or both, exactly or by regular expression, and sets the width its new column opens with and whether it opens maximized (a full-width column) or fullscreen.
Each setting comes from the last matching rule that sets it.
Read live;
windows already open stay as they are.
Compositor tests with real Wayland clients prove it in the desktop-proofs lane.
