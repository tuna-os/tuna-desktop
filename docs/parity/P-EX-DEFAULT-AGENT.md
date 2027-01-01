# P-EX-DEFAULT-AGENT

**Behavior:** Default coding agent (Tuna addition beyond GNOME 51, opt-in, after Omarchy): `org.tuna.shell default-agent` names an agent, a desktop app (Agents, Claude, ChatGPT, Antigravity, OpenCode Desktop) or a CLI; the `open-agent` shortcut opens it (a CLI in a terminal), and a crash of the person's app is offered in a notification with "Diagnose with <Agent>", which writes a crash brief and opens the agent on it; empty (the default) reproduces GNOME 51

**Status:** deviation

**Owner:** Deliberate addition, off by default so GNOME 51 is unchanged. Not yet: a nested or VM proof that drives a coredump through the notification action. Owner: shell; tracked in [#1912](https://github.com/tuna-os/tuna-desktop/issues/1912) and [#1913](https://github.com/tuna-os/tuna-desktop/issues/1913)

**Approved:** James, 2026-12-31

**Tests:**

- cargo:the_registry_holds_the_shared_ids
- cargo:an_empty_or_unknown_setting_selects_no_agent
- cargo:the_shipped_schema_defaults_to_no_agent_and_no_key
- cargo:xdg_terminal_exec_wins_over_everything
- cargo:gnomes_terminal_setting_comes_next_when_installed
- cargo:fallbacks_go_in_order
- cargo:the_argv_runs_the_agent_by_path_with_the_prompt_first
- cargo:a_missing_cli_app_or_terminal_is_reported_not_run
- cargo:agents_takes_the_prompt_through_flatpak
- cargo:desktop_apps_open_their_own_deep_link_with_the_prompt_filled_in
- cargo:each_cli_takes_the_prompt_its_own_way
- cargo:opencode_desktop_opens_either_install_on_its_new_session_link
- cargo:a_desktop_app_is_launched_on_its_deep_link
- cargo:settings_offers_opencode_desktop_under_the_registrys_id_and_name
- cargo:a_persons_own_directories_are_added_to_the_path
- cargo:a_coredump_entry_parses_from_journalctl_json
- cargo:other_users_other_messages_and_junk_are_ignored
- cargo:nothing_is_followed_or_offered_while_no_agent_is_set
- cargo:choosing_an_agent_starts_following_and_clearing_it_stops
- cargo:repeated_crashes_are_offered_once
- cargo:a_burst_of_different_crashes_is_capped
- cargo:the_brief_names_the_crash_and_never_the_core
- cargo:briefs_are_private_files_in_a_private_folder_each
- cargo:old_and_surplus_briefs_go_and_drafts_beside_them_stay
- cargo:the_brief_drops_what_names_the_person_or_machine
- cargo:the_journals_copy_of_the_stack_trace_is_dropped
- cargo:a_flatpak_is_known_by_its_scope
- cargo:the_state_directory_defaults_under_home
- runa:the_open_agent_key_is_unbound_by_default_and_follows_the_schema
- proof:S-RUNA-SCROLLING
- proof:S-RUNA-SETTINGS

**Evidence:**

`crates/agent` (registry, terminal resolution, argv), `crates/shell-common/src/default_agent.rs` (the shortcut), `crates/crash-agent` (`tuna-crash-agent`, `share/systemd/user/tuna-crash-agent.service`, wanted by `tuna-session.target`).
[default-agent.md](../default-agent.md)
Runa Tuna runs the same shortcut file, checked in a session by `runa/scrolling`: a CLI in a terminal, a missing agent, and OpenCode Desktop (a stand-in for its AppImage or deb) launched on its link.
Tuna Settings offers OpenCode Desktop in Default Apps > Coding Agent (`runa/patches/adwaita-agent-opencode-desktop.patch`), checked by `runa/settings`.
