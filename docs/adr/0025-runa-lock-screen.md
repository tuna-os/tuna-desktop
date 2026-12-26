# ADR 0025: The Runa shell draws its own lock screen; the compositor keeps the lock

- Status: Accepted for the Runa proof of concept only (#2567); revisable. The
  ruling was made by hive-lite, the delegated decision agent, on the
  maintainer's behalf. Reviewed for security on 2026-12-25 by an agent, at the
  owner's request; what it found is fixed. See
  [What the review found](#what-the-review-found).
- Date: 2026-12-23
- Owner: project
- Related: [#2567](https://github.com/tuna-os/tuna-desktop/issues/2567),
  [ADR 0003](0003-nested-supervision-and-recovery.md) (supervision),
  [ADR 0010](0010-same-uid-trusted-identity.md) (who is trusted) and
  [ADR 0011](0011-lock-auth-and-capture-grant-lifecycle.md) (lock lifecycle),
  both still proposed, [ADR 0018](0018-rune-ui-framework-evaluation.md) (Rune
  and the future of the Runa branch, accepted),
  [ADR 0024](0024-runa-polkit-keyring-consent.md) (Runa's other password
  dialogs, proposed),
  [security model](../security-model.md)

## Context

Runa Tuna is a proof of concept on the branch `claude/upbeat-dirac-m6jn8d`: a
shell drawn with Rune that replaces only the shell process. The compositor
locks after five idle minutes, so a Runa session needs a lock screen.

This record answers the three questions of #2567. It covers Runa only. The GTK
shell stays the production shell, and nothing here adds Rune to `main`.
[ADR 0027](0027-rune-shell.md) has settled what happens to Runa (#2569): it
will replace the GTK shell when the conditions there hold.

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
  discards pointer and keyboard input, the recovery overlay's keys and media
  keys included (`crates/compositor/src/runtime.rs`).
- A lock surface counts for as long as it exists and belongs to that shell
  process (`lock_surface_for` in `crates/compositor/src/session_lock.rs`).
  Nothing checks that the shell still draws or answers, and the supervisor
  starts a new shell only after the old one has exited.
- On a real (DRM) session Ctrl+Alt+F1 to F12 switch VT while locked, with or
  without a lock surface (`VtChord` in `crates/compositor/src/drm.rs`).

## Decision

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
3. **If Rune cannot draw, the session stays locked and its contents stay
   hidden.**
   This holds without a Vulkan driver, after a lost GPU device, and when the
   shell stalls, crashes or has used up its restarts. Nothing turns locking off,
   delays it or unlocks because the lock screen is missing.

What the user sees in decision 3 depends on whether a lock surface exists:

- **No lock surface:** the shell never made one, has crashed or has used up its
  restarts. The screen shows only the compositor's dimmed background, and input
  is discarded.
- **A lock surface that no longer updates:** the shell stalls, or loses the GPU
  device but keeps running. Its last frame stays up and still gets the input. The
  lock screen looks usable, but what is typed goes to a client that may not
  answer, and no new shell is started.

In both cases the user may have no way to unlock on that screen. The ways out
start from another login of the same user. At the machine, Ctrl+Alt and a
function key switch to another VT to log in there; a nested or headless session
does not have that switch. From that login:

- `loginctl unlock-session` with the ID of the locked session, one of the ways
  out ADR 0011 lists under L3. A parental time limit still refuses it.
- For a stalled shell only: end the shell process. The compositor then starts a
  new one if restarts are left, and the session stays locked meanwhile.
- Ending the session, the other way out under L3, which loses unsaved work.

That is acceptable for a proof of concept in nested and headless sessions, not
for a real one. So before Runa is offered as a login session, it must check at
startup that it can draw, and refuse to start if it cannot. A user then learns
it before there is work to lose, not at the first idle lock. This check does not
help when the GPU fails or the shell stalls later; the review must say whether
that remaining risk is acceptable.

### What acceptance covers

Accepted, for the Runa proof of concept only: decisions 1 to 3 above. The
supervised Runa shell draws the lock screen with Rune's own
`ext-session-lock-v1` client; only `crates/auth-prompt` is shared, and nothing
is extracted from the GTK lock screen; and the session stays locked and hidden
if Rune cannot draw.

Acceptance does not:

- approve the code on the branch;
- allow Rune or Runa's lock screen on `main`;
- decide ADR 0010 or ADR 0011, which are still proposed, or change ADR 0024;
- change ADR 0018, which is accepted and stands as it is, its ruling on #2569
  included: Runa stays an experiment on its branch until that record's bar is
  met;
- accept the remaining risk of a frozen lock screen, which stays with the
  security review.

## Alternatives considered

- **A small separate lock program for both shells.** It could use a toolkit
  that draws without Vulkan. Not now: the compositor trusts only its shell
  child, so this needs a second trusted process, with its own identity,
  supervision and control connection, while ADR 0010 and ADR 0011 are still
  open. It would also change the GTK shell's working lock screen for the sake
  of a proof of concept. Look at it again only when the project decides on Runa
  again under ADR 0018, if there are still cases where Rune cannot draw these
  surfaces, such as a lost GPU device.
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
- Runa depends on Rune's lock client, which has no releases. What Runa builds is
  not the pinned Rune alone: `runa/setup` applies `rune-layer-popups.patch` from
  `hanthor/rune-adwaita` to it, and `runa/Cargo.toml` pins both repositories by
  revision. A new `rune-adwaita` pin can change the patch while the Rune pin
  stays the same, so an update of either pin is a change to a security surface.
- The password passes through Rune's text field. The shell already handles it
  in the GTK shell, but Rune's handling of it is new code to review.
- If the owner changes ADR 0010 or ADR 0011, this record must be checked again.

## Security review

The design is accepted, so this review is the next step for the lock screen. It
comes before any use on `main` or in a real session, and passing it is one of
the conditions in ADR 0018's bar for deciding on Runa again.

ADR 0018 puts [#2562](https://github.com/tuna-os/tuna-desktop/issues/2562) (Orca
reads open menus) and
[#2564](https://github.com/tuna-os/tuna-desktop/issues/2564) (real hardware, and
no Vulkan driver) first, and the other Runa feature issues wait for them. The
review may go ahead of both. It adds no feature, and any part of #2564 that uses
the lock screen in a real session needs the review first, so making the review
wait could block both. The cost is that the review is wasted if either issue
rules Rune out.

Anyone may do the review, an agent included; it does not take a maintainer
other than the author of the code, and nobody has to review the review. (The
owner removed that rule on 2026-12-25: agents write all of this code.) It looks
at a fixed commit and records its findings in
[#2671](https://github.com/tuna-os/tuna-desktop/issues/2671), each with a
disposition as in ADR 0010, and says who or what did it.

The review must cover:

1. **Failing closed.** Kill, stall and restart the shell while locked; use up
   its restarts; run without a Vulkan driver; lose the GPU device while locked.
   Stall it both before and after its lock surface is up, and say whether a
   frozen lock screen that looks usable and still takes a password is
   acceptable, or whether the compositor must detect it. The branch's
   `runa/locks` tries only the kill.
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
   without a physical keyboard.
6. **Rune's lock client as Runa builds it:** the pinned Rune with the patch
   applied, and the pinned `rune-adwaita`, which holds the patch and also draws
   the frame around the password field. Record both revisions, and say how a
   change of either pin is reviewed.
7. **The way out** when nothing can be drawn and when the lock screen is
   frozen, including the VT switch and ADR 0011's risk L1.

### What the review found

Claude, an agent, reviewed tuna-desktop `4a436971b` with Rune
`fe9b5cfd5409a32d66958d3ecad4645197ae2c75` (and the patches of rune-adwaita)
and rune-adwaita `aa4a79d91c39009f6da314bc719c66d743f85bdd` on 2026-12-25.
Agents also wrote this code; no person has checked the review. It read the code
and ran the session scripts in nested and headless sessions. The result for each
item is in #2671. In short:

- Nothing gets past the lock, sees what is behind it, or has keys reach an app.
- Every item had smaller findings, about a lock screen that stays blank or
  unusable, and about who may ask for a password while locked. They are fixed,
  and [lock-screen.md](../spec/runa/lock-screen.md) and
  [prompts.md](../spec/runa/prompts.md) say what holds now.
- **A frozen lock screen is an accepted risk.** Runa ends itself when a thread
  it needs hangs or ends, or when it can't draw on any monitor, and the
  compositor starts it again, locked. Only a process that is stopped as a whole
  stays as it is. That picture takes no password and unlocks nothing, so what is
  at risk is getting in, not what is behind the lock. The ways out above remain.
- Programs outside a sandbox that run as the same user are out of scope, as in
  ADR 0010.
- Not tried then: suspend, a lost GPU on real hardware, Orca on the lock screen,
  and the real polkit, GDM, malcontent and Flatpak instead of stand-ins. All but
  the lost GPU have since passed on an installed system in a virtual machine
  ([lock-screen.md](../spec/runa/lock-screen.md#on-an-installed-system), #3197).

### Changing a pin

A change of Rune's or rune-adwaita's revision, of a patch, or of the features
Rune is built with is a change to the lock screen. Whoever makes it, an agent
included:

1. records the old and new revisions in the commit;
2. reads what changed in Rune's session lock and layer shell clients, the life
   of a surface and a lost GPU, the secret text field, the accessibility of
   secret fields, the clipboard, the decoding of pictures, and new `unsafe`;
3. runs `runa/locks`, `runa/lock-monitors`, `runa/lock-parts` and
   `runa/lock-options` on exactly those revisions.

`runa/setup` stops when a checkout in `.deps` isn't what the pin and the patches
make.

## Follow-up work

File these as issues only after the review, changed by what it finds. The
security review's tracking issue also holds the filing of these issues; until it
is filed, #2567 holds this step too. Building any Runa feature from this list
still waits for #2562 and #2564, as ADR 0018 says:

1. The startup check of decision 3, with a test that runs without a Vulkan
   driver.
2. Tests on the branch for the cases of review items 1 and 4 that `runa/locks`
   does not try.
3. What the lock screen still lacks, from the branch's lock-screen.md: the
   on-screen keyboard first, then the power menu and Login Options.

Prompts for other passwords are [#2568](https://github.com/tuna-os/tuna-desktop/issues/2568)
and ADR 0024, whose follow-up 2 also changes how the lock screen passes on its
answers.
If work on Runa stops, as ADR 0018 says it does when #2562 or #2564 shows a
blocker that cannot be fixed, none of this work is needed.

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
- `crates/compositor/src/drm.rs`
  (`ctrl_alt_function_key_switches_and_swallows_its_release`) and VM gate
  `V-VT-KEYS-LOCKED` (`scripts/tuna-vm-lane`): Ctrl+Alt and a function key leave
  the GTK shell's lock screen, and the session comes back locked.

Read in the code, with no test cited here: that media keys are discarded and
the VT switch still works without a lock surface, and that a stalled shell's
last frame stays up.

On the branch, `runa/locks` reports that a wrong password, an empty one,
shortcuts and killing the shell all left the session locked. It was read, not
run, for this record. Stalling and failing to draw are untested there.
