# Runa Tuna: lock screen

Built, the default by the owner's decision of 2026-12-26 ([ADR 0027](../../adr/0027-rune-shell.md#the-switch)), and reviewed for security by an agent on 2026-12-25
([what it found](../../adr/0025-runa-lock-screen.md#what-the-review-found)). The owner approved
real passwords in real login sessions on 2026-12-29
([sign-off](../../adr/0024-runa-polkit-keyring-consent.md#real-logins-and-credentials-2026-12-29)). The tests still use test credentials only,
in nested and headless sessions and in a virtual
machine that is thrown away afterwards ([#3197](https://github.com/tuna-os/tuna-desktop/issues/3197)).

## Who does what

The compositor owns the lock, as it does with the GTK shell. It locks when idle, on request, on the
lock key and before suspend, it checks the password with PAM, and only it decides that the session
is unlocked. Runa draws the screen and passes on what is typed:

| Where | What |
|---|---|
| `runa/src/lock.rs` | The clock, the question, and one `ext-session-lock-v1` surface for each monitor, through Rune's client |
| `lock_options.rs` | Login Options, and the steps that aren't typed: a list, a button, web login |
| `lock_notices.rs` | Notifications and players: only what the settings let everybody see gets there |
| `lock_bar.rs` | The battery, the network and the like, the menus of the bar, and the question before a restart |
| `lock_swipe.rs` | Pulling the clock away, and back |
| `lock_keys.rs` | The on-screen keyboard of the lock screen |
| `runa/src/auth.rs` | The questions, answers and messages, on the session thread: the crate `tuna-auth-prompt`, which the GTK shell and the login screen use too |
| `runa/src/shield.rs` | What is in the place of the question once the time a parent allows is up, and a parent's approval of more |

The rules are the GTK shell's own files where it has them apart from its widgets
(`lock_curtain_rules.rs`, `end_session.rs`, `tuna-osk`, `tuna-auth-prompt`). Nothing can open over a
lock surface, so menus and dialogs are drawn in it. What isn't shown is not in its tree: it takes no
clicks, no keys, and no screen reader finds it.

The field is Rune's `SecretInput`, except for a question whose answer may be seen. It starts empty
when that changes, so that nothing typed masked is shown. An answer is moved out of the field, which
is empty then, and goes to the session thread as an `Answer`, over a channel of its own and after
the commands that wait. From there it goes to the compositor's socket, if a question is still open.
It is never in `Session` or `Cmd`, and it prints as redacted. [prompts.md](prompts.md) says more
about its type.

## What must hold

| | Checked by |
|---|---|
| 1. If the shell crashes, stalls or can't draw, the session stays locked and shows nothing of it | `runa/locks` kills it, and checks that the next one stays. It also stops it before the idle lock and over the question. A shell that hangs, or whose lock screen can't be drawn on any monitor, as after losing the GPU, ends itself after about 30 seconds, and one that could not follow a lock after a minute (`guard.rs` and `lock.rs`, with tests of the counting only). Not when the whole process is stopped: then the last picture stays, takes no password and unlocks nothing |
| 2. Only the process the compositor started can lock or unlock | The compositor: `session_lock_protocol.rs` and `session_lock.rs`'s tests, with stand-ins |
| 3. The password is never logged, never in `Session`, never in the accessibility tree | `runa/locks`, `tests.rs` |
| 4. Every monitor is covered, also one that is plugged in while locked | `runa/lock-monitors`, under sway, and `lock.rs`'s tests. `runa/vm/drive` plugs one in, turns, rescales and unplugs with Tuna's own compositor. Past eight, one stays blank. A turned or rescaled monitor gets a new size (`session_lock_protocol.rs`). The primary monitor's lock screen has the keys, or another one's while that has none |
| 5. It works with a screen reader, the on-screen keyboard and other keyboard layouts | Names and roles are there. `runa/methods` types a password with another layout, and with an [input method](prompts.md#input-methods) that is not to get it. `runa/lock-parts` types the password on the on-screen keyboard. `runa/vm/drive` has Orca read the question and that a password was wrong, and searches what it said for what was typed |
| 6. While the time a parent allows is up, nothing unlocks: no password leaves the lock screen, and the compositor would refuse the right one | `runa/parent`; `auth.rs`'s and `tests.rs`'s tests; for the compositor, `auth_owner_runtime.rs` |
| 7. Only what the settings allow shows of notifications and players | `runa/lock-parts` switches each setting while locked. The session thread takes `NotificationCenter::lock_screen` and nothing else, and a notification prints as redacted |
| 8. Without the password one can only do what the settings allow: suspend, use a player that shows, change the layout or an accessibility switch, and restart or power off with `restart-enabled` | `may_while_locked` in `core.rs` names what may happen, and checks what ends the session or reaches a player again when it is chosen; everything else waits; `runa/lock-parts` takes the permission away while the question is up |

`runa/lock-options` goes through every other way to log in, each right, wrong and cancelled: a second
step, a fingerprint, a smart card with its list, web login, a passkey. They are the GTK shell's cases
(`scripts/tuna-lock-auth-proof`), with its stand-ins for GDM, SSSD, fprintd and the card.
`runa/locks` runs a session with a password of its own (libpam-wrapper) and tries a wrong
password, none, shortcuts, a shell that is stopped or killed, and the right one, with an app behind
the lock that would see what is typed.

Rune wipes the field's text when it goes, and the compositor wipes what it read from the socket.
The shell's type for it is wiped too. `Auth::answer` makes the one `String` that `tuna-auth-prompt`
and the socket's client take: it is wiped once it is sent, and also when the question is cancelled
while it waits.

## On an installed system

`runa/vm/drive` uses Runa on an installed Tuna system in a virtual machine, with the real GDM, PAM,
logind, polkit, malcontent, fprintd and Orca. The `marlin-vm-runa` leg of `ci.yml` runs it, and the
parity ledger reads its result. It first uses the rest of the desktop: the top bar, the overview, the
search, the app grid, the menus, notifications and workspaces, and at the end it logs out, restarts
and powers off. Each step is a `V-RUNA-*` line in its `assertions.txt`. The accounts exist only there,
with random passwords. While locked:

- a wrong password is refused, and the right one is taken by GDM's own worker
- Runa is killed, comes back locked, and unlocks
- after suspend, by the menu and by the lid, no picture shows anything of the app behind the lock
- a finger unlocks through GDM and pam_fprintd, and another finger doesn't
- a [security key](../../login-passkeys.md) unlocks with its PIN and a touch, through GDM and pam_u2f. A wrong
  PIN, the PIN without a touch, and no key don't. It is then used to log in at GDM's login screen
- Switch User goes to GDM and back into the same session
- no password is in the journal or in any program's arguments

`runa/vm/drive --smartcard`, on the `marlin-vm-smartcard-runa` leg, unlocks with a real sssd and an
emulated smart card: a wrong PIN stays locked, and the card's PIN unlocks.

The lid, the fingerprint reader and the security key are made up there, and there is one account more, but nobody logs
in with it. Losing the GPU while locked is only tried on a made-up card (`runa/card`). None of this has
run on a real computer.

## When it locks

GNOME's settings decide, and Runa passes them on as the GTK shell does, with the same code:

- `idle-delay`, `lock-enabled` and `lock-delay` as the idle time (`idle_lock.rs`)
- `org.gnome.ScreenSaver` for other programs, such as GNOME's settings daemon, which also blanks the
  screen when it says that the session is locked (`screensaver.rs`)
- An administrator's `disable-lock-screen`: then nothing locks, sleep included, and the button is
  gone. Two exceptions: the time a parent allows, since the key is the child's own to set, and a
  session that is locked already keeps its lock screen.
  `disable-log-out` does the same for logging out, restarting and powering off. Both are followed
  while the session runs. `disable-user-switching` takes [Switch User…](surfaces.md#leaving) out of
  the power menu and "Log in as another user" from under the question. That button stops the question
  and asks logind or GDM for the login screen. It neither locks nor unlocks

`runa/policy` checks these. The compositor locks on the lock key itself, whichever program has it,
and also while no shell runs (`runa/locks`).

## The time a parent allows

With malcontent's limits for a child's account the session locks when the time is up
(`crates/shell-common/src/malcontent.rs` and `wellbeing.rs`, the GTK shell's files). The compositor is
told, and unlocks for nobody until it hears that the limit has ended. Losing malcontent, or the shell,
doesn't end it. A shell that has just started tells the compositor nothing before it knows better.

The lock screen has GNOME's shield in the place of the question. It takes no text and no Enter, so a
password typed blindly goes nowhere. Its button, Ignore, never gets the keys by itself. It has
malcontent ask a parent for more time, and malcontent asks polkit. That one question of polkit's
(`org.freedesktop.Malcontent.SessionLimits.Extend`) shows on the lock screen, in
[its own dialog](prompts.md); all others wait for the unlock. Answering it unlocks nothing: the limit
ends when malcontent says so, and then the password is asked for as always.

`runa/parent` tries it with stand-ins for malcontent, AccountsService and polkit: the right password,
Enter, a shell that is killed, malcontent gone, the child's own password for the parent's, a parent
who types on the on-screen keyboard, and a parent's no. `runa/vm/drive` has the real malcontent lock the session when the time is up, and a
parent give more through the real polkit.

## After a crash

The compositor starts the shell again, locked. A shell that has drawn nothing for 20 seconds stops,
so that the GTK shell can take over (`runa/src/guard.rs`). A locked session shows no top bar, so
there a lock screen counts as well. Before that did, one crash while locked used up all restarts in
under two minutes, and no password could unlock the session.

## What is on it

- **Login Options**, with more than one way to log in, beside "Log in as another user". Another way
  gets nothing of what was typed for the last. Beside the question it says that a finger does it too.
- **Notifications** of each app, by `show-in-lock-screen`, the app's own `enable` and
  `show-in-lock-screen`, and with their text only by `details-in-lock-screen`; critical ones say
  nothing more. Clicking one only brings the question, as a click beside it. A new one lights a dark
  screen, unless `show-banners` is off. They push the clock up as far as GNOME does, then scroll.
- **Players** that may show there, with Previous, Play and Next.
- **The bar** with the accessibility menu, the keyboard layout, network, airplane mode, volume, what
  records the screen or uses the microphone or camera,
  battery and the power button, which has Suspend, and Restart… and Power Off… by `restart-enabled`
  and `disable-log-out`.
- **The clock** goes with a key, a click, the wheel, a touchpad or a finger, and comes back the same
  way. The question under it is a picture until the clock is gone. The hint is another one for
  touch screens and for smart cards.
- **Caps Lock** warns under a masked field.
- **The on-screen keyboard**, with its setting or on a touch screen. The lock screen draws it and it
  edits the lock screen's field directly: the compositor and IBus hear of nothing, and there are no
  suggestions, no emoji. While a parent is asked for more time it edits that question's field
  instead, and its language key goes to the next layout, as the menu is out of reach.

Where it differs from the GTK shell:

- The question to restart or log out that a program opened before the lock only shows on the lock
  screen where one may end the session from there. Its countdown waits until it can be seen.
- That question names neither the apps that are open nor who else is signed in.
- The hint comes four seconds after the clock, however the pointer moves.
- The bar has no names of networks.
- A touchpad pulls with two fingers, not with three: layer surfaces get no gestures of three.

## Not there

- Texts that GNOME doesn't have are in English

## To decide

- Is Rune's own `ext-session-lock-v1` client good enough, or does a small separate program draw
  the lock screen for both shells?
- What happens without a Vulkan driver? Rune can't draw then: the session stays locked, and
  nothing on the screen can unlock it.

Passwords for other programs are in [prompts.md](prompts.md).
