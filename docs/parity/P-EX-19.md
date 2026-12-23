# P-EX-19

**Behavior:** Extension API `add-search-provider` (Tuna extension beyond GNOME 51; GNOME Shell extensions add in-process search providers that see every search): an extension answers overview searches that start with the prefix its manifest declares, and is sent only the words after it

**Status:** partial

**Owner:** Deliberate deviation: no general search access for extensions (#1911). Not yet: no shipped port uses it, and the standalone broker's link carries no searches. Owner: shell

**Tests:**

- proof:G-EXTENSION-SEARCH
- cargo:search_is_granted_only_with_a_fixed_prefix
- cargo:search_terms_are_sent_only_after_the_declared_prefix
- cargo:search_needs_the_grant_and_hello
- cargo:only_the_first_answer_to_the_newest_search_is_shown_and_activated
- cargo:search_results_are_bounded_and_checked
- cargo:a_search_reaches_the_process_and_its_row_reports_back
- cargo:a_sensitive_grant_is_listed_with_its_prefix_until_revoked

**Evidence:**

The broker session matches the prefix and builds what is sent (`crates/extension/src/broker.rs`, `Session::search`); the overview draws the answer under the extension's name (`crates/shell-gtk/src/extension_search.rs`);
in the nested proof the sample extension is sent nothing for a search without its prefix and only the words after it otherwise, its row reports back when chosen, and the row goes when the extension is disabled.
The Extensions window marks the capability as sensitive and asks before turning the extension on; that dialog is covered by a widget unit test, not by the nested proof.
[docs/extensions.md](../extensions.md#answering-searches), [security-model.md](../security-model.md#extension-search)
