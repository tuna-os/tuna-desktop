# P-SY-11

**Behavior:** Clipboard contents stay pasteable after the copying app closes

**Status:** pass (nested)

**Owner:** —

**Tests:**

- proof:G-CLIPBOARD-PERSIST
- cargo:clipboard_survives_owner_disconnect
- cargo:clipboard_survives_owner_null_selection
- cargo:retained_clipboard_keeps_the_most_preferred_type
- cargo:new_client_selection_replaces_retained_copy
- cargo:unsupported_clipboard_type_is_not_retained

**Evidence:**

Implemented in #1056 (`crates/compositor/src/clipboard_manager.rs`) following mutter 51 `meta-clipboard-manager.c`: the most preferred supported type is copied (text 4 MiB, images 200 MiB) and served after the owner clears, destroys its source or quits.
Proven with socketpair Wayland clients and, nested and in the installed-package run of the GTK shell proof, with real GTK apps (`scripts/lib/tuna-clipboard-proof.sh`): text copied by an app that is then killed and an image copied by one that closes both paste in a separate app, and a new owner replaces them.
A RemoteDesktop session's selection is not copied (recorded divergence).
([#1207](https://github.com/tuna-os/tuna-desktop/issues/1207))
