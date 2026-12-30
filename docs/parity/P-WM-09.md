# P-WM-09

**Behavior:** The full GNOME window-manager shortcut list and focus policy (focus mode, auto-raise, raise on click, mouse-button modifier)

**Status:** pass

**Owner:** —

**Tests:**

- proof:G-WM-KEYS
- proof:G-WINDOW-MENU
- proof:G-CYCLE-KEYS
- proof:G-WINDOW-SWITCHER
- proof:G-WM-REBIND
- proof:G-PANEL-FOCUS
- cargo:workspace_targets_resolve_like_mutter
- cargo:gnome_51_defaults_without_the_schema
- proof:G-FOCUS-SLOPPY
- proof:G-FOCUS-STICKY
- proof:G-FOCUS-AUTORAISE
- proof:G-FOCUS-MOUSE
- proof:G-FOCUS-RAISE-ON-CLICK
- proof:G-FOCUS-MODIFIER
- proof:G-FOCUS-NEW-WINDOWS
- proof:V-FOCUS-MODES
- proof:V-FOCUS-CLICK
- proof:V-FOCUS-X11
- proof:V-FOCUS-PERSIST
- cargo:sloppy_focus_follows_enter_without_raising_and_keeps_focus_on_the_desktop
- cargo:mouse_focus_unfocuses_when_the_pointer_reaches_no_window
- cargo:pointer_rest_focuses_only_once_the_pointer_stops
- cargo:auto_raise_raises_after_its_delay_only_under_the_pointer
- cargo:strict_focus_new_windows_maps_unrelated_windows_inactive_beneath_the_focus_window
- cargo:strict_focus_new_windows_places_a_window_clear_of_the_focus_window_at_its_first_size
- cargo:strict_focus_new_windows_denies_focus_with_no_focus_window
- cargo:raise_on_click_off_focuses_without_raising_and_still_delivers
- cargo:short_modifier_grab_raises_at_release_without_raise_on_click
- cargo:activation_focus_stays_until_the_pointer_travels_fifty_pixels
- cargo:token_activation_raises_only_with_raise_on_click
- cargo:mouse_button_modifier_moves_the_drag_to_its_key
- cargo:modifier_resize_and_menu_buttons_follow_resize_with_right_button
- cargo:modifier_parses_like_meta_parse_modifier
- cargo:actual_gio_watch_delivers_live_focus_mode_changes_on_the_owned_context
- proof:G-WM-KEYS-PARITY
- proof:G-WM-KEYS-NUMBERED
- proof:G-WM-KEYS-NUMBERED-ALL
- proof:G-WM-KEYS-PLACE
- proof:G-WM-KEYS-STACK
- proof:D-WM-KEYS-MONITOR
- proof:D-WM-KEYS-MONITOR-STACKED
- proof:V-WM-KEYS
- cargo:toggle_sticky_twice_ends_on_the_workspace_in_view
- proof:G-EXT-RESTORE
- cargo:every_gnome_51_keybinding_is_grabbed_with_gnome_51s_defaults
- cargo:every_unregistered_wm_key_has_a_recorded_compatibility_decision
- proof:G-SCROLL-WS-VERTICAL
- cargo:up_and_down_workspace_keys_act_in_scroll_mode_only
- cargo:up_and_down_workspace_keys_use_the_users_accelerators
- cargo:show_desktop_hides_the_workspace_and_brings_it_back_in_order
- cargo:show_desktop_keeps_hidden_windows_hidden_and_activation_ends_it
- cargo:fullscreen_raise_and_lower_keys_follow_mutter
- cargo:partial_maximize_and_move_to_place_use_the_work_area
- cargo:move_to_monitor_follows_the_neighbouring_output
- cargo:move_to_monitor_follows_vertically_stacked_outputs
- cargo:tiling_shells_cleared_keys_come_back_once
- cargo:a_key_the_user_changed_is_left_alone_and_recorded

**Evidence:**

Listed accelerators and the six switch/cycle bindings work (Alt+Space, Alt+F10, Super+End/Home, window cycling, switch-panels and live rebinding are proven in the nested GTK shell);
G-WM-REBIND also disables `maximize` (the empty list: neither chord maximizes) and resets it (Super+Up maximizes again);
`switch-to-workspace-2`–`12`, `move-to-workspace-2`–`12`, `toggle-above` and `toggle-on-all-workspaces` are registered (GNOME's empty defaults, bound once the user sets them; cargo:numbered_workspaces_2_to_12_register_unbound_and_resolve_by_index);
of these `switch-to-workspace-2`, `move-to-workspace-2`, `toggle-above` and `toggle-on-all-workspaces` are bound, driven by real keys and reset in G-WM-KEYS-NUMBERED, their chords doing nothing before and after;
`switch-to-workspace-3`–`12` and `move-to-workspace-3`–`12` are each bound and driven by real keys on 12 fixed workspaces in G-WM-KEYS-NUMBERED-ALL, where with 4 workspaces the keys for the 12th do nothing;
`panel-main-menu` (legacy) and `set-spew-mark` (debug) are deliberately unsupported, with the reasons in [docs/keybinding-parity.md](../keybinding-parity.md#legacy-and-debug-keys) (cargo:every_unregistered_wm_key_has_a_recorded_compatibility_decision);
every other key of GNOME 51's `org.gnome.desktop.wm.keybindings` and `org.gnome.mutter.keybindings` is now grabbed with GNOME 51.1's defaults (cargo:every_gnome_51_keybinding_is_grabbed_with_gnome_51s_defaults compares against a dump of GNOME 51.1's session): `show-desktop` (Dakota binds Super+D) and a bound `toggle-fullscreen` are driven by real keys in G-WM-KEYS-PARITY;
`raise`, `lower`, `raise-or-lower` and `always-on-top` are each bound, driven by real keys and reset in G-WM-KEYS-STACK on two exactly overlapping GTK windows: `lower` puts the focused window at the bottom of the stack and `raise` on top, `raise-or-lower` lowers it from the top and raises it when covered, and `always-on-top` turns on and off (the gate reads the flag, not a later attempt to cover the window);
G-WM-KEYS-PLACE does the same for `maximize-vertically`/`-horizontally` (one axis fills the work area, a second press restores the window) and for all nine `move-to-corner-*`/`-side-*`/`-center` keys (the window lands at its place in the work area with its size kept, a side key keeping the other axis);
in both, the chords do nothing before binding and after reset;
`move-to-monitor-*` (Super+Shift+arrows, GNOME's defaults) is driven by a uinput keyboard over two side-by-side vkms outputs in D-WM-KEYS-MONITOR: left and right move a floating GTK window to the neighbouring output, wholly inside it at its size, and back, and each arrow with no output that way leaves it where it is;
D-WM-KEYS-MONITOR-STACKED puts the second output directly below the first and proves that `move-to-monitor-down` and `-up` move the window there and back (cargo:move_to_monitor_follows_vertically_stacked_outputs covers the same in the compositor, with a maximized window);
`cycle-panels` is grabbed and does nothing, and so are `switch-`/`move-to-workspace-up`/`-down` outside scroll mode, as in GNOME's one-row layout; in scroll mode, which stacks workspaces, they go to the previous and next one (#2004; cargo:up_and_down_workspace_keys_act_in_scroll_mode_only, G-SCROLL-WS-VERTICAL).
Mutter's `cancel-input-capture` is handled by the compositor at its default chord and ignores rebinding, as [docs/keybinding-parity.md](../keybinding-parity.md#mutter-orggnomemutterkeybindings) records.
Keys Tiling Shell or PaperWM cleared are put back once at session start (G-EXT-RESTORE).
Mutter's `switch-monitor` (Super+P, XF86Display; P-DS-05) and `rotate-monitor` (XF86RotateWindows; D-ROTATE-MONITOR) are grabbed too;
the per-binding table is [docs/keybinding-parity.md](../keybinding-parity.md).
Focus policy follows Mutter 51.0 (`src/core/display.c`, `window.c`, `prefs.c`, `meta-accel-parse.c`, `compositor/meta-window-drag.c`), read live by the compositor from `org.gnome.desktop.wm.preferences` on an owned GIO thread (`crates/compositor/src/wm_preferences.rs`, decisions in `focus_policy.rs`): focus-mode sloppy/mouse focus on enter without raising (mouse also unfocuses over the desktop and shell chrome), honoring `org.gnome.mutter focus-change-on-pointer-rest` (GNOME Shell's session default on when the schema is absent) and Mutter's 50 px sticky focus after an activation;
auto-raise after auto-raise-delay only in sloppy/mouse;
raise-on-click false focuses clicks and client (xdg-activation) activations without raising, grabs raise only when shorter than 8 px, shell activations still raise;
`focus-new-windows` strict gives a new window focus only when it is a transient of the focus window; any other maps unfocused, next in Alt+Tab, clear of the focus window where it fits and else just below it, demanding attention while they overlap (`window_state_on_map`, `meta_window_show`, `place.c`; G-FOCUS-NEW-WINDOWS). A launcher, which stands where GNOME has its overview, always takes focus, and the scrollable strip keeps its column order;
mouse-button-modifier selects the move/resize/menu modifier (Mod2/Mod3/Mod5 contribute nothing, a deliberate narrowing) and resize-with-right-button swaps resize and menu.
In the scrollable strip, sloppy and mouse focus scroll the view at most `org.tuna.shell.strip focus-follows-mouse-max-scroll` (P-WM-15), and mouse keeps focus over gaps.
G-FOCUS-STICKY proves sticky focus with real input: a window activated by Alt+Tab keeps focus while the pointer moves 20 px on another, which takes focus without being raised once the pointer has travelled 80 px.
Decision: the 25 ms pointer-rest timing is proven by cargo:pointer_rest_focuses_only_once_the_pointer_stops alone and gets no runtime gate, because a stalled runner would make a pointer that is still moving look rested, and the gate would flake.
The nested proof drives sloppy, auto-raise, mouse, raise-on-click and modifier changes live.
On the installed Marlin image, with the VM's own tablet and keyboard over two native GTK windows (`scripts/lib/vm_wm_gates.py`), V-FOCUS-MODES proves that hovering does nothing in click mode, that sloppy focuses without raising and keeps focus over the desktop, that auto-raise waits for its delay, and that mouse focus lets go over the desktop;
V-FOCUS-CLICK proves raise-on-click off and on, and that `mouse-button-modifier` `<Alt>` moves the window drag from Super to Alt;
V-FOCUS-X11 proves the same on two XWayland windows, the clicked one also taking the X server's input focus, and that `resize-with-right-button` makes a modifier+right-drag resize the window from its bottom-right corner instead of opening the window menu;
V-FOCUS-PERSIST proves that the six `org.gnome.desktop.wm.preferences` focus-policy keys keep non-default values over a real restart and that the next session's compositor reports them;
V-WM-KEYS proves that six chords do nothing until they are bound, and that `move-to-workspace-3`, `switch-to-workspace-3`, `switch-to-workspace-12`, `toggle-above`, `toggle-on-all-workspaces` and `show-desktop` then act on a GTK window, the last three undone by a second press.
On main at `ca4ed8747a52aa616ce11aed74a503447cbdfbe9`, in [run 51655383902](https://github.com/tuna-os/tuna-desktop/actions/runs/51655383902), the `hotplug` job (D-WM-KEYS-MONITOR and D-WM-KEYS-MONITOR-STACKED) and the `marlin-vm` job (the installed-image V-WM-KEYS and V-FOCUS-* gates) passed.
The `check` job passed.
`gtk-shell-shard (3)` ran G-WM-KEYS-PLACE and G-WM-KEYS-STACK and got past both.
The job then failed at a later, unrelated scrolling-tour gate.
The proof exits at the first failing gate, so both had passed.
The whole run was not green.
