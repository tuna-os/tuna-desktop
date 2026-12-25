# Runa Tuna: lock screen

Built as part of the proof of concept. **Nobody has reviewed it for security; it needs that before
it is used on `main` or in a session that matters**
([#2567](https://github.com/tuna-os/tuna-desktop/issues/2567)). Until then, typing passwords into
Rune is allowed in nested and headless sessions only, as an experiment.

## Who does what

The compositor owns the lock, as it does with the GTK shell. It locks when idle, on request, on the
lock key and before suspend, it checks the password with PAM, and only it decides that the session
is unlocked. Runa draws the screen and passes on what is typed:

| Where | What |
|---|---|
| `runa/src/lock.rs` | The clock, the question, and one `ext-session-lock-v1` surface for each monitor, through Rune's client |
| `runa/src/auth.rs` | The questions, answers and messages, on the session thread: the crate `tuna-auth-prompt`, which the GTK shell and the login screen use too |
| `runa/src/shield.rs` | What is in the place of the question once the time a parent allows is up, and a parent's approval of more |

The field is Rune's `SecretInput`, except for a question whose answer may be seen. It starts empty
when that changes, so that nothing typed masked is shown. An answer is moved out of the field, which
is empty then, and goes to the session thread as an `Answer`, over a channel of its own and after
the commands that wait. From there it goes to the compositor's socket, if a question is still open.
It is never in `Session` or `Cmd`, and it prints as redacted. [prompts.md](prompts.md) says more
about its type.

## What must hold

| | Checked by |
|---|---|
| 1. If the shell crashes, stalls or can't draw, the session stays locked and shows nothing of it | `runa/locks` kills it, and checks that the next one stays. It also stops it before the idle lock and over the question. A shell that hangs ends itself after about 30 seconds, except when the whole process is stopped. Losing the GPU is not tried |
| 2. Only the process the compositor started can lock or unlock | The compositor; unchanged, and not tried with Runa |
| 3. The password is never logged, never in `Session`, never in the accessibility tree | `runa/locks`, `tests.rs` |
| 4. Every monitor is covered, also one that is plugged in while locked | `runa/lock-monitors`, under sway, and `lock.rs`'s tests. Not tried with Tuna's own compositor, which has one monitor when it is a window. Past eight, one stays blank |
| 5. It works with a screen reader, the on-screen keyboard and other keyboard layouts | Names and roles are there. `runa/methods` types a password with another layout, and with an [input method](prompts.md#input-methods) that is not to get it. Orca was not tried, and the on-screen keyboard does not come here |
| 6. While the time a parent allows is up, nothing unlocks: no password leaves the lock screen, and the compositor would refuse the right one | `runa/parent`; `auth.rs`'s and `tests.rs`'s tests; for the compositor, `auth_owner_runtime.rs` |

`runa/locks` runs a session with a password of its own (libpam-wrapper) and tries a wrong
password, none, shortcuts, a shell that is stopped or killed, and the right one, with an app behind
the lock that would see what is typed.

Rune wipes the field's text when it goes, and the compositor wipes what it read from the socket.
The shell's type for it is wiped too. `Auth::answer` makes the one `String` that `tuna-auth-prompt`
and the socket's client take: it is wiped once it is sent, and also when the question is cancelled
while it waits.

## When it locks

GNOME's settings decide, and Runa passes them on as the GTK shell does, with the same code:

- `idle-delay`, `lock-enabled` and `lock-delay` as the idle time (`idle_lock.rs`)
- `org.gnome.ScreenSaver` for other programs, such as GNOME's settings daemon, which also blanks the
  screen when it says that the session is locked (`screensaver.rs`)
- An administrator's `disable-lock-screen`: then nothing locks and the button is gone.
  `disable-log-out` does the same for logging out, restarting and powering off. Both are followed
  while the session runs. `disable-user-switching` takes [Switch User…](surfaces.md#leaving) out of
  the power menu

`runa/policy` checks these. The compositor locks on the lock key itself, whichever program has it.

## The time a parent allows

With malcontent's limits for a child's account the session locks when the time is up
(`crates/shell-gtk/src/malcontent.rs` and `wellbeing.rs`, the GTK shell's files). The compositor is
told, and unlocks for nobody until it hears that the limit has ended. Losing malcontent, or the shell,
doesn't end it. A shell that has just started tells the compositor nothing before it knows better.

The lock screen has GNOME's shield in the place of the question. It takes no text and no Enter, so a
password typed blindly goes nowhere. Its button, Ignore, never gets the keys by itself. It has
malcontent ask a parent for more time, and malcontent asks polkit. That one question of polkit's
(`org.freedesktop.Malcontent.SessionLimits.Extend`) shows on the lock screen, in
[its own dialog](prompts.md); all others wait for the unlock. Answering it unlocks nothing: the limit
ends when malcontent says so, and then the password is asked for as always.

`runa/parent` tries it with stand-ins for malcontent, AccountsService and polkit: the right password,
Enter, a shell that is killed, malcontent gone, the child's own password for the parent's, and a
parent's no. The real ones were not tried, nor was a computer with logind.

## After a crash

The compositor starts the shell again, locked. A shell that has drawn nothing for 20 seconds stops,
so that the GTK shell can take over (`runa/src/guard.rs`). A locked session shows no top bar, so
there a lock screen counts as well. Before that did, one crash while locked used up all restarts in
under two minutes, and no password could unlock the session.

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

Passwords for other programs are in [prompts.md](prompts.md).
