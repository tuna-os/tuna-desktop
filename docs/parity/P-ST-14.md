# P-ST-14

**Behavior:** Lowest screen brightness (Tuna opt-in; GNOME 51's floor is Mutter's max(1, max_brightness / 100), or 0 on raw backlights with fewer than 99 steps)

**Status:** partial

**Owner:** Tuna-only, off by default; GNOME 51 has no such setting (owner: shell)

**Tests:**

- proof:G-BRIGHTNESS-FLOOR
- cargo:floors_follow_gnome_then_lower_to_one_then_zero
- cargo:slider_zero_and_keys_reach_each_floor
- cargo:user_zero_is_refused_unless_the_floor_allows_it
- cargo:dimming_and_auto_never_go_black_implicitly
- cargo:a_rising_floor_lifts_black_and_does_not_drop_back
- cargo:brightness_value_reaches_each_floor_and_steps_back_up

**Evidence:**

`org.tuna.shell.brightness` `floor` (#1650): `gnome` (default, GNOME's floor), `minimum` (raw 1), `off` (raw 0).
The slider's 0 %, brightness-down and Cycle reach the floor;
the step size follows the floor's range, so one step up from 0 lights the panel again;
changing the key applies at once.
Idle dimming and automatic brightness never go below `minimum` unless the user's own level is lower;
locking lifts the panel to GNOME's floor (and it stays there after unlock), a clean shell exit does too, so the lock and login screens are never black.
Rules and hardware risk in [brightness-contract.md](../brightness-contract.md#opt-in-lower-floor).
G-BRIGHTNESS-FLOOR drives the keys, dimming and the live key against the synthetic raw fixture;
no physical panel (#1049)
