# P-OV-07

**Behavior:** `org.gnome.mutter overlay-key` rebinds or disables the lone-key overview trigger (#1191)

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-OVERLAY-KEY
- cargo:overlay_key_follows_mutters_parse_and_rebinds_live
- cargo:lone_super_tap_toggles
- cargo:lone_super_tap_follows_the_chosen_action_and_combos_stay_shortcuts
- cargo:the_choice_is_the_overview_until_the_key_says_switchblade
- cargo:auto_maximize_overlay_key_and_startup_sequence_survive_the_wire
- cargo:auto_maximize_and_overlay_key_are_read_from_org_gnome_mutter
- proof:S-RUNA-EFFECTS

**Evidence:**

mutter 51 `prefs.c:61,423-427,1474-1526`;
live through InputSettings (0.53) into `TriggerState`, resolved against the current keymap;
state file `multitasking.overlay_key(s)`.
Nested proof G-OVERLAY-KEY: with `'Super_R'` a Super_L tap leaves the overview closed and Super_R toggles it, `''` disables both, the reset restores Super_L
In a headless Runa session: another key opens the overview, or none does (S-RUNA-EFFECTS, `runa/effects`).

Tuna extension (#4136): `org.tuna.shell.keyboard super-tap-action` (`overview`, the default, or `switchblade`) is what a lone tap does.
Runa sends it as the `super_tap_action` feature; on `switchblade` the compositor asks the shell, by `super_tap_launcher`, to start `switchblade`. Super with another key is unchanged.
State file `multitasking.super_tap_action`; S-RUNA-EFFECTS taps with each choice and with Super+V.
