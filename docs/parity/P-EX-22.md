# P-EX-22

**Behavior:** Extension API `copy-secret` (Tuna extension beyond GNOME 51, whose extensions write the clipboard whenever they like): after the user chose something of an extension's, it puts one secret on the clipboard, which is marked as a secret, is kept out of the clipboard history and goes after 30 seconds

**Status:** pass (nested)

**Owner:** Deliberate addition for password managers in the overview. Owner: shell

**Tests:**

- proof:G-RUNA-EXTENSION-SECRET
- cargo:a_secret_is_copied_once_for_each_choice_the_user_makes
- cargo:a_secret_never_reaches_a_log_and_needs_its_capability
- cargo:a_secret_round_trips_within_its_bounds_and_prints_without_its_text
- cargo:a_secret_from_the_shell_is_pasted_and_goes_again

**Evidence:**

The broker session accepts one copy for each choice, within 180 s (`crates/extension/src/broker.rs`), and the compositor owns the selection and ends it (`crates/compositor/src/clipboard_manager.rs`, `State::copy_secret`), for Wayland and X11 programs.
In a headless Runa session (`runa/extensions`) the sample extension's search result is chosen, a window then pastes the secret and sees KDE's password manager hint, a second secret for that choice is not there, and the clipboard is empty after 30 seconds.
The GTK shell passes it on the same way and has no nested proof for it.
[docs/extensions.md](../extensions.md#copying-a-secret), [security-model.md](../security-model.md#extension-secrets)
