# P-EX-SETTINGS

**Behavior:** Extensions in Settings and Initial Setup (addition beyond GNOME 51): an extension's manifest adds pages, groups and rows to Tuna Settings, and one of the system can also rename and hide there and add, change or hide steps of Tuna Setup

**Status:** partial

**Owner:** Tuna Setup's side is tested in rune-adwaita, not in a session here; owner: project ([extensions.md](../extensions.md#settings-and-setup))

**Tests:**

- proof:G-EXTENSION-SETTINGS
- cargo:overlays_need_their_capability_and_no_program
- cargo:the_example_for_settings_and_setup_is_valid
- cargo:a_row_does_one_thing
- runa:one_without_a_program_is_on_and_starts_nothing

**Evidence:**

The manifest's `settings-page`, `settings-change`, `setup-page` and `setup-change` tables (`crates/extension/src/overlay.rs`) are data that the two apps draw with their own widgets;
GNOME 51 has no such way in: its Settings and Initial Setup take no extensions.
In a headless Runa session a manifest without a program adds its row to Tuna Settings only while it is on and holds `extend-settings` (G-EXTENSION-SETTINGS, `runa/extensions`).
rune-adwaita's own tests cover the order of pages, hiding, renaming, search, and that Setup writes at Next only what was changed.
