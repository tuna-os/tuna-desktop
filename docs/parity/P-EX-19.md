# P-EX-19

**Behavior:** Extension API `add-search-provider` (Tuna extension beyond GNOME 51; GNOME Shell extensions add in-process search providers that see every search): an extension answers overview searches that start with the prefix its manifest declares, and is sent only the words after it

**Status:** deviation

**Owner:** Deliberate deviation: no general search access for extensions (#1911). The Tailscale port uses it to find devices (`ts <device>`). Owner: shell

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-EXTENSION-SEARCH
- proof:G-EXTENSION-BROKER-SHELL
- proof:G-TAILSCALE-SEARCH
- proof:G-RUNA-EXTENSION-SEARCH
- cargo:search_is_granted_only_with_a_fixed_prefix
- cargo:search_terms_are_sent_only_after_the_declared_prefix
- cargo:search_needs_the_grant_and_hello
- cargo:only_the_first_answer_to_the_newest_search_is_shown_and_activated
- cargo:search_results_are_bounded_and_checked
- cargo:a_search_reaches_the_process_and_its_row_reports_back
- cargo:a_search_crosses_the_link_and_its_row_reports_back
- cargo:a_search_answer_carries_the_shells_serial
- cargo:a_search_ends_with_its_text_its_session_and_its_shell
- cargo:a_shell_that_is_behind_goes_without_search_answers
- runa:remote_sends_a_search_only_to_the_extensions_it_addresses
- runa:remote_drops_a_search_with_its_extension_or_its_link
- runa:remote_asks_no_disabled_revoked_or_quarantined_extension
- cargo:a_sensitive_grant_is_listed_with_its_prefix_until_revoked
- cargo:device_search_matches_every_word_in_either_name
- cargo:device_search_is_bounded_with_names_that_start_with_the_word_first
- cargo:device_search_leaves_out_what_has_no_files_to_open
- cargo:device_search_finds_nothing_unless_connected
- cargo:a_chosen_device_opens_over_sftp_at_its_current_address
- proof:S-RUNA-EXTENSIONS

**Evidence:**

The broker session matches the prefix and builds what is sent (`crates/extension/src/broker.rs`, `Session::search`); the overview draws the answer under the extension's name (`crates/shell-gtk/src/extension_search.rs`);
in the nested proof the sample extension is sent nothing for a search without its prefix and only the words after it otherwise, its row reports back when chosen, and the row goes when the extension is disabled.
With the opt-in standalone broker (P-EX-BROKER) a search crosses its link only for an extension it addresses, under the same session checks; its nested proof covers the prefix, the row and the choice.
The Extensions window marks the capability as sensitive and asks before turning the extension on; that dialog is covered by a widget unit test, not by the nested proof.
The Tailscale port answers `ts <device>` with the tailnet's online devices (`crates/extension-ports/src/tailscale/search.rs`); the nested proof finds the stand-in's device only with the prefix, and `runa/extensions` does both in Runa, the sample extension's search and the device's, and checks the address that Files is asked to open (G-RUNA-EXTENSION-SEARCH).
[docs/extensions.md](../extensions.md#answering-searches), [security-model.md](../security-model.md#extension-search)
