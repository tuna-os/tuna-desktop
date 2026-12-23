# P-EX-20

**Behavior:** Extension API `tone` (Tuna extension beyond GNOME 51, whose extensions style their own icons): an extension marks its indicator, panel menu or Quick Settings toggle `accent`, `warning` or `error`; the shell colours the icon and says the tone in the accessible description

**Status:** partial

**Owner:** Not yet: a nested gate for panel menus, toggles and `accent`, which are widget-tested only. Owner: shell; tracked in [#1969](https://github.com/tuna-os/tuna-desktop/issues/1969)

**Tests:**

- proof:G-EXTENSIONS
- cargo:tones_round_trip_and_a_missing_or_unknown_one_is_normal
- cargo:with_tone_marks_contributions_and_nothing_else
- cargo:a_contributions_tone_reaches_the_shell_and_updates_in_place
- cargo:headless_host_renders_updates_and_stays_bounded_under_a_hostile_sequence

**Evidence:**

The shell puts libadwaita's own style class on the icon (`crates/shell-gtk/src/extensions/mod.rs`, `set_tone`), so an extension never names a colour.
The headless GTK test follows the class and the accessible description of all three contributions through every tone, in place.
In the nested proof a sample's panel icon goes from plain to warning, error and back: `scripts/lib/tuna-icon-tone.py` reads the description and the icon's pixels.
See [extensions](../extensions.md#protocol).
