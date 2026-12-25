# Keyboard input aids

The GTK accessibility menu persists Sticky, Slow, Bounce, and Mouse Keys
in `org.gnome.desktop.a11y.keyboard`. GTK now sends that schema's aid
settings with the seat settings. The compositor filters local DRM and
nested backend events before shortcuts, lock input, and client delivery.
Remote desktop injection keeps its existing input path.

This restores the state machine and GTK confirmation from PR #549 to the
current runtime. Control protocol 0.34 appends the aid settings and toggle
notification. The integration coordinator must reconcile the reserved 0.33
cursor fields before qualifying a combined candidate; both peers ship together.

Aid roles come from the configured active-layout base keysym, including
modifier remaps. Physical keycodes identify held keys and delivered events;
their physical location does not determine whether they are a modifier or
keypad aid. ISO Level 3 Shift is not treated as a Sticky Keys modifier.
Before lock engagement and successful unlock, pending Slow Keys and Shift
timers are cancelled, retained synthetic modifier/button presses are released
to their current owner, and Mouse Keys movement stops. The same reset runs before keymap/options
replacement and input-source changes, while the old map is still active.
Repeat and unrelated preference updates keep the current map and holds. Settings continue to
apply to fresh input after the ownership change. State summaries expose no
key identities and are null while locked.

The reference is [Mutter 51 keyboard accessibility](https://gitlab.gnome.org/GNOME/mutter/-/blob/51.0/src/backends/native/meta-keyboard-a11y.c).
Its seat filter uses keysyms for modifier and keypad roles and processes
Sticky, Slow, Bounce, Toggle, Mouse Keys, and Shift shortcuts. Settings
timeout fields remain ignored, matching the original implementation's scope.

Mouse Keys deviates from Mutter 51 in one way, on purpose. Mutter's
`handle_mousekeys_press` calls `stop_mousekeys_move` on every press that is not
synthetic, and the seat's own autorepeat presses are not. Once a held keypad key
starts to repeat, each repeat restarts the acceleration and the pointer moves
1 px per repeat. Tuna Desktop uses the same acceleration curve but keeps
accelerating while the key is held, as `mousekeys-accel-time` describes. The
paired comparison (`scripts/lib/vm_input_aids.py compare`) accepts exactly this
difference, reported as `PASS (explained: …)`: GNOME's path must speed up over
its first steps and then move 1 px or less for at least five steps, and every
other step must match. Any other difference fails ci.yml's
`native-reference-context` job, which runs on main and not on pull requests.
[Run 51465574688](https://github.com/tuna-os/tuna-desktop/actions/runs/51465574688)
on main (b63c0b1cf) recorded the explained PASS, with this as the only
difference; [P-A11Y-04](../parity/P-A11Y-04.md) cites it.

The retained real nested input proof gates are G-A11Y-STICKY,
G-A11Y-SHORTCUTS, G-A11Y-SLOW, G-A11Y-BOUNCE, and G-A11Y-MOUSEKEYS.
G-A11Y-KEYMAP checks a real GTK Control latch across repeat changes, release
on live map replacement, and a configured physical Caps-to-Control chord.
Focused regressions cover configured roles, remapped modifier locations,
nonmodifier replacements, and cancellation/release on lock ownership changes.

On the installed image, V-A11Y-STICKY, V-A11Y-SLOW, V-A11Y-BOUNCE,
V-A11Y-TOGGLE and V-A11Y-MOUSEKEYS drive the five aids in a DRM session through
QEMU's emulated keyboard ([vm-lifecycle.md](../vm-lifecycle.md)); the `marlin-vm`
job that runs them succeeded in the same run 51465574688. The run as a whole
failed in other jobs. The shortcuts that switch the aids are proven only nested.
Not qualified: audible beeps, physical keyboards, AltGr/Level3 on hardware and
keyboard LEDs (post-v1, [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049)),
every XKB option, XWayland, or rendered GNOME parity.
