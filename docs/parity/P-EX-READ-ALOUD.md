# P-EX-READ-ALOUD

**Behavior:** Read Aloud (Tuna addition ahead of GNOME 51, which has only Orca): Super+Alt+V speaks the selection or the focused text, Super+Alt+W reads the active window, both through Spiel with a floating controller, and notifications can be read aloud; GNOME 51 has no such lighter speech mode

**Status:** deviation

**Owner:** Deliberate addition, speaking only on request and never beside Orca. Not yet: speaking what is under the pointer, reading a clipboard entry, and a proof that plays real Spiel audio. Owner: shell

**Approved:** James, 2026-12-31

**Tests:**

- cargo:the_shipped_schema_defines_every_key_the_daemon_reads
- cargo:reading_aloud_is_opt_in_everywhere_but_the_shortcuts
- cargo:blank_or_missing_selections_fall_back_to_the_focused_text
- cargo:the_selection_wins_and_the_focused_text_is_not_asked
- cargo:the_shortcut_again_stops_the_reading
- cargo:orca_running_means_nothing_is_spoken
- cargo:either_the_setting_or_a_running_orca_defers
- cargo:piper_high_quality_is_the_default_when_installed
- cargo:espeak_is_the_default_without_piper
- proof:G-READ-ALOUD-SPEAK-SELECTION
- cargo:list_voices_replies_with_provider_identifier_and_name
- cargo:a_speaker_without_voices_starts_no_reading
- proof:G-READ-ALOUD-LIST-VOICES

**Evidence:**

`crates/read-aloud` (`tuna-read-aloud`), `share/glib-2.0/schemas/org.tuna.speech.gschema.xml`.
[read-aloud.md](../read-aloud.md)
