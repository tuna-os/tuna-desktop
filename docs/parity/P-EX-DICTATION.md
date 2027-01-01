# P-EX-DICTATION

**Behavior:** Dictation input method (Tuna addition beyond GNOME 51, opt-in; GNOME 51 has no dictation): with `org.tuna.dictation enabled` F9 (or XF86Dictate, configurable) dictates into any focused text field; the "Dictation (Tuna)" IBus input source has Hex record on F9 (or its property menu) and types what Hex heard at the cursor; Esc, focus-out and switching away cancel

**Status:** deviation

**Owner:** Deliberate addition, nothing on by default. Not yet: a real Hex, microphone or speech model in CI. Owner: input; tracked in [#3757](https://github.com/tuna-os/tuna-desktop/issues/3757)

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-DICTATION-LISTED
- proof:G-DICTATION-KEYS
- proof:G-DICTATION-COMMIT
- proof:G-DICTATION-PROPERTIES
- proof:G-DICTATION-CANCEL
- proof:G-DICTATION-SETUP
- proof:G-DICTATION-PREPARE
- proof:G-DICTATION-RETRY
- cargo:a_fresh_hex_is_launched_and_gets_its_model
- cargo:a_failed_download_is_an_error_and_can_be_tried_again
- cargo:a_command_that_hangs_is_killed
- cargo:a_hex_still_enabling_is_waited_for
- cargo:an_abandoned_start_records_nothing
- cargo:a_hex_with_listening_off_is_named_without_waiting
- cargo:a_hex_without_a_microphone_says_so
- proof:G-DICTATION-GLOBAL
- cargo:another_source_is_remembered_for_the_way_back
- cargo:no_focused_field_changes_nothing
- runa:only_the_dictation_bindings_take_f9_and_only_while_dictation_is_on
- runa:dictation_takes_f9_and_the_dictate_key_only_while_on
- cargo:toggle_records_then_transcribes_then_commits
- cargo:focus_out_escape_and_disable_cancel_a_recording
- cargo:a_cancelled_transcription_never_commits
- cargo:f9_toggles_and_its_release_is_swallowed
- cargo:status_reads_the_listener_and_the_model
- cargo:pressing_again_before_hex_records_cancels
- cargo:serialized_properties_parse_back_unchanged
- proof:S-RUNA-DICTATION

**Evidence:**

`tuna-dictation-engine` (`crates/dictation`), an IBus engine listed by `share/ibus/component/tuna-dictation.xml` and started by ibus-daemon only when the input source is selected;
drives Hex's `dictation start` and `dictation stop --print` and commits the text, so Hex needs no portal or virtual keyboard;
preedit "Starting…"/"Listening…"/"Transcribing…" and an `InputMode` property show the state.
Nested proof on a private ibus-daemon with a stand-in `hex` (`scripts/tuna-dictation-proof`; [dictation.md](../dictation.md))
In a headless Runa session: F9 records and what the stand-in `hex` answers is typed into the app, with the real engine, IBus and bridge (S-RUNA-DICTATION, `runa/dictation`).
