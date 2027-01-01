# ADR 0034: The shell as the Access backend for all permissions

- Status: Accepted. Ruled on 2026-12-29 by hive-lite, the delegated decision agent, on the
  maintainer's behalf; not an independent security audit. Steps 1 and 2 of the order below are
  implemented: `Access` is routed to the Tuna backend
  ([#3589](https://github.com/tuna-os/tuna-desktop/issues/3589)). The ruling:
  1. Option 1: Runa, and only Runa, serves `impl.portal.Access` for all permissions, in the order
     and under the contract below. The GTK shell gets no dialog and there is no exception to
     ADR 0027's amendment; its pass-through to the GTK backend (step 2) is accepted as a fallback
     fix.
  2. Every permission question may end after 20 s, with a D-Bus error, so that nothing is saved.
  3. A background question that ends without Allow (Escape, lock, full queue, deadline) may turn
     off an app's existing autostart.
- Date: 2026-12-29
- Owner: project
- Related: [#3589](https://github.com/tuna-os/tuna-desktop/issues/3589),
  [ADR 0010](0010-same-uid-trusted-identity.md) (same-user trust limits),
  [ADR 0024](0024-runa-polkit-keyring-consent.md) (dialogs in Runa),
  [ADR 0027](0027-rune-shell.md) (Runa replaces the GTK shell),
  [Screenshot consent](../portal-screenshot-consent.md)

## Context

This is what was so when the decision was made. Before step 2 the permission question of `xdg-desktop-portal` stayed light in Dark Style and did not look like
the shell. `packaging/marlin/tuna-portals.conf` routed
`org.freedesktop.impl.portal.Access` to `xdg-desktop-portal-gtk`. That backend is GTK 3 (1.15.3
`meson.build`), which does not follow `org.gnome.desktop.interface color-scheme`. The GNOME backend
is no alternative: its dialog is drawn by GNOME Shell
([Screenshot consent](../portal-screenshot-consent.md)).

What existed then:

- Both shells publish Lockdown, and beside it an `Access` object that refuses everything, on
  `org.freedesktop.impl.portal.desktop.tuna` (`crates/shell-host/src/lockdown.rs`).
  `share/xdg-desktop-portal/portals/tuna.portal` advertises only Lockdown.
- Runa draws a consent question for the Accounts portal alone, under `org.tuna.Shell.Access`
  (`runa/src/access.rs`). Only that portal may ask, the buttons are always Deny and Allow, and
  there are no choices and no request object.
- The Accounts portal asks Runa when it can verify it, and else the GTK backend
  (`crates/portal-accounts/src/host.rs`, `shell.rs`).
- Runa is the default since 2026-12-26 ([ADR 0027](0027-rune-shell.md#the-switch)). The GTK shell
  has no such dialog. It is deprecated and gets fixes only, and new shell features go to Runa
  ([ADR 0027, amendment](0027-rune-shell.md#amendment-2026-12-29-the-gtk-shell-is-deprecated)).
  It stays Runa's fallback where Runa can't draw.

In `xdg-desktop-portal` 1.20.3 the camera, location, screenshot, wallpaper and background portals
call `AccessDialog`:

| Portal | What is saved | The app's `Request.Close` while the question is up | The frontend waits |
|---|---|---|---|
| Camera | Any answer but 0 as a refusal, if nothing was saved; nothing on a D-Bus error | Reaches the backend | Without limit |
| Location | Any answer but 0 as a refusal; nothing on a D-Bus error | Blocked until the question is over | GDBus's default, 25 s |
| Screenshot, wallpaper | Any answer but 0 as a refusal, if nothing was saved; nothing on a D-Bus error | No backend request to close yet, and blocked too | 25 s |
| Background | Nothing, whatever the answer | Blocked until the question is over | Without limit |

Close is blocked because these four hold the request's lock across the synchronous call, and
`Request.Close` takes the same lock. So does the clean-up when an app leaves the bus.

Background asks only for an app whose stored permission is `ask`. It treats every answer but 0,
and a failed call, as not allowed, and then deletes the app's autostart file, also one that was
already there.

## Options

1. **Runa serves `Access` in `tuna.portal`.** The question matches the shell and follows Dark
   Style, and the code that grants permissions is written once. The dialog stays light until it is
   routed to.
2. **The GTK shell gets the dialog too, before the switch.** The light dialog goes sooner. It is a
   new feature in a deprecated shell, so it needs an exception to ADR 0027's amendment from the
   owner, and the security-sensitive code is written and reviewed twice.
3. **Keep `Access=gtk;` and darken GTK 3.** Setting `gtk-theme` with Dark Style changes every GTK 3
   app, and overrides the user's theme. Setting `GTK_THEME` on the portal's service is fixed, so it
   would be dark in light style too. Neither makes the dialog look like the shell.
4. **Keep it as it is.** No work and no risk; the issue stays.

## Decision

Option 1. One `impl.portal.Access` serves every permission, under the Tuna backend's name rather
than a second private one, because the frontend only calls the backend that the routing names.

The order is:

1. Runa's dialog grows to the contract below and replaces the refusing object on
   `org.freedesktop.impl.portal.desktop.tuna` in Runa. It stays on `org.tuna.Shell.Access` too,
   where the Accounts portal calls it. No routing changes.
2. Once Runa is the default, which it has been since 2026-12-26, in one change. It is due now:
   - `tuna.portal` advertises `Access`, and `tuna-portals.conf` says `Access=tuna;`.
   - The GTK shell, which is then the fallback, passes `AccessDialog` and `Close` on to the GTK
     backend instead of refusing, for the same two callers as below. It turns an answer of 2 into a
     D-Bus error. This is a fix that
     keeps the fallback working, not a new dialog. There the question stays light, and the GTK
     backend's dialog behaves as today on a lock and on a caller that stops waiting.
   - The Accounts portal (`crates/portal-accounts/src/host.rs`, `shell.rs`) asks the verified shell
     under the Tuna backend's name, and Runa drops `org.tuna.Shell.Access`. The connection that owns
     the name must be one the compositor names as the shell's. The portal keeps the GTK backend as
     its fallback for a shell it cannot verify, so its question can then still be the light one.

     This must not land before the GTK shell stops refusing: the Accounts portal would ask the GTK
     shell's refusing object and save its refusal.

Runa's dialog must do all of this before it is routed to:

- **Callers:** only the owner of `org.freedesktop.portal.Desktop`, and the Accounts portal. The
  Accounts portal keeps verifying the shell, as it calls the backend directly.
- **Request:** `title`, `subtitle`, `body`, `app_id`, and the options `grant_label`, `deny_label`,
  `icon`, `modal` and `choices`, with the chosen values returned. `parent_window` for a modal
  question. Without labels the buttons read "Deny Access" and "Grant Access", as GTK's do: the
  camera portal passes none.
- **Modal:** `parent_window` is accepted and not used: Runa's dialog is a shell surface above the
  app windows, not a child of one. `modal` must be a boolean, and every question is modal whatever
  its value. The dialog takes all keys, and the pointer on the monitor it is on. It is one surface,
  so windows on other monitors still take the pointer.
- **Icon:** a themed icon's name only, drawn in its symbolic form. No file path or URI is loaded.
  An empty or unknown name shows no icon; a value that is no string is an error.
- **Answers:** 0 only for a press of the grant button, and 1 only for a press of the deny button.
  Everything else is a **D-Bus error**, and 2 is never answered, so that no refusal is saved that
  nobody made. That includes Escape, closing the dialog, the quiet period after Escape, a lock or a
  lock state not yet known, a full queue, a missing or malformed argument, a text too long to show,
  `Request.Close`, the deadline below and a caller that left. The Accounts portal already reads an
  error as no verdict.
- **Close:** `org.freedesktop.impl.portal.Request` at the request's handle. A Close takes the
  question away and ends the call with an error. The GTK backend answers 2 there, which must not
  be copied: for the camera it would save a refusal.
- **Deadline:** every question ends with an error 20 s after it arrived, the time in the queue
  included. The backend cannot reliably tell which portal asks, and three of them stop waiting
  after 25 s without telling it. A question left on the screen would take an Allow that does
  nothing and would hold up the next one.
- **Lock:** nothing is shown or answered while the session is locked, and a lock ends every open
  question.
- **Input:** Runa's protections carry over: Enter denies, neither button counts until the question
  has been seen, one question at a time, and a quiet period after Escape.

The refusing object answers 1. It is not routed to in the packaged session, but where it is, camera,
location, screenshot and wallpaper refusals are saved. No routed session may keep that answer.

## Consequences

- Under Runa the light dialog of #3589 is gone. Under the GTK shell, the fallback, the question
  is still the GTK backend's and stays light.
- A person has 20 s to answer. After that the app is not allowed, nothing is saved, and it may ask
  again.
- A background question that ends without Allow (Escape, lock, full queue, deadline) turns off an
  autostart the app already had. This is **accepted**: the frontend does it for every
  answer but 0, so the backend cannot avoid it without granting, and Escape on the GTK dialog does
  the same today. The deadline and the lock make it happen where today's dialog would wait. The
  implementation must say so in the user-facing or security docs it updates.
- A shell that is not running means the call fails and nothing is granted. The routing picks a
  backend by what is installed, so GTK does not step in while the shell restarts.
- To move with step 1, as Escape and the other endings become errors: `runa/src/access.rs` and its
  tests, `runa/consent` and [Runa's prompts spec](../spec/runa/prompts.md).
- Moved with step 2:
  - `runa/src/access.rs`, `runa/consent` and the prompts spec again, for the private name and "No
    portal configuration changes";
  - `crates/portal-accounts/src/host.rs` and `shell.rs`, with their tests;
  - `crates/shell-host/src/lockdown.rs` and its tests, which expect the answer 1;
  - `scripts/lib/gtk-privacy-portal-proof.py` and `gtk-privacy-portal-proof-tests.py`, which require
    `Access=gtk` and only Lockdown in `tuna.portal`;
  - `packaging/marlin/vm-lane/core-apps/native.py`, which expects the camera dialog from the
    `xdg-desktop-portal-gtk` process;
  - `scripts/lib/core_apps.py` (`portal()`), which presses the camera dialog's buttons by their
    labels at once, before Runa's dialog counts a press;
  - the consent journeys in `tests/portal-reference/`, which copy the routing file and answer the
    dialog;
  - `scripts/tuna-accounts-portal-proof`, `scripts/tuna-accounts-flatpak-proof` and
    `scripts/lib/tuna-consent-stubs.py`, where they stand in for or answer the shell or the GTK
    backend;
  - [the security model](../security-model.md), [privacy enforcement](../privacy-enforcement.md),
    [Screenshot consent](../portal-screenshot-consent.md),
    [portal services](../portal-service-integration.md) and the parity row
    [P-EX-ACCOUNTS](../parity/P-EX-ACCOUNTS.md).
- The gate for step 2 asks through the installed frontend (`runa/consent`, and
  `crates/shell-host/tests/access_portal.rs` for the GTK fallback). In Runa: Allow, Deny, Escape with nothing
  saved, a lock, a camera request the app closes with nothing saved, an unanswered screenshot
  question that is gone before 25 s with nothing saved and the next one shown, and the dialog in
  dark and in light. In the GTK fallback: Allow, Deny and Escape with nothing saved.

## Evidence

Read on 2026-12-29, not run: the files named above; `camera.c`, `location.c`,
`screenshot.c`, `wallpaper.c`, `background.c` and `xdp-request.c` of
[xdg-desktop-portal 1.20.3](https://github.com/flatpak/xdg-desktop-portal/tree/1.20.3/src); and
`access.c` and `meson.build` of
[xdg-desktop-portal-gtk 1.15.3](https://github.com/flatpak/xdg-desktop-portal-gtk/tree/1.15.3).
The light dialog is from the audit in #3589 and was not reproduced.
