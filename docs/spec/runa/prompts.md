# Runa Tuna: passwords and permission

How other programs ask the user something: an administrator's password (polkit), the password of a
network, a keyring's password, and whether an app may use the location or the shell's shortcuts.

Built as part of the proof of concept. **Nobody has reviewed it for security; it needs that before
it is used on `main` or in a session that matters**
([#2568](https://github.com/tuna-os/tuna-desktop/issues/2568)).

## Who does what

Runa checks no password and stores none. The GTK shell's own services do the asking, and both
shells run the same files for it, from `crates/shell-gtk/src`. On this branch they were separated
from the GTK windows, which are now in files of their own:

| Service | Asks for | Who checks the answer | GTK's window |
|---|---|---|---|
| `polkit.rs` | An administrator's right | polkit's helper, with PAM | `polkit_dialog.rs` |
| `network_agent.rs`, `network_secrets.rs` | Network passwords | NetworkManager; `secret-tool` stores them | `network_dialog.rs` |
| `keyring_prompter.rs`, `keyring_exchange.rs` | A keyring's password, a new one, yes or no | The keyring; the answer goes to it encrypted | `keyring_dialog.rs` |
| `location.rs` | The location | The user; the portal's permission store remembers | `consent_window.rs` |
| `shortcut_consent.rs` | The shell's shortcuts | The user; the compositor grants | `consent_window.rs` |

Runa's part:

| Where | What |
|---|---|
| `runa/src/prompts.rs` | The open questions, on the session thread; takes each answer to the service that asked |
| `runa/src/prompt.rs` | The dialog with fields. What is typed is only here until it is sent |
| `runa/src/dialogs.rs` | Permission uses the dialog that logging out uses |

`main` has since changed `polkit.rs`: while the session is locked, a parent's approval of more
screen time shows on the lock screen, and other requests wait. This branch still has the version
before that, so the split has to be done again on the new one before any of this goes further.

## What must hold

| | Checked by |
|---|---|
| 1. An answer reaches only the question it was typed for. Every question has a number of its own | `prompts.rs`'s tests |
| 2. A new question never takes the keys from one that is being answered: the oldest shows first | `prompts.rs`'s tests |
| 3. Nothing typed or stored is in `Session`, the log or the accessibility tree | `runa/prompts`, `tests.rs` |
| 4. No question shows while the session is locked, and what was typed before is gone after | `runa/prompts` for the first, `tests.rs` for the second. Locking over an open question was not tried in a session |
| 5. A keyring's password can't be read on the bus, nor asked for in another program's name | `runa/prompts`, with the GTK shell's stand-in |
| 6. Permission is never the default: Enter and Escape deny | `runa/prompts` |
| 7. `disable-show-password` hides the button that shows what is typed, here and on the lock screen | `tests.rs` |

`runa/prompts` has stand-ins for polkit, NetworkManager, GeoClue and a keyring ask, on buses of
their own. The real ones were not tried, and neither were Orca, VPN
plugins, smart cards, and picking a new network with a password in quick settings.

Rune wipes the fields' text when it goes. Copies on the way to a service are only partly wiped.

The shell's shortcuts, and so Super+L, do nothing while a question is open. That is the
compositor's rule for windows that take all keys, in both shells.

## Not there

- The user's picture; the disc stays a symbol
- Clipboard history and the list of windows ask for permission too, in the GTK shell. Runa has
  neither, so nothing asks
- What the portals ask, such as sharing the screen, is not the shell's to draw

## Check release builds

The checks in `runa/prompts` have to run on a release build as well. On 2026-12-24 one granted an app
the location (with accuracy 0) after "Deny": Rust 1.97 to 1.99.1 (LLVM 22 to 23.1.1) loses the
comparison with 0 after `if level == 0 { 0 } else { level.min(max) }`. `clamp_accuracy` in
`crates/shell-gtk/src/location.rs` no longer has that shape, and `runa-gpu.yml` runs the checks on
the release build.
