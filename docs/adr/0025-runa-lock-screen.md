# ADR 0025: The Runa shell draws its own lock screen; the compositor keeps the lock

- Status: Proposed (#2567); owner decision pending. Needs a security review
  before any use outside the proof of concept
- Date: 2026-12-23
- Owner: project (decision pending)
- Related: [#2567](https://github.com/tuna-os/tuna-desktop/issues/2567),
  [ADR 0003](0003-nested-supervision-and-recovery.md) (supervision),
  [ADR 0010](0010-same-uid-trusted-identity.md) (who is trusted) and
  [ADR 0011](0011-lock-auth-and-capture-grant-lifecycle.md) (lock lifecycle),
  both still proposed, [ADR 0018](0018-rune-ui-framework-evaluation.md) (Rune),
  [ADR 0024](0024-runa-polkit-keyring-consent.md) (Runa's other password
  dialogs, proposed),
  [security model](../security-model.md)

## Context

Runa Tuna is a proof of concept on the branch `claude/upbeat-dirac-m6jn8d`: a
shell drawn with Rune that replaces only the shell process. The compositor
locks after five idle minutes, so a Runa session needs a lock screen.

This record answers the three questions of #2567. It covers Runa only. The GTK
shell stays the production shell, nothing here adds Rune to `main`, and whether
Runa goes on at all is #2569.

At the owner's request the branch already has a lock screen. This record was
checked against the branch at
[`4ee14466`](https://github.com/tuna-os/tuna-desktop/tree/4ee14466e077026794504b3b4164900ea5a0a830),
whose
[lock-screen.md](https://github.com/tuna-os/tuna-desktop/blob/4ee14466e077026794504b3b4164900ea5a0a830/docs/spec/runa/lock-screen.md)
says what was tried. That code has had no security review, and this record does
not approve it.

What the compositor on `main` does for any shell:

- It owns the lock flag. It considers a lock only from the shell process it
  started, and a client's `unlock_and_destroy` never unlocks
  (`crates/compositor/src/session_lock.rs`).
- It runs the PAM conversation, through GDM or its private helper. The shell
  only relays questions and answers (ADR 0011).
- While locked it draws no window or shell layer, only the dimmed background
  and the approved lock surfaces. With no lock surface on the primary output it
  discards pointer and keyboard input, the recovery overlay's keys included;
  only media keys still work (`crates/compositor/src/runtime.rs`).

## Decision (proposed)

1. **The supervised Runa shell draws the lock screen, with Rune's own
   `ext-session-lock-v1` client.** No separate lock program. Lock state, PAM
   and the decision to unlock stay in the compositor, unchanged. Runa gets no
   privilege the GTK shell does not have.
2. **Share the prompt logic, not the GTK code.** The part worth sharing already
   is: `crates/auth-prompt` holds the prompt's state machine, which does not
   use GTK. The GTK lock screen, the greeter and the Runa branch all use it.
   Runa uses it without the `gtk` feature. No new crate is extracted from
   `crates/shell-gtk/src/lock.rs`; its widgets and animations stay there. PAM
   never moves into a shared crate or a shell.
3. **If Rune cannot draw, the session stays locked and shows nothing of it.**
   This holds without a Vulkan driver, after a lost GPU device, and when the
   shell stalls, crashes or has used up its restarts. Nothing turns locking off,
   delays it or unlocks because the lock screen is missing.

For decision 3, "nothing" is the compositor's dimmed background. The user then
has no way to unlock on that screen. The ways out are the ones ADR 0011 lists
under L3: `loginctl unlock-session` from another login of the same user, which
a parental time limit still refuses, or ending the session, which loses unsaved
work.

That is acceptable for a proof of concept in nested and headless sessions, not
for a real one. So before Runa is offered as a login session, it must check at
startup that it can draw, and refuse to start if it cannot. A user then learns
it before there is work to lose, not at the first idle lock. This check does not
help when the GPU fails later; the review must say whether that remaining risk
is acceptable.

## Alternatives considered

- **A small separate lock program for both shells.** It could use a toolkit
  that draws without Vulkan. Not now: the compositor trusts only its shell
  child, so this needs a second trusted process, with its own identity,
  supervision and control connection, while ADR 0010 and ADR 0011 are still
  open. It would also change the GTK shell's working lock screen for the sake
  of a proof of concept. Look at it again if Runa goes on and Rune still needs
  Vulkan for these surfaces.
- **Start the GTK shell's lock screen when Rune fails.** The same second trusted
  process, plus a handover while locked, on the path that is tested least.
- **Have the compositor draw a password prompt.** It would put text entry,
  input methods and accessibility into the trusted process.
- **Do not lock when Rune cannot draw.** Rejected: a driver fault would
  then leave the session open.
- **Extract the GTK lock screen's code into a crate.** Rejected: beyond what
  `crates/auth-prompt` has, it is GTK widgets, which Rune cannot use.

## Consequences

- Nothing changes on `main`: no code, dependency or protocol.
- Runa depends on Rune's lock client, which has no releases and is pinned by
  revision. An update of that pin is a change to a security surface.
- The password passes through Rune's text field. The shell already handles it
  in the GTK shell, but Rune's handling of it is new code to review.
- If the owner changes ADR 0010 or ADR 0011, this record must be checked again.

## Security review

The review comes after the owner accepts this design, and before any use on
`main` or in a real session. A maintainer other than the author of the code
does it, on a fixed commit, and records the findings in #2567, each with a
disposition as in ADR 0010. It must cover:

1. **Failing closed.** Kill, stall and restart the shell while locked; use up
   its restarts; run without a Vulkan driver; lose the GPU device while locked.
   The branch's `runa/locks` tries only the kill.
2. **Authority.** Only the supervised shell can lock, and nothing Runa sends
   unlocks without the compositor's own check.
3. **Secrets.** Where a typed password goes in Rune, Runa and the control
   connection: logs, accessibility tree, copies that are not wiped. Check it
   against the rules in part 3 of ADR 0024, which name what the lock screen on
   the branch does not follow yet. Whether a password may be typed into Rune at
   all is one question for both records.
4. **Coverage.** Several monitors, one plugged in while locked, and more
   than eight: Runa has eight surfaces, and any further monitor stays blank.
5. **Input and access.** Keyboard layouts, input methods, Orca, and unlocking
   without a physical keyboard. Runa has no on-screen keyboard.
6. **Rune's lock client** at the pinned revision, and how a new pin is reviewed.
7. **The way out** when nothing can be drawn, including ADR 0011's risk L1.

## Follow-up work

File these as issues only after the review, changed by what it finds:

1. The startup check of decision 3, with a test that runs without a Vulkan
   driver.
2. Tests on the branch for the cases of review items 1 and 4 that `runa/locks`
   does not try.
3. What the lock screen still lacks, from the branch's lock-screen.md: the
   on-screen keyboard first, then the power menu and Login Options.

Prompts for other passwords are [#2568](https://github.com/tuna-os/tuna-desktop/issues/2568)
and ADR 0024, whose follow-up 2 also changes how the lock screen passes on its
answers.
Whether Runa goes on is [#2569](https://github.com/tuna-os/tuna-desktop/issues/2569).
If it does not, none of this work is needed.

## Evidence

On `main`:

- `crates/compositor/tests/session_lock_runtime.rs`
  (`actual_runtime_grants_only_the_shell_lock_and_input_reaches_only_its_curtain`):
  only the shell's lock is granted, input reaches only its surface, and nothing
  once that surface is gone.
- `crates/compositor/tests/session_lock_protocol.rs`
  (`only_the_approved_lock_screen_is_presented_while_locked`,
  `destroying_a_granted_lock_without_unlock_is_an_error_and_never_unlocks`).
- `crates/compositor/tests/lock.rs` (`reconnect_while_locked_stays_locked`).
- `crates/compositor/tests/auth_owner_runtime.rs`
  (`actual_runtime_epoch_invalidation_and_public_sync_unlock`): the compositor
  alone turns a PAM result into an unlock.

On the branch, `runa/locks` reports that a wrong password, an empty one,
shortcuts and killing the shell all left the session locked. It was read, not
run, for this record. Stalling and failing to draw are untested there.
