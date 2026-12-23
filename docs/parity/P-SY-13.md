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

**Evidence:**

Implemented in #1062 (`crates/compositor/src/mutter/input_capture.rs`, `capture_eis.rs`) following mutter 51 `meta-input-capture*.c`;
private-bus tests use a real reis receiver.
Capture is wired on the DRM input path only and was never run with the real portal and an Input Leap/Deskflow client;
the local cursor is hidden while a session is active;
the capture-session clipboard and keymap updates during a connection are not implemented.
([#1040](https://github.com/tuna-os/tuna-desktop/issues/1040))
