# P-OV-07

**Behavior:** `org.gnome.mutter overlay-key` rebinds or disables the lone-key overview trigger (#1191)

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-OVERLAY-KEY
- cargo:overlay_key_follows_mutters_parse_and_rebinds_live
- cargo:lone_super_tap_toggles
- cargo:auto_maximize_overlay_key_and_startup_sequence_survive_the_wire
- cargo:auto_maximize_and_overlay_key_are_read_from_org_gnome_mutter
- proof:S-RUNA-EFFECTS

**Evidence:**

mutter 51 `prefs.c:61,423-427,1474-1526`;
live through InputSettings (0.53) into `TriggerState`, resolved against the current keymap;
state file `multitasking.overlay_key(s)`.
Nested proof G-OVERLAY-KEY: with `'Super_R'` a Super_L tap leaves the overview closed and Super_R toggles it, `''` disables both, the reset restores Super_L
In a headless Runa session: another key opens the overview, or none does (S-RUNA-EFFECTS, `runa/effects`).
