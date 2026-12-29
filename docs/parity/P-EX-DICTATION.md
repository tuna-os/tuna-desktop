# P-EX-DICTATION

**Behavior:** Dictation input method (Tuna addition beyond GNOME 51, opt-in; GNOME 51 has no dictation): with `org.tuna.dictation enabled` F9 (or XF86Dictate, configurable) dictates into any focused text field; the "Dictation (Tuna)" IBus input source records speech on F9 (or its property menu) and types what a local OpenAI-compatible transcription server returns at the cursor; Esc, focus-out and switching away cancel

**Status:** deviation

**Owner:** Deliberate addition, nothing on by default. Not yet: a real microphone or speech model in CI, API keys for remote servers, a Settings page for the endpoint. Owner: input; tracked in [#1915](https://github.com/tuna-os/tuna-desktop/issues/1915)

**Tests:**

- proof:G-DICTATION-LISTED
- proof:G-DICTATION-KEYS
- proof:G-DICTATION-COMMIT
- proof:G-DICTATION-PROPERTIES
- proof:G-DICTATION-CANCEL
- proof:G-DICTATION-REMOTE
- proof:G-DICTATION-GLOBAL
- cargo:another_source_is_remembered_for_the_way_back
- cargo:no_focused_field_changes_nothing
- cargo:the_dictation_keys_are_taken_only_while_dictation_is_on
- cargo:dictation_takes_f9_and_the_dictate_key_only_while_on
- cargo:every_spelling_of_this_computer_is_loopback
- cargo:remote_endpoints_are_refused_without_allow_remote
- cargo:the_multipart_body_carries_model_format_and_the_wav_file
- cargo:openai_json_text_is_the_transcription
- cargo:error_statuses_carry_the_servers_message
- cargo:toggle_records_then_transcribes_then_commits
- cargo:focus_out_escape_and_disable_cancel_a_recording
- cargo:a_cancelled_transcription_never_commits
- cargo:f9_toggles_and_its_release_is_swallowed
- cargo:serialized_properties_parse_back_unchanged

**Evidence:**

`tuna-dictation-engine` (`crates/dictation`), an IBus engine listed by `share/ibus/component/tuna-dictation.xml` and started by ibus-daemon only when the input source is selected;
records with `pw-record` (16 kHz mono s16 WAV), posts multipart to `<endpoint>/audio/transcriptions` off the main loop and commits `{"text"}`;
preedit "Listening…"/"Transcribing…" and an `InputMode` property show the state.
`org.tuna.dictation` (endpoint `http://127.0.0.1:8000/v1`, `allow-remote` default false): non-loopback endpoints are refused before recording unless the person allows audio off this computer.
Nested proof on a private ibus-daemon with a stub recorder and server (`scripts/tuna-dictation-proof`; [dictation.md](../dictation.md))
