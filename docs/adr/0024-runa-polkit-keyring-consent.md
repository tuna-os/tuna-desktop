# ADR 0024: polkit, keyring, network password and consent dialogs in Runa

- Status: Accepted as the design (#2568); revisable by a maintainer and by a security review. The
  ruling was made by hive-lite, the delegated decision agent, on the maintainer's behalf. A first
  version is built on the Runa branch. The owner's security review of it is done (2026-12-25,
  [#2642](https://github.com/tuna-os/tuna-desktop/issues/2642)): all five dialogs stay. On
  2026-12-29 the owner approved real login sessions and real credentials, accepting the risk
  ([outcome](#security-review-outcome)). That Runa goes on, which the text below leaves to #2569,
  is decided in [ADR 0027](0027-rune-shell.md).
- Date: 2026-12-23
- Owner: project
- Related: [#2568](https://github.com/tuna-os/tuna-desktop/issues/2568),
  [#2570](https://github.com/tuna-os/tuna-desktop/issues/2570) (Runa epic),
  [#2569](https://github.com/tuna-os/tuna-desktop/issues/2569) (whether Runa goes on),
  [ADR 0004](0004-no-split-preserve-seams.md) (one repository),
  [ADR 0010](0010-same-uid-trusted-identity.md) (same-user trust limits),
  [ADR 0018](0018-rune-ui-framework-evaluation.md) (Rune does not replace GTK)

Runa is a proof of concept on the branch
[`claude/upbeat-dirac-m6jn8d`](https://github.com/tuna-os/tuna-desktop/tree/claude/upbeat-dirac-m6jn8d).
While this record was being written, the owner asked for the dialogs there, and five of the seven
were built (`d4ce999d`, described in the branch's
[prompts.md](https://github.com/tuna-os/tuna-desktop/blob/claude/upbeat-dirac-m6jn8d/docs/spec/runa/prompts.md)).
That settled neither the design for `main` nor the security review. This record sets the design; the
Status says where the review stands. It does not bring Runa or Rune to `main`, and does not change ADR 0018.

Statements about the branch are from reading it at `4ee14466`, not from running it. Statements about
other projects are from reading their source on 2026-12-23: GeoClue `d76cf14`, polkit `d19a62d`,
gcr `f54fba9` and its 3.41 branch, NetworkManager `main`, and Rune at the revision Runa pins.

## Security review outcome

The review is the owner's, dated 2026-12-25, and recorded in
[#2642](https://github.com/tuna-os/tuna-desktop/issues/2642). It covers these revisions:

| Repository | Revision |
|---|---|
| tuna-desktop | `14e72f09d9958a8774a2f4d28e3998dc6da3d6ef` |
| rune-adwaita | `373d8276ac1349c71d9e0c5ea3ee3091b91d1608` |
| Rune, with rune-adwaita's `patches/` | `6e57ad774e94b3409cd24ba138678b43e7e9ff5a` |

| Dialog | Outcome |
|---|---|
| polkit | stays |
| Network password | stays |
| Keyring | stays |
| Location | stays |
| Shortcuts | stays |

| Session | May passwords be typed into Rune? |
|---|---|
| Nested or headless, with test credentials | Yes |
| Real login session, or real credentials in any session | Yes, since 2026-12-29 ([below](#real-logins-and-credentials-2026-12-29)); the review of 2026-12-25 did not approve it |

The sign-off does not cover:

- the lock screen, which has its own review in
  [#2567](https://github.com/tuna-os/tuna-desktop/issues/2567);
- later changes to the shared dialog code or the rune-adwaita pin
  ([ADR 0027](0027-rune-shell.md)).

### Real logins and credentials, 2026-12-29

The owner approved real login sessions and real credentials in Runa. The
proposal put to them was: "I'll change the default session in tuna-desktop and
Ohio to Runa, and update ADR 0024 to record that you approve real logins and
passwords". They answered: "Ok please do make the switch".

Asked again for the change that makes Runa the default
([#3661](https://github.com/tuna-os/tuna-desktop/pull/3661)), naming the lock
screen and the password dialogs, they approved real passwords in Runa.

This is the owner's acceptance of the risk. It is not a security review: no
independent human security audit was done, and the approval does not say that
the owner has reviewed any code beyond what the sign-off of 2026-12-25 records.

## Context

The GTK shell answers seven kinds of request. On `main`, each mixes a part that talks to a service
with a part that draws, to a different degree:

| Request | In `crates/shell-gtk/src` | Is the service part separate from GTK on `main`? |
|---|---|---|
| Keyring | `keyring_prompter.rs`, `keyring_exchange.rs`, `keyring_dialog.rs` | Nearly: `Core` does no I/O, and the dialog is behind the `Surface` trait. Only `start` and the dialog's event type tie it to GTK |
| polkit | `polkit.rs` | Partly: `Requests` and `HelperSession` have no widgets, but `PolkitAgent` owns both the D-Bus object and the dialog |
| Network passwords | `network_agent.rs`, `network_secrets.rs` | Partly: the fields are worked out apart, but `NetworkAgent` owns the request and the entries |
| Location | `location.rs` | Mostly: the rules are functions and the dialog is a callback, but the agent holds the panel's icon |
| Shortcuts | `shortcut_consent.rs` | No: one type looks up the verdict and draws |
| Clipboard history | `clipboard_consent.rs` | No, but the compositor makes the decision and only asks |
| Window list | `compass_windows.rs`, `windows_consent.rs` | The contract is, behind the `Backend` trait; the prompt is not |

On the branch, the first five are split: the service files have no GTK in them, the windows are in
files of their own, and Runa includes the service files by path. Runa has neither clipboard history
nor the window list, so nothing asks for those two.

Runa has the right shape for sharing. Its session thread runs a GLib main loop and owns all
D-Bus work, its surfaces draw an immutable `Session` and send commands, and the lock screen already
uses `tuna-auth-prompt`, the crate the GTK shell and the greeter share.

## Decision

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
`G-CLIPBOARD-*` and `G-WINDOWS` assertions must pass unchanged. For five of the seven, the branch's
split is the starting point. The keyring goes first, because it is nearly separate already.

The moves wait until #2569 decides that Runa goes on, and until the security review of the dialogs is
done. Without a second shell they are churn in security code. Until then the branch keeps its split and includes the files by path.

### 2. Where Runa has no dialog it refuses at once, and nothing waits

The five dialogs on the branch replace a refusal. This rule holds for the rest: a service Runa does
not have yet, and any dialog that the security review takes out again. Doing nothing is right for
some services and wrong for others:

| Request | With nothing in Runa | What Runa does without a dialog |
|---|---|---|
| polkit | Refused at once: polkit returns the result without a challenge | **Registers no agent.** One that refuses would take precedence over the fallback agent `pkttyagent --fallback` registers, and so break `pkexec` in a terminal |
| Network passwords | Refused at once: NetworkManager reports that no agent is available. Networks whose secrets NetworkManager stores itself still connect | **Registers no agent.** Runa then opens Settings for a new network, as it did before it had the dialog |
| Window list | Refused at once: Runa owns `org.gnome.Shell` but has no such object | **Nothing** |
| Keyring | Fails at once, unless gcr 3's `gcr-prompter` is installed: D-Bus then starts that, a dialog outside the shell | **Owns `org.gnome.keyring.SystemPrompter`** (without queueing or taking it from another owner) and answers `BeginPrompting` with `org.freedesktop.DBus.Error.Failed` |
| Location | **Waits.** `GetClient` is queued until an agent registers, with no time limit. A client whose agent has gone waits five seconds in `Start` | **Registers a GeoClue agent** under the allowed id `tuna-shell`, with `MaxAccuracyLevel` 0 and `AuthorizeApp` always false. This also refuses system programs, which without an agent would wait. Where GeoClue's configuration does not allow that id, requests still wait; the Marlin image allows it |
| Shortcuts | **Waits.** The compositor keeps the request pending, and starts no other until it is answered, the session locks or another window gets the focus | **Answers `ShortcutConsent` with `allow: false`** as soon as it arrives |
| Clipboard history | Refused at once: the compositor keeps no history until the shell turns it on, which Runa does not, and it only asks while history is on | **Nothing.** If Runa turns history on before it has the dialog, it answers `ClipboardConsent` with `allow: None`; otherwise the first prompt stays pending and holds up the queue behind it |

A refusal never saves a verdict: the user has not been asked, and the GTK shell reads the same
stores. So the clipboard's answer is `None`, not `Some(false)`, which the compositor would remember.
Each refusal writes one line to the log with the kind of request, without the app's text.

### 3. A password has one way through, and it isn't `Session`

These are the rules. The table after them describes the branch at `4ee14466`, and where that commit
did not follow them. It is kept as history and does not describe later commits.

1. **Its own type.** The shared crate has a secret type that is wiped when dropped, prints as
   redacted, and is not `Clone`, `PartialEq` or serialisable. `Secret` in `tuna-shell-control` is
   not enough: it is redacted, but it can be cloned and is not wiped. Every typed answer uses the new
   type, also one that PAM or NetworkManager lets be shown while typing.
2. **Not in a view.** A view has no field for a secret, so neither has `Session`, which is built from
   views. When a stored network password is offered for editing, the view says only that there *is*
   one. Runa's answer is then "keep it" or a new one. The GTK dialog, which shows it today, fetches
   it with a separate call that moves the secret out once.
3. **Not in `Cmd`.** `Cmd` is cloned, compared and printed. Answers go from the surface to the session
   thread through a channel of their own, by move. That goes for the lock screen's answers too.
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

| Rule | The branch at `4ee14466` |
|---|---|
| 1. Own type | **Not yet.** Answers are `tuna-shell-control`'s `Secret` until the session thread wraps them in `Zeroizing`. The network agent takes them, and holds stored ones, as a plain `String` |
| 2. Not in a view | Followed: `Session` says only that there is a stored password. But its fields carry a `network_secrets::Field`, which has room for a value and is emptied by hand; the type should not allow one |
| 3. Not in `Cmd` | **Not yet.** `Cmd::Reply` and the lock screen's `Cmd::Answer` carry them. Both print as redacted |
| 4. `SecretInput` | **Not yet.** The dialog uses a secure `TextEdit` and copies its text to send it. It empties the fields for a new question, when the service asks for that, when the question is over and at the lock |
| 5. Not in the log | Followed for what the check types |
| 6. Not in the accessibility tree | Checked in a session only for polkit, with the password hidden; a unit test does the same for one dialog |

**The check that proves it** is `runa/prompts`, a script that is on the branch already. In headless
sessions it has stand-ins for polkit, NetworkManager, a keyring and GeoClue ask, answers them, makes
sure that the stand-in received the password, so that an empty field cannot pass, and searches the
log for everything typed. To prove the rules above it still has to:

- type a different random password into each dialog
- search the accessibility tree for it in the network and keyring dialogs too, and in all three
  again while it is revealed
- do so, and search the log, after an accepted, a refused and a cancelled request, and after one
  that the lock interrupted, which has not been tried in a session

`Session` cannot be searched from outside, so a unit test beside it feeds each prompt's answer, and
a stored network password, through the session thread and searches everything `Session` and `Cmd`
print. The branch's `a_password_goes_out_once_with_its_question_and_nowhere_else` does this for one
dialog's `Cmd` and what it draws, not for `Session`. The secret type gets compile-fail tests for
`Clone` and serialisation, and one that its `Debug` is redacted. The branch runs no tests in CI yet
([#2566](https://github.com/tuna-os/tuna-desktop/issues/2566)); until it does, a change to one of
these dialogs quotes the output of `runa/prompts`.

## Alternatives

- **Write the service parts again for Runa.** Fast for one dialog, but gives two versions of the
  keyring's key exchange, polkit's helper protocol and the lock rules, to review and fix twice.
- **Go on including the GTK shell's files by path,** as the branch does since the split. Good enough
  for a proof of concept. But each shell has to declare the same modules, and only Runa's build,
  which `main` does not have, would notice GTK coming back into one. A crate has a checked boundary.
- **A separate GTK program that draws these dialogs for both shells.** Leaves passwords out of Rune
  altogether, but it needs its own trusted identity (ADR 0010 defines none for it), its own supervision and
  a way to follow the lock. Worth another look if the security review rejects Rune for passwords.
- **Register an agent that refuses, for every service.** Uniform, but breaks `pkexec` in a terminal.
- **Do nothing where a dialog is missing.** Location and shortcut requests hang.

## Consequences

- The review of the dialogs did not approve wider use than nested and headless sessions with test
  credentials. The owner's [sign-off of 2026-12-29](#real-logins-and-credentials-2026-12-29) does.
- If the review rejects Rune for passwords, the separate GTK program is considered again.
- If the review takes a dialog out, its refusal comes back: without polkit's, actions that need it
  fail except from a terminal; without the keyring's, a locked keyring stays locked; without
  location's, nothing gets a location, which includes what the desktop itself asks GeoClue for.
- `main` gains a crate and the GTK shell loses code, with no change for users. The service parts can
  be tested without a display.
- If Runa is dropped, `main` has changed only by this record.
- No parity row changes.

## Follow-up issues

Acceptance hands this work to separate issues, linked from #2568. The security review is tracked in
its own issue. In order; those marked † handle passwords or authorisation.

1. **† Security review of the dialogs on the branch,** against this record and `prompts.md`. It says
   which dialogs stay; one that goes is replaced by its refusal from part 2. The branch's `polkit.rs`
   predates `main`'s change to how requests are handled while the session is locked, as `prompts.md`
   says, so the split must be redone on `main`'s version before the polkit move (4).
2. **† Runa: close the gaps in part 3.** On the branch: the secret type, the answer channel, for the
   lock screen too, `SecretInput`, a `Session` that has no room for a secret, and the missing parts
   of `runa/prompts` and the unit test.
3. **† Shared crate `tuna-shell-agents`: the secret type, the boundary rule and the keyring.** On
   `main`, after the review and #2569, as are 4 to 6.
4. **† Move the polkit agent,** with its rules for the lock screen.
5. **† Move the network agent,** with stored passwords out of the view.
   The secret type is done in place on `main` under
   [#2646](https://github.com/tuna-os/tuna-desktop/issues/2646). The move into the shared crate still
   waits, and is to be filed again if the project decides under ADR 0018's bar that Runa goes on.
   With ADR 0027 it was filed again (#3257): the service is in `crates/shell-agents`
   (`src/network_agent.rs`, `src/network_secrets.rs`), and the GTK shell's `network_agent.rs` draws.
6. **† Move location and the three consent prompts,** which share one view: a question, Deny and Allow.
   The location service now lives in `tuna-shell-agents` (`crates/shell-agents/src/location.rs`),
   and so do the shortcuts consent (`crates/shell-agents/src/shortcut_consent.rs`) and the
   clipboard history consent (`crates/shell-agents/src/clipboard_consent.rs`), and the window list's
   contract and consent (`crates/shell-agents/src/window_list.rs`, `windows_consent.rs`).
7. **Runa: use the crate** in place of the files included by path. On the branch, after each move.

## Rulings

Parts 1, 2 and 3 of the decision answer the three questions of #2568, in that order: share the
service parts, refuse at once, and keep passwords out of `Session`, the log and the accessibility
tree. These rulings, made as the Status says, settle what the proposal left open. They do not decide
#2567 or #2569, and do not change ADR 0018.

1. **Is one shared crate right, and may the moves wait for #2569?** Yes: one crate,
   `tuna-shell-agents`. The moves on `main` wait both for #2569 to decide that Runa goes on and for
   the security review of the dialogs.
2. **Where a dialog is missing or taken out, does Runa refuse at once?** Yes. Without the location
   dialog, Runa refuses location altogether, also for the desktop's own use. It never saves a verdict.
3. **May a password be typed into Rune at all?** Yes. The ruling, and the
   [security review](#security-review-outcome) of the dialogs, allowed it only in nested and headless
   sessions with test credentials; the owner's
   [sign-off of 2026-12-29](#real-logins-and-credentials-2026-12-29) allows real login sessions and
   real credentials.
