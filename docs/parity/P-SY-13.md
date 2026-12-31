# P-SY-13

**Behavior:** InputCapture portal backend (org.gnome.Mutter.InputCapture)

**Status:** partial

**Owner:** —

**Tests:**

- cargo:barriers_validate_as_mutters_check_barrier
- cargo:router_captures_from_the_crossing_until_release
- cargo:lock_and_pointer_constraints_never_capture
- cargo:only_the_installed_portal_may_create_input_capture_sessions
- cargo:an_input_capture_session_follows_mutter_from_barrier_to_release
- cargo:a_captured_keyboard_follows_the_layouts
- cargo:an_input_capture_session_shares_the_clipboard_with_its_owner_only

**Evidence:**

Implemented in #1062 (`crates/compositor/src/mutter/input_capture.rs`, `capture_eis.rs`) following mutter 51 `meta-input-capture*.c`;
private-bus tests use a real reis receiver.
Capture is wired on the DRM input path only and was never run with the real portal and an Input Leap/Deskflow client;
the local cursor is hidden while a session is active;
the session has mutter's clipboard (`org.gnome.Mutter.Clipboard`), and the captured keyboard is replaced when the layouts change during a connection.
([#1040](https://github.com/tuna-os/tuna-desktop/issues/1040))
