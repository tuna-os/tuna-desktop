# P-WM-03

**Behavior:** Dynamic workspaces, Super+PgUp/PgDn switch, Shift moves window

**Status:** pass (nested)

**Owner:** —

**Tests:**

- proof:G-WS-POPUP
- cargo:dynamic_workspaces_end_with_one_empty
- cargo:super_page_keys_switch_and_shift_moves_focused
- journey:J-WS-NEXT
- proof:G-WORKSPACE-SLIDE
- cargo:a_key_switch_slides_both_workspaces_for_250_ms
- cargo:a_second_press_retargets_from_the_drawn_offset
- cargo:motion_off_switches_instantly_and_fade_crossfades_in_place
- cargo:the_pill_fades_over_100_ms_ease_out_quad
- cargo:the_pill_moves_between_dots_over_250_ms
- cargo:added_dots_scale_in_and_removed_dots_scale_out_over_500_ms
- proof:V-WORKSPACE-KEYS
- proof:V-RUNA-WORKSPACE-KEYS

**Evidence:**

GNOME's switch animation: both workspaces slide 250 ms ease-out-cubic as a render offset (no client reconfigure), a press mid-flight retargets from the drawn offset, animations off switch instantly (`crates/compositor/src/workspace_slide.rs`);
the switcher popup fades 100 ms and the Activities dots follow the switch and scale in/out over 500 ms (`crates/shell-gtk/src/ws_dots.rs`);
Native virtual Super+PageDown/PageUp and Tuna Desktop keys switch to workspace 1 and back;
frame 23-workspace-switched 0.0% off, null focus in the empty workspace on both sides;
recorded states in `docs/gnome-parity.md`;
on the installed Marlin image V-WORKSPACE-KEYS times the 250 ms slide (times the slow-down factor), checks the switcher popup and that Shift moves the window and follows it (`scripts/lib/vm_shell_gates.py`)
On the installed Marlin image: Super+Page Down and Up switch the workspace with Runa's key bindings (V-RUNA-WORKSPACE-KEYS, `runa/vm/drive`).
