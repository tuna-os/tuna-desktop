# P-PN-05

**Behavior:** Quick settings Airplane Mode and keyboard backlight toggles

**Status:** pass (nested)

**Owner:** —

**Tests:**

- proof:G-QS-AIRPLANE
- proof:G-QS-KBD-BACKLIGHT
- proof:G-QS-AIRPLANE-KBD-ABSENT
- cargo:airplane_toggle_hidden_without_should_show
- cargo:airplane_toggle_checks_with_airplane_mode_and_flips_it
- cargo:keyboard_levels_follow_gnome_steps
- cargo:keyboard_click_turns_off_or_back_to_the_saved_brightness

**Evidence:**

Implemented in #1053 (`crates/shell-gtk/src/rfkill.rs`, `kbd_backlight.rs`) following gnome-shell 51 `rfkill.js` and `backlight.js`.
Emulated nested proof (`scripts/tuna-gtk-shell-proof --airplane-kbd-only`, `scripts/lib/tuna-airplane-kbd-proof.sh`): a gsd-rfkill and gsd-power stand-in (`scripts/lib/tuna-gsd-rfkill-kbd-stub.py`) over UPower's `KbdBacklight` in `tuna-service-stubs.py`;
real pointer clicks toggle both tiles and the level buttons, each `AirplaneMode` and `Brightness` write is read back with `tuna-shell-gtk` as its writer and UPower's level with it, the tiles' checked state and the panel airplane icon from the accessible tree, and both tiles hide when the daemons leave.
The proof found and #1038 fixed two divergences: a click back on now restores GNOME's `_savedBrightness` instead of 100, and the checked level button is drawn in the accent colour.
No radio, keyboard backlight or paired GNOME frame is involved: installed-image and hardware qualification are [#1072](https://github.com/tuna-os/tuna-desktop/issues/1072) and [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049).
([#1038](https://github.com/tuna-os/tuna-desktop/issues/1038))
