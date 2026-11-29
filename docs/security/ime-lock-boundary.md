# Input-method keys at the lock boundary

`tuna-ibus-bridge` holds the seat's input-method keyboard grab for the whole
session, including on the lock screen. So every key the compositor routes
goes to the bridge first. The keys IBus does not take come back,
asynchronously, as `zwp_virtual_keyboard_v1` requests. Before this fix the
compositor delivered a returned key to whatever had keyboard focus when the
key came back, not to the surface it was routed to.

## The leak

If the lock ends while the bridge still holds a lock-screen key, that key
goes to the session's focused client. The session's own unlock is enough to
trigger this: PAM grants it from the password's Enter, and the Enter release
can still be in the bridge. An unlock that does not wait for the last typed
key is worse. Fingerprint or `loginctl unlock-session` can end the lock
while the bridge's IBus round trip still holds password characters. The
reverse also happened: session keys handed back after the lock engaged
typed into the lock screen.

The marlin-vm `V-ORCA-ACTIVATION` gate caught this in run 46261125907
(attempt 1). PAM granted the unlock 82 ms after the lock screen received
Return. Every other unlock in that run and its rerun took 40–74 ms. The QMP
Enter release, sent 80 ms after the press, reached the compositor while the
session was still locked. The compositor routed it into the bridge's grab,
and the bridge handed it back after `unlock_input` had given the keyboard
back to the session. The ordinary GTK probe client counted one key release.

## The rule

`crate::ime_returns` tags every key routed into the seat's keyboard with the
lock generation. `State::set_shortcut_inhibition_locked` advances the
generation at each lock and unlock. A key the bridge returns from another
generation is dropped. It never goes to the current focus. Matching follows
the bridge's in-order processing:

- A declined key comes back with the time it was received, and is matched
  exactly (key, direction, time). The keys routed before it are settled,
  because IBus consumed them.
- IBus's own `ForwardKeyEvent` keys carry the time of the key the bridge
  processed last, and are matched by time.
- A return that matches nothing is dropped while any key from the other
  generation is unsettled.

Within one generation, a returned key goes to the current focus. This is
Mutter 51's behaviour. `clutter_input_method_notify_key_event` re-injects a
declined key with `clutter_event_put`, and `meta_wayland_keyboard_broadcast_key`
then sends it to the focus current at that moment.

## Verification

`osk_ime_tests` drives a real bridge connection: an input-method grab plus a
virtual keyboard. The tests show:

- The CI timeline replays as a test. A lock-screen Enter release that the
  bridge returns after unlock does not reach the session client. Without
  the rule, the test fails the way the CI gate did.
- Password characters and IBus forwards still in flight at an unlock
  without Enter (fingerprint or logind) reach neither the session nor the
  lock screen.
- Session keys returned after the lock engaged do not type into the lock
  screen.
- After an ordinary focus change, a returned key goes to the new focus, as
  in Mutter.

The marlin-vm `V-ORCA-LOCK-PRIVACY` assertion inside `V-ORCA-ACTIVATION`
is unchanged. It remains the end-to-end check.
