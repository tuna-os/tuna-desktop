# ADR 0024: polkit, keyring, network password and consent dialogs in Runa

- Status: Proposed; owner decision pending. The parts that handle passwords also need a security
  review before any code
- Date: 2026-12-23
- Owner: project
- Related: [#2568](https://github.com/tuna-os/tuna-desktop/issues/2568),
  [#2570](https://github.com/tuna-os/tuna-desktop/issues/2570) (Runa epic),
  [#2569](https://github.com/tuna-os/tuna-desktop/issues/2569) (whether Runa goes on),
  [ADR 0004](0004-no-split-preserve-seams.md) (one repository),
  [ADR 0010](0010-same-uid-trusted-identity.md) (same-user trust limits),
  [ADR 0018](0018-rune-ui-framework-evaluation.md) (Rune does not replace GTK)

Nothing here is implemented. Runa is a proof of concept on the branch
[`claude/upbeat-dirac-m6jn8d`](https://github.com/tuna-os/tuna-desktop/tree/claude/upbeat-dirac-m6jn8d);
statements about it are from commit `1c6da408e87c`. This record does not bring Runa or Rune to
`main`, and does not change ADR 0018. Statements about other projects are from reading their
source on 2026-12-23, not from running them: GeoClue `d76cf14`, polkit `d19a62d`,
gcr `f54fba9` and its 3.41 branch, NetworkManager `main`, and Rune at the revision Runa pins.

## Context

The GTK shell answers seven kinds of request that Runa does not. Each mixes a part that talks to a
service with a part that draws, to a different degree:

| Request | In `crates/shell-gtk/src` | Is the service part separate from GTK today? |
|---|---|---|
| Keyring | `keyring_prompter.rs`, `keyring_exchange.rs`, `keyring_dialog.rs` | Nearly: `Core` does no I/O, and the dialog is behind the `Surface` trait. Only `start` and the dialog's event type tie it to GTK |
| polkit | `polkit.rs` | Partly: `Requests` and `HelperSession` have no widgets, but `PolkitAgent` owns both the D-Bus object and the dialog |
| Network passwords | `network_agent.rs`, `network_secrets.rs` | Partly: the fields are worked out apart, but `NetworkAgent` owns the request and the entries |
| Location | `location.rs` | Mostly: the rules are functions and the dialog is a callback, but the agent holds the panel's icon |
| Shortcuts | `shortcut_consent.rs` | No: one type looks up the verdict and draws |
| Clipboard history | `clipboard_consent.rs` | No, but the compositor makes the decision and only asks |
| Window list | `compass_windows.rs`, `windows_consent.rs` | The contract is, behind the `Backend` trait; the prompt is not |

Runa has the right shape for sharing. Its session thread runs a GLib main loop and owns all
D-Bus work, its surfaces draw an immutable `Session` and send commands, and the lock screen already
uses `tuna-auth-prompt`, the crate the GTK shell and the greeter share.

## Decision (proposed)

### 1. The service parts move into one shared crate; only drawing differs

A new crate, `tuna-shell-agents`, takes the service part of all seven. It uses GLib and GIO and never
GTK, Rune or Wayland; a rule in `.crate-boundaries.toml` enforces that. Both shells depend on it.

- For each service it has the D-Bus object or control-protocol exchange, the queue, the rules for
  who may ask, the stored verdicts, and what happens at lock, unlock, cancel and disconnect.
- It gives a shell a **view** (plain data: title, message, field labels, buttons) and takes back an
  **answer**, matched to the view by a request number. An answer to a request that is over does
  nothing. The keyring's `Surface` is the model.
- Layout, focus, animation, revealing a password and the accessibility tree stay in each shell.
- A shell that cannot show a view reports that, and the crate cancels the request.

The code is **moved, not copied**, one service per pull request on `main`, with no change in
behaviour: the existing `G-KEYRING-*`, `G-POLKIT*`, `G-QS-LOCATION*`, `G-SHORTCUT-CONSENT`,
`G-CLIPBOARD-*` and `G-WINDOWS` assertions must pass unchanged. The keyring goes first, because it is
nearly separate already.

The moves wait until #2569 decides that Runa goes on. Without a second shell they are churn in
security code. The refusals below do not wait.

### 2. Until then Runa refuses at once, and nothing waits

Doing nothing is right for some services and wrong for others:

| Request | With nothing in Runa | What Runa does |
|---|---|---|
| polkit | Refused at once: polkit returns the result without a challenge | **Registers no agent.** One that refuses would take precedence over the fallback agent `pkttyagent --fallback` registers, and so break `pkexec` in a terminal |
| Network passwords | Refused at once: NetworkManager reports that no agent is available. Networks whose secrets NetworkManager stores itself still connect | **Registers no agent.** For a new network Runa keeps opening Settings, as it does now |
| Window list | Refused at once: Runa owns `org.gnome.Shell` but has no such object | **Nothing** |
| Keyring | Fails at once, unless gcr 3's `gcr-prompter` is installed: D-Bus then starts that, a dialog outside the shell | **Owns `org.gnome.keyring.SystemPrompter`** (without queueing or taking it from another owner) and answers `BeginPrompting` with `org.freedesktop.DBus.Error.Failed` |
| Location | **Waits.** `GetClient` is queued until an agent registers, with no time limit. A client whose agent has gone waits five seconds in `Start` | **Registers a GeoClue agent** under the allowed id `tuna-shell`, with `MaxAccuracyLevel` 0 and `AuthorizeApp` always false. This also refuses system programs, which without an agent would wait. Where GeoClue's configuration does not allow that id, requests still wait; the Marlin image allows it |
| Shortcuts | **Waits.** The compositor keeps the request pending, and starts no other until it is answered, the session locks or another window gets the focus | **Answers `ShortcutConsent` with `allow: false`** as soon as it arrives |
| Clipboard history | The app is refused at once, but the prompt stays pending and holds up the queue behind it | **Answers `ClipboardConsent` with `allow: None`** as soon as it arrives |

A refusal never saves a verdict: the user has not been asked, and the GTK shell reads the same
stores. So the clipboard's answer is `None`, not `Some(false)`, which the compositor would remember.
Runa also ignores saved grants for now. Each refusal writes one line to the log with the kind of
request, without the app's text. When a dialog lands, its refusal goes in the same pull request.

### 3. A password has one way through, and it isn't `Session`

1. **Its own type.** The shared crate has a secret type that is wiped when dropped, prints as
   redacted, and is not `Clone`, `PartialEq` or serialisable. `Secret` in `tuna-shell-control` is
   not enough: it is redacted, but it can be cloned and is not wiped. Every typed answer uses the new
   type, also one that PAM or NetworkManager lets be shown while typing.
2. **Not in a view.** A view has no field for a secret, so neither has `Session`, which is built from
   views. When a stored network password is offered for editing, the view says only that there *is*
   one. Runa's answer is then "keep it" or a new one. The GTK dialog, which shows it today, fetches
   it with a separate call that moves the secret out once.
3. **Not in `Cmd`.** `Cmd` is cloned, compared and printed. Answers go from the surface to the session
   thread through a channel of their own, by move. The lock screen's `Cmd::Answer` predates this
   and should follow.
4. **In the surface, Rune's `SecretInput`,** not `TextEdit`: it cannot be cloned, is always secure
   and is wiped, and `take_secret` moves the text out. The field is emptied when the dialog is
   answered, cancelled, replaced or locked away.
5. **Not in the log.** Nothing logs an answer, a D-Bus body that can hold one, or a line written to
   polkit's helper. polkit's cookie counts as a secret here.
6. **Not in the accessibility tree.** The field has a role and a label and never its text, also while
   the password is revealed. Rune documents that for secure fields; the check below must show it.
   While revealed the text is in the picture, so a screenshot or recording has it, as in GNOME.

What stays: Rune keeps a copy for each frame and wipes it, but text shaping may leave some behind
while the password is revealed. GLib's D-Bus messages and the socket buffers are not wiped. This
lowers the number of copies and is no defence against a process of the same user (ADR 0010).

**The check that proves it** is `runa/secrets`, a script on the branch modelled on its `runa/locks`.
In a headless session it opens the polkit, keyring and network dialogs against the stand-ins that
the GTK proof uses, types a different random password into each, and then:

- searches the accessibility tree while the password is hidden and again while it is revealed, and
  the session's log at the end; finding one of the passwords fails the check
- does so after an accepted, a refused and a cancelled request, and one ended by the lock
- makes sure that the stand-in received the password, so that an empty field cannot pass

`Session` cannot be searched from outside, so a unit test beside it feeds each prompt's answer
through the session thread and searches everything `Session` and `Cmd` print, as
`what_is_typed_on_the_lock_screen_stays_there` does for the lock screen. The secret type gets
compile-fail tests for `Clone` and serialisation, and one that its `Debug` is redacted. The branch
runs no tests in CI yet ([#2566](https://github.com/tuna-os/tuna-desktop/issues/2566)); until it
does, a pull request with one of these dialogs quotes the output of `runa/secrets`.

## Alternatives

- **Write the service parts again for Runa.** Fast for one dialog, but gives two versions of the
  keyring's key exchange, polkit's helper protocol and the lock rules, to review and fix twice.
- **Include the GTK shell's files by path,** as Runa does with `logic.rs`. Works only for files
  without GTK, which of these is `keyring_exchange.rs`. The rest must be taken apart first, and
  then a crate is no more work and has a checked boundary.
- **A separate GTK program that draws these dialogs for both shells.** Leaves passwords out of Rune
  altogether, but it needs its own trusted identity (ADR 0010, still open), its own supervision and
  a way to follow the lock. Worth another look if the security review rejects Rune for passwords.
- **Register an agent that refuses, for every service.** Uniform, but breaks `pkexec` in a terminal.
- **Leave everything as it is until the dialogs exist.** Location and shortcut requests hang.

## Consequences

- Runa stays for nested and headless use. Actions that need polkit fail in it, except from a
  terminal; a locked keyring stays locked; nothing gets a location, which includes what the desktop
  itself asks GeoClue for.
- `main` gains a crate and the GTK shell loses code, with no change for users. The service parts can
  be tested without a display.
- If Runa is dropped, only the refusals and this record were spent.
- No parity row changes.

## Issues to file once this is accepted

None is filed yet. In order; those marked † handle passwords or authorisation and need the security
review first.

1. **Runa: refuse location, shortcut, clipboard and keyring requests at once.** On the branch. Tests:
   each is answered within a second, a second shortcut request is not blocked by the first, no
   verdict is saved, and `pkexec` in a terminal still asks there.
2. **† Shared crate `tuna-shell-agents`: the secret type, the boundary rule and the keyring.** On
   `main`, after #2569, as are 3 to 5.
3. **† Move the polkit agent,** with its rules for the lock screen.
4. **† Move the network agent,** with stored passwords out of the view.
   Today `Field` in `network_secrets.rs` holds one in a plain `String` and can be cloned and printed.
5. **† Move location and the three consent prompts,** which share one view: a question, Deny and Allow.
6. **† Runa: the consent and location dialogs.** On the branch, after 5. No passwords, so they come
   first and prove the pattern.
7. **† Runa: polkit, keyring and network password dialogs, with `runa/secrets`.** One pull request for
   each dialog; the first brings the script and the answer channel, and moves the lock screen to it.

## Questions for the owner

1. Is one shared crate right, and may the moves wait for #2569? *Proposed: yes to both.*
2. May Runa refuse location altogether, also for the desktop's own use? *Proposed: yes. The
   alternative is that requests hang.*
3. May a password be typed into Rune at all? *Proposed: yes, for nested and headless use, after the
   review. The lock screen's review
   ([#2567](https://github.com/tuna-os/tuna-desktop/issues/2567)) asks the same question, so one
   answer should cover both.*
