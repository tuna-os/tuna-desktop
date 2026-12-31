# P-EX-DICTATION

**Behavior:** Dictation input method (Tuna addition beyond GNOME 51, opt-in; GNOME 51 has no dictation): with `org.tuna.dictation enabled` F9 (or XF86Dictate, configurable) dictates into any focused text field; the "Dictation (Tuna)" IBus input source records speech on F9 (or its property menu) and types at the cursor what the built-in tinyasr recogniser (or a local OpenAI-compatible transcription server) hears; Esc, focus-out and switching away cancel

**Status:** deviation

**Owner:** Deliberate addition, nothing on by default. Not yet: a real microphone in CI, live text while speaking, API keys for remote servers, a Settings page for the endpoint. Owner: input; tracked in [#1915](https://github.com/tuna-os/tuna-desktop/issues/1915)

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-DICTATION-LISTED
- proof:G-DICTATION-KEYS
- proof:G-DICTATION-COMMIT
- proof:G-DICTATION-PROPERTIES
- proof:G-DICTATION-CANCEL
- proof:G-DICTATION-REMOTE
- proof:G-DICTATION-GLOBAL
- proof:G-DICTATION-BUILTIN
- cargo:auto_prefers_a_server_the_person_set_up_then_the_built_in_model
- cargo:an_engine_named_is_the_engine_used
- cargo:a_language_no_model_has_is_said_not_sent_elsewhere
- cargo:the_model_is_the_one_named_for_the_language
- cargo:the_wav_samples_are_read_past_other_chunks
- cargo:another_source_is_remembered_for_the_way_back
- cargo:no_focused_field_changes_nothing
- runa:only_the_dictation_bindings_take_f9_and_only_while_dictation_is_on
- runa:dictation_takes_f9_and_the_dictate_key_only_while_on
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
- proof:S-RUNA-DICTATION

**Evidence:**

`tuna-dictation-engine` (`crates/dictation`), an IBus engine listed by `share/ibus/component/tuna-dictation.xml` and started by ibus-daemon only when the input source is selected;
records with `pw-record` (16 kHz mono s16 WAV), then off the main loop either recognises it with the installed tinyasr model or posts multipart to `<endpoint>/audio/transcriptions`, and commits the text;
preedit "Listening…"/"Transcribing…" and an `InputMode` property show the state.
`org.tuna.dictation` (endpoint `http://127.0.0.1:8000/v1`, `allow-remote` default false): non-loopback endpoints are refused before recording unless the person allows audio off this computer.
Nested proof on a private ibus-daemon with a stub recorder and server (`scripts/tuna-dictation-proof`; [dictation.md](../dictation.md))
In a headless Runa session: F9 records and what the stand-in server heard is typed into the app, with the real engine, IBus and bridge (S-RUNA-DICTATION, `runa/dictation`).
