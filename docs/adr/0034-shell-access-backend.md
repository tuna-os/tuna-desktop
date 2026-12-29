# ADR 0034: The shell as the Access backend for all permissions

- Status: Proposed (security-sensitive; needs the owner's decision). Nothing here is implemented,
  and portal routing is unchanged
- Date: 2026-12-29
- Owner: project
- Related: [#3589](https://github.com/tuna-os/tuna-desktop/issues/3589),
  [ADR 0010](0010-same-uid-trusted-identity.md) (same-user trust limits),
  [ADR 0024](0024-runa-polkit-keyring-consent.md) (dialogs in Runa),
  [ADR 0027](0027-rune-shell.md) (which shell is the default),
  [Screenshot consent](../portal-screenshot-consent.md)

## Context

The permission question of `xdg-desktop-portal` stays light in Dark Style and does not look like
the shell. `packaging/marlin/tuna-portals.conf` routes
`org.freedesktop.impl.portal.Access` to `xdg-desktop-portal-gtk`. That backend is GTK 3 (1.15.3
`meson.build`), which does not follow `org.gnome.desktop.interface color-scheme`. The GNOME backend
is no alternative: its dialog is drawn by GNOME Shell
([Screenshot consent](../portal-screenshot-consent.md)).

What exists today:

- Both shells publish Lockdown, and beside it an `Access` object that refuses everything, on
  `org.freedesktop.impl.portal.desktop.tuna` (`crates/shell-host/src/lockdown.rs`).
  `share/xdg-desktop-portal/portals/tuna.portal` advertises only Lockdown.
- Runa draws a consent question for the Accounts portal alone, under `org.tuna.Shell.Access`
  (`runa/src/access.rs`). Only that portal may ask, the buttons are always Deny and Allow, and
  there are no choices and no request object.
- The Accounts portal asks Runa when it can verify it, and else the GTK backend
  (`crates/portal-accounts/src/host.rs`, `shell.rs`).
- The GTK shell is the default and has no such dialog.

In `xdg-desktop-portal` 1.20.3 the camera, location, screenshot, wallpaper and background portals
call `AccessDialog`. For camera, location, screenshot and wallpaper, **any** answer other than 0
can be saved as a refusal (screenshot and wallpaper when nothing was saved before), including 2.
A D-Bus error saves no refusal for camera, location, screenshot or wallpaper. Background treats a
failed call differently and was not examined further.

## Options

1. **The shell serves `Access` in `tuna.portal`, in both shells.** The question matches the shell
   and follows Dark Style. It is new code that grants permissions, twice while there are two shells.
2. **Keep `Access=gtk;` and darken GTK 3.** Setting `gtk-theme` with Dark Style changes every GTK 3
   app, and overrides the user's theme. Setting `GTK_THEME` on the portal's service is fixed, so it
   would be dark in light style too. Neither makes the dialog look like the shell.
3. **Keep it as it is.** No work and no risk; the issue stays.

## Decision (proposed)

Option 1. One `impl.portal.Access` serves every permission, under the Tuna backend's name rather
than a second private one, because the frontend only calls the backend that the routing names.

The order is:

1. The GTK shell, the default, gets the dialog, and Runa's grows to the same contract.
2. In one later change, `tuna.portal` advertises `Access` and `tuna-portals.conf` says
   `Access=tuna;`. The one file routes both shells, so both must be ready. Until then the refusing
   object stays and GTK stays routed.

A backend must do all of this before it is routed to:

- **Callers:** only the owner of `org.freedesktop.portal.Desktop`, and the Accounts portal. The
  Accounts portal keeps verifying the shell, as it calls the backend directly.
- **Request:** `title`, `subtitle`, `body`, `app_id`, and the options `grant_label`, `deny_label`,
  `icon`, `modal` and `choices`, with the chosen values returned. `parent_window` for a modal
  question.
- **Close:** `org.freedesktop.impl.portal.Request` at the request's handle, so that a request the
  app drops takes its question with it.
- **Answers:** 0 only for the grant button; 1 only for the deny button. Escape, the lock screen, a
  full queue and a text too long to show end in a **D-Bus error**, so that no refusal is saved. The
  Accounts portal already reads an error as no verdict.
- **Lock:** nothing is shown or answered while the session is locked, and a lock ends every open
  question.
- **Input:** Runa's protections carry over: Enter denies, neither button counts until the question
  has been seen, one question at a time, and a quiet period after Escape.

The refusing object answers 1. It is not routed to in the packaged session, but where it is, camera
or location refusals are saved. The new backend replaces it and must not keep that answer.

## Consequences

- A shell that is not running means the call fails and nothing is granted. The routing picks a
  backend by what is installed, so GTK does not step in while the shell restarts.
- To move with the routing change:
  - `scripts/lib/gtk-privacy-portal-proof.py` and `gtk-privacy-portal-proof-tests.py`, which require
    `Access=gtk` and only Lockdown in `tuna.portal`;
  - `packaging/marlin/vm-lane/core-apps/native.py`, which expects the camera dialog from the
    `xdg-desktop-portal-gtk` process;
  - the consent journeys in `tests/portal-reference/`, which copy the routing file and answer the
    dialog;
  - `scripts/tuna-accounts-portal-proof`, `scripts/tuna-accounts-flatpak-proof`,
    `runa/consent` and `scripts/lib/tuna-consent-stubs.py`, where they stand in for or answer the
    GTK backend;
  - [the security model](../security-model.md), [Screenshot consent](../portal-screenshot-consent.md)
    and [portal services](../portal-service-integration.md).
- The gate for the routing change asks through the installed frontend in each shell: Allow, Deny,
  Escape with nothing saved, a lock, and the dialog in dark and in light.

## Evidence

Read on 2026-12-29, not run: the files named above; `camera.c`, `location.c`,
`screenshot.c`, `wallpaper.c` and `background.c` of
[xdg-desktop-portal 1.20.3](https://github.com/flatpak/xdg-desktop-portal/tree/1.20.3/src); and
`access.c` and `meson.build` of
[xdg-desktop-portal-gtk 1.15.3](https://github.com/flatpak/xdg-desktop-portal-gtk/tree/1.15.3).
The light dialog is from the audit in #3589 and was not reproduced.
