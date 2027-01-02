# P-EX-04

**Behavior:** Clipboard history (opt-in; GNOME 51 has none: GNOME's "Clipboard Feedback & History" design concept, os-mockups `25e84f26`): a top-bar indicator while the clipboard holds something that flashes on a new copy, Super+Shift+V or a click opening search, the current clipboard with edit and clear, the history with Clear All, copy and picture thumbnails, and an auto-saving Edit sub-view, kept in memory only; content a password manager marks sensitive is kept masked with a reveal button for 5 minutes and dropped on lock; D-Bus client API (`org.tuna.Shell.ClipboardHistory1`, text and URL entries only) with per-app consent grants (`org.tuna.shell.launcher` `clipboard-history-allowed-clients` / `clipboard-history-denied-clients`) and focus-waiting `Paste`

**Status:** partial

**Owner:** Not GNOME 51 behaviour: off by default so the GNOME 51 default is unchanged. Owner: shell.

**Tests:**

- proof:G-CLIPBOARD-OFF
- proof:G-CLIPBOARD-HISTORY
- proof:G-CLIPBOARD-SENSITIVE
- proof:G-CLIPBOARD-EDIT
- proof:G-CLIPBOARD-IMAGE
- proof:G-CLIPBOARD-LOCK
- proof:G-CLIPBOARD-CLEAR
- proof:G-CLIPBOARD-DBUS
- cargo:clipboard_history_keeps_copies_and_activates_them
- cargo:clipboard_history_masks_sensitive_copies_and_is_off_by_default
- cargo:clipboard_history_edits_current_entry_and_updates_paste
- cargo:clipboard_history_keeps_images_with_thumbnails_and_serves_them
- cargo:sensitive_copies_are_kept_masked_and_never_previewed
- cargo:a_sensitive_entry_is_revealed_once_and_only_on_request
- cargo:sensitive_entries_expire_sooner_and_go_on_lock
- cargo:nothing_is_recorded_while_locked
- cargo:max_items_and_max_age_drop_the_oldest
- cargo:clipboard_history_is_bounded
- cargo:clipboard_item_debug_never_shows_the_text
- runa:the_clipboard_history_key_is_bound_only_when_given
- cargo:sensitive_max_age_never_outlasts_max_age
- cargo:images_are_recorded_with_thumbnails_and_stay_bounded
- cargo:editing_an_entry_replaces_its_bytes_and_guards_privacy
- cargo:clipboard_thumbnail_scales_preserving_aspect_and_rejects_garbage
- runa:indicator_flash_only_fires_for_new_copies_while_enabled
- runa:search_also_matches_picture_kind_name
- cargo:systemd_scope_parses_launcher_escaped_and_v1_units
- cargo:caller_app_id_prefers_flatpak_info_and_falls_back_to_systemd_scope
- cargo:caller_app_id_rejects_mismatched_pidfd
- cargo:dbus_list_get_delete_and_changed_exclude_sensitive_and_non_history
- cargo:rate_limiter_allows_20_calls_per_second_and_rejects_21st
- cargo:grant_logic_enforces_identity_prompts_once_and_supports_revocation
- cargo:private_bus_refuses_real_unidentified_caller_with_not_allowed
- cargo:private_bus_integration_covers_grants_methods_errors_and_signals
- runa:prompt_title_uses_app_name_and_expected_question
- runa:display_name_reads_desktop_entry_or_falls_back_to_app_id
- cargo:choices_map_allow_deny_escape_and_close
- cargo:pending_answers_once
- cargo:clipboard_consent_follows_set_overview_blur_and_bounds_clients
- cargo:closing_the_prompt_unanswered_records_nothing
- cargo:verdicts_are_saved_to_the_launcher_clipboard_keys
- cargo:dbus_serves_text_only_while_the_shell_keeps_images_and_edits
- proof:S-RUNA-DEFAULTS

**Evidence:**

#1556, #1651, `docs/design/clipboard-history.md`.
Compositor `crates/compositor/src/clipboard_history.rs` keeps the copy P-SY-11's retention already makes (text ≤ 1 MiB, images ≤ 16 MiB with ≤ 96 px RGBA thumbnails decoded by `crates/wallpaper/src/lib.rs` and `resvg`, 25 entries, 3 h by default);
wire 0.80 `ClipboardHistory`, `PrepareEdit`, `Edit` and `ClipThumbnail`;
`clipboard_dbus.rs` serves `org.tuna.Shell.ClipboardHistory1` (non-sensitive text and URL entries; images stay in the shell's history) with `sandbox_identity.rs` caller discovery and 20 calls/s limiting;
wire 0.82 `ClipboardConsent` / `SetClipboardHistoryClients`;
shell `crates/shell-gtk/src/clipboard.rs` and `clipboard_consent.rs` (Edit sub-view, 600 ms `clipboard-flash` CSS class gated by motion policy, picture thumbnails);
`org.tuna.shell.clipboard` (off by default, Ohio turns it on).
External clipboard managers such as Switchblade (#4138) use the same `org.tuna.Shell.ClipboardHistory1` grant and identity rules, see [Switchblade and other clipboard managers](../design/clipboard-history.md#switchblade-and-other-clipboard-managers); the Tuna-to-manager feeder (`Changed`, then `List`/`Get`, then `clipboard.ingest`) lives in Switchblade, outside this repo.
In a headless Runa session: Super+V lists the copies, a secret one stays masked until it is asked for, and a stranger gets none (S-RUNA-DEFAULTS, `runa/defaults`).
