# P-EX-20

**Behavior:** Extension API `tone` (Tuna extension beyond GNOME 51, whose extensions style their own icons): an extension marks its indicator, panel menu or Quick Settings toggle `accent`, `warning` or `error`; the shell colours the icon and says the tone in the accessible description

**Status:** pass (nested)

**Owner:** Deliberate addition; an icon without a tone looks as in GNOME 51. Owner: shell

**Tests:**

- proof:G-EXTENSIONS
- cargo:tones_round_trip_and_a_missing_or_unknown_one_is_normal
- cargo:with_tone_marks_contributions_and_nothing_else
- cargo:a_contributions_tone_reaches_the_shell_and_updates_in_place
- cargo:the_tone_sample_tones_all_three_contributions_and_its_toggle_keeps_the_tone
- cargo:headless_host_renders_updates_and_stays_bounded_under_a_hostile_sequence
- proof:S-RUNA-MARKS

**Evidence:**

The shell puts libadwaita's own style class on the icon (`crates/shell-gtk/src/extensions/mod.rs`, `set_tone`), so an extension never names a colour.
The headless GTK test follows the class and the accessible description of all three contributions through every tone, in place.
In the nested proof a sample's panel icon and panel menu go from plain to accent, warning, error and back: `scripts/lib/tuna-icon-tone.py` reads the description and the icon's pixels.
Its Quick Settings toggle is read the same way in `accent` while it is off; one that is on keeps its icon's own colour for `accent`, so only its description is checked.
A toggle's `warning` and `error`, and the tone of an indicator in the Quick Settings area, are widget-tested only.
See [extensions](../extensions.md#protocol).
In a headless Runa session: an extension's mark has its tone in pixels (S-RUNA-MARKS, `runa/marks`).
