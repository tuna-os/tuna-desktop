# Runa Tuna: lock screen

Built as part of the proof of concept. **Nobody has reviewed it for security; it needs that before
it is used on `main` or in a session that matters**
([#2567](https://github.com/tuna-os/tuna-desktop/issues/2567)).

## Who does what

The compositor owns the lock, as it does with the GTK shell. It locks after five idle minutes, on
request and before suspend, it checks the password with PAM, and only it decides that the session
is unlocked. Runa draws the screen and passes on what is typed:

| Where | What |
|---|---|
| `runa/src/lock.rs` | The clock, the question, and one `ext-session-lock-v1` surface for each monitor, through Rune's client |
| `runa/src/auth.rs` | The questions, answers and messages, on the session thread: the crate `tuna-auth-prompt`, which the GTK shell and the login screen use too |

An answer goes from the field to the session thread in `Cmd::Answer` and from there to the
compositor's socket. It is never in `Session`, and it prints as redacted.

## What must hold

| | Checked by |
|---|---|
| 1. If the shell crashes, stalls or can't draw, the session stays locked and shows nothing of it | `runa/locks` kills it. Stalling and failing to draw are not tried |
| 2. Only the process the compositor started can lock or unlock | The compositor; unchanged, and not tried with Runa |
| 3. The password is never logged, never in `Session`, never in the accessibility tree | `runa/locks`, `tests.rs` |
| 4. Every monitor is covered, also one that is plugged in while locked | Only the choice of surfaces, in `lock.rs`'s tests; two monitors were not tried. Past eight, one stays blank |
| 5. It works with a screen reader, the on-screen keyboard and other keyboard layouts | Names and roles are there. Orca and layouts were not tried, and Runa has no on-screen keyboard |

`runa/locks` runs a session with a password of its own (libpam-wrapper) and tries a wrong
password, none, shortcuts, a crash and the right one.

Rune wipes the field's text when it goes. The copies on the way to the compositor are not wiped,
as in the GTK shell.

## Not there

- The restart and power off menu (the icon is only a picture), Login Options, switching users
- Notifications and media controls, the battery, the Caps Lock warning
- Swiping the clock away, the hint for touch screens, the on-screen keyboard
- Web login. A list to choose from is drawn but was never tried, as smart cards and fingerprints
  weren't

## To decide

- Is Rune's own `ext-session-lock-v1` client good enough, or does a small separate program draw
  the lock screen for both shells?
- What happens without a Vulkan driver? Rune can't draw then: the session stays locked, and
  nothing on the screen can unlock it.
- How does this relate to [ADR 0010](../../adr/0010-same-uid-trusted-identity.md) and
  [ADR 0011](../../adr/0011-lock-auth-and-capture-grant-lifecycle.md), which are both still open?

polkit prompts, the keyring and consent dialogs are not built; they need the same kind of decision
([#2568](https://github.com/tuna-os/tuna-desktop/issues/2568)).
