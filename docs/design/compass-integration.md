# Compass integration

Status: **proposed**, 2026-12-09. Nothing on the Tuna side is implemented
yet. Compass's first slice (the libadwaita look) is
tuna-os/compass#484. The slices are listed under [Delivery](#delivery).

[Compass](https://github.com/tuna-os/compass) is the owner's keyboard-first
launcher. It is a Rust hard fork of Vicinae with an Iced UI, and it covers
apps, commands, clipboard history, snippets, files, a calculator, emoji,
windows and Raycast-compatible extensions. This document says how Compass
fits into Tuna Desktop: the launch key, the surface it draws on, the
protocols and D-Bus services it needs, search, window switching, the
clipboard, its look, packaging, a local-AI privacy model, and which parts
are off in Tuna and on in Ohio.

## Owner decisions (2026-12-09)

1. Local and AI-assisted search goes through Compass, integrated with
   Tuna. It is not built into the shell.
2. Compass looks like a GTK/libadwaita app by default. It follows
   `org.gnome.desktop.interface` for colour scheme, accent colour, font
   and text scaling, and uses Adwaita colours, Adwaita Sans or Cantarell,
   libadwaita spacing and radii, and symbolic icons.
3. Tuna's shell owns the one clipboard history store
   ([clipboard history](clipboard-history.md), #1556, #1629; client API
   #1651). On Tuna, Compass uses that store instead of keeping its own.
4. Compass stays a general-purpose Vicinae replacement. Tuna is an
   optional layer that Compass switches on when it detects Tuna. It is
   never a dependency (see the next section).

## Summary

- **Compass stays general-purpose.** Every Tuna-specific piece is an
  optional backend behind a trait, chosen by probing for a service at
  run time. Compass's own implementations stay the default on GNOME, KDE,
  wlroots, niri, Hyprland and the rest.
- **Tuna ships nothing of Compass by default.** GNOME 51 has no
  third-party launcher, so Tuna's defaults do not change. Ohio installs
  Compass from FlatPark, gives it a launch key, and pre-grants its access
  to the clipboard history (ohio#98).
- **The Tuna side is three services, each gated by a grant:**
  - the clipboard history API (`org.tuna.Shell.ClipboardHistory1`, #1651);
  - Compass's existing window contract (`org.tunaos.compass.Shell.Windows`
    v4), served by Tuna's shell on `org.gnome.Shell`;
  - a placement rule that floats a launcher's `xdg_toplevel` window
    centred and above other windows.

  Tuna does not open layer-shell, the foreign toplevel list or
  data-control to Compass.
- **Search.** Compass reads GNOME search providers (compass#428), so it
  sees the same results as Tuna's overview. Compass can also serve one
  provider of its own, off by default, so its commands can appear in the
  overview. Clipboard items are never offered there.
- **AI search** is an opt-in Compass provider. It uses local models only,
  makes no network calls by default, and is never on in Tuna or Ohio
  defaults.

## Compass stays general-purpose

Compass must keep working the same way on any Linux desktop and
compositor. Tuna support therefore follows these rules:

1. **Probe the capability, not the desktop.** A Tuna backend is used only
   when its D-Bus service has an owner, reports a `Version` that Compass
   speaks, and grants access. The desktop name is only a hint. It
   decides which setup tips `compass doctor` and the hotkey guide show.
2. **Detecting Tuna.** Tuna exports `XDG_CURRENT_DESKTOP=Tuna:GNOME`
   (`docs/environment.md`), and its GTK shell owns `org.tuna.Shell` (its
   `GApplication` id). Today Compass's `desktop_is_gnome` matches
   `Tuna:GNOME`, so on Tuna Compass behaves as it does on GNOME: it looks
   for its GNOME Shell helper extension, does not find one, and
   degrades. Compass should add `desktop_is_tuna` (the `Tuna` component,
   or an owner for `org.tuna.Shell`) and check it before GNOME. It changes
   only the hints: "the helper extension is not needed on Tuna; grant
   access in Tuna's prompt".
3. **One trait per capability, with Compass's own backend as the
   default.**

   | Capability | Trait in Compass | Default backends (unchanged) | Tuna backend (optional) |
   |---|---|---|---|
   | Clipboard history | the clipboard store and monitor behind `ClipboardBackend` | `compass-clipboard` (SQLite), fed by the GNOME helper extension or `ext`/`wlr-data-control` | `org.tuna.Shell.ClipboardHistory1` (compass#480) |
   | Windows | `WindowBackend` / `compass-platform-linux::compositor::Provider` | Hyprland, niri, KWin, the GNOME helper extension | none in Compass: Tuna serves Compass's own `org.tunaos.compass.Shell.Windows` contract, which the GNOME helper extension also serves |
   | Launcher surface | `compass-wayland::layer_shell::decide_surface` | layer-shell where it is advertised, else `xdg_toplevel` | none: Tuna hides layer-shell, so Compass picks `xdg_toplevel`, and Tuna places it |
   | Hotkey | GlobalShortcuts portal | the portal, or the compositor's own config | the portal (Tuna's GNOME provider, #776) |
   | Look | Settings portal | the portal, or `gsettings` | the same |

4. **No Tuna-only assumptions in core.** `compass-core` and `compass-ui`
   never name Tuna. Tuna clients live in a Linux-bound crate. The
   clipboard client goes next to `compass-shell`, on the
   `MAY_BE_LINUX_BOUND` list that `the_seam_holds.rs` checks.
5. **Fall back without asking twice.** If the Tuna service is missing,
   is turned off (`Disabled`), or the user refuses it (`NotAllowed`
   after Tuna's one prompt), Compass returns to its own backend for the
   session. A denial is remembered by Tuna, so Compass asks only once.
6. **Packaging stays desktop-neutral.** There is one Flatpak
   (`org.tunaos.compass` on FlatPark) for every desktop. The only
   Tuna-specific line is a `--talk-name` for
   `org.tuna.Shell.ClipboardHistory`. On a desktop where nothing owns that
   name, the line does nothing.
7. **The libadwaita look is the default style everywhere.** It follows
   the Settings portal wherever the portal exists. Compass's other themes
   (Catppuccin, Nord, user theme files) stay available, and a chosen
   theme keeps its own colours instead of taking the desktop accent.

## What Tuna offers Compass today

Checked at origin/main `e7b745693`, against `docs/protocols.md` and
`docs/security-model.md`.

| Compass needs | Used for | On Tuna today | Plan |
|---|---|---|---|
| `zwlr_layer_shell_v1` | an overlay surface with exclusive keyboard focus | **Refused.** Only the supervised shell process may bind it. Every other client's registry omits it, and a blind bind is a protocol error (#1048). | Keep refusing. Compass already falls back to `xdg_toplevel` when the global is missing (`decide_surface`). Tuna adds a launcher placement rule (slice T1). |
| `ext_foreign_toplevel_list_v1`, `wlr-foreign-toplevel-management` | listing and focusing windows | **Refused** (list is shell-only), or not offered (management) | Tuna serves Compass's window contract over D-Bus, with a grant (slice T2) |
| `ext`/`wlr-data-control` | clipboard monitoring | **Not offered**, deliberately ([clipboard history](clipboard-history.md#built-in-not-an-extension)) | Use `org.tuna.Shell.ClipboardHistory1` (#1651, compass#480) |
| `org.gnome.Shell.Introspect.GetWindows` | window list on GNOME | shell and portal backends only | Not for Compass. T2 is the narrower surface. |
| `org.freedesktop.portal.GlobalShortcuts` | the launch key | works through xdg-desktop-portal-gnome's provider. Acceptance is still open in #776. | Ohio binds it (see [Launch key](#launch-key)) |
| `org.freedesktop.portal.Settings` | colour scheme, accent, font, text scaling | works (GNOME portal backend) | Compass follows it live (compass PR, slice C1) |
| `wp_security_context_v1` | Flatpak identity | the Flatpak's app id is known to the compositor and is reliable | used to identify Compass for T1 and T2 |
| `xdg_activation_v1` | taking focus when the hotkey fires | compositor-minted tokens | Compass's window takes focus with the token from the portal's `Activated` signal (T1) |
| Wayland virtual keyboard, `zwp_input_method` | pasting into the previous app | privileged, so a sandboxed client is refused | The clipboard API's `Paste(id, shift_app_ids)` makes the compositor send the keys itself |

## Launch key

GNOME 51 binds `<Super>space` to `switch-input-source`, `<Alt>F2` to the run
dialog, and `<Super>` to the overview. Compass's default trigger is
`super+space`, requested through the GlobalShortcuts portal.

- **Tuna:** no change. GNOME's bindings stay, and Compass is not installed.
  A user who installs Compass gets the portal's consent dialog for its
  trigger. If the key is taken, Tuna's GlobalShortcuts provider must report
  the conflict instead of silently shadowing the compositor's grab.
- **Ohio (recommended):** Compass on `<Super>space`, as Bluefin users of
  Vicinae already have it. Ohio's dconf moves `switch-input-source` to
  `<Shift><Super>space` plus `XF86Keyboard`, and the backward switch to
  `<Shift>XF86Keyboard`. Most single-layout users never press
  input-source switching. Users with several layouts still have a chord
  for it. The alternative is to replace `<Alt>F2` (Compass runs commands,
  so it covers the run dialog), but that key is harder to discover. This
  is an owner decision ([Decisions](#decisions-needed), 1).
- **Overview search stays GNOME's.** `<Super>` and typing in the overview
  keep working as GNOME 51 does. Compass is a second, faster entry
  point, not a replacement for the overview.

## Surface, focus and keyboard

Tuna gives Compass an `xdg_toplevel` window. Without a rule, the
compositor treats it as an ordinary app window:

- in scroll mode it joins the strip;
- it appears in Alt+Tab and the overview;
- it gets the usual placement and focus rules.

**Slice T1: launcher placement rule.** This is a compositor rule for a
toplevel whose verified app id is in the new key
`org.tuna.shell.launcher app-ids`. The default is `[]`; Ohio sets
`['org.tunaos.compass']`.

- **Identity.** The app id comes from the Flatpak's security context,
  never from the client's `set_app_id`. A host (non-Flatpak) Compass
  does not qualify, because any client can claim an app id. It still
  works, as an ordinary window.
- **Placement.** The window floats, centred on the output with the
  pointer, above normal windows and below the shell's own popups and the
  lock screen. It stays out of the scroll strip, Alt+Tab, the overview
  and the dock. It is not tiled, and it is never treated as the
  "previous window" for focus return.
- **Focus.** When the GlobalShortcuts `Activated` signal carries an
  activation token, the window takes keyboard focus on `present`. When
  the window loses focus or closes, focus returns to the window that
  had it, which is the window Compass's paste action targets.
- **Not layer-shell.** A layer surface could draw over the shell's
  panel and imitate the shell's own prompts. That is why #1048 limits
  layer-shell to the shell. The placement rule gives Compass what it
  needs without that power. Revisit only if T1 proves insufficient.

## Search

Today Tuna's overview search runs app results plus GNOME's remote search
providers (`crates/shell-common/src/providers.rs`). It follows GNOME 51's
discovery, `org.gnome.desktop.search-providers` settings, a 5 s deadline,
and cancellation. #1646 tracks the search-overlay redesign (off by
default).

Integration runs in both directions, and neither is required:

1. **Compass reads the providers (compass#428).** Compass discovers
   `gnome-shell/search-providers/*.ini` and calls `SearchProvider2` the
   same way, honouring the same `org.gnome.desktop.search-providers`
   keys. Results then match the overview's on every GNOME-based desktop,
   Tuna included. This is Compass-only work.
2. **Compass serves a provider (slice C3, default disabled).** Compass
   ships `org.tunaos.compass.search-provider.ini` with
   `DefaultDisabled=true` and serves its root search: commands,
   extensions, snippets by name, and quicklinks. **Clipboard history,
   window titles and AI results are never served this way**, because
   every provider's results go to whichever shell asks. `LaunchSearch`
   opens Compass with the query, which is how "more results" in the
   overview hands off. Users and Ohio switch it on through GNOME's own
   `enabled` key. Tuna needs no code for this.
3. **Hand-off from the overview (later).** If the search overlay (#1646)
   gains GNOME's Ctrl+Enter action, it can call Compass's `LaunchSearch`
   when Compass is the chosen provider. Nothing is built into the shell
   for this.

### Local and AI-assisted search (owner decision 1)

This lives in Compass as an opt-in search provider. It is not a shell
feature, and it is not a Tuna extension.

- **Off everywhere by default:** off in Tuna, in Ohio and in Compass. The
  ahead-of-gnome document asks whether this is acceptable at all
  (#1641, decision 5). This design assumes it is acceptable only as an
  opt-in.
- **Local only.** Models run on the machine. Compass ships no model and
  downloads none without an explicit action. The provider talks only to a
  local endpoint (a Unix socket, or `localhost` such as an Ollama or
  llama.cpp server the user runs). A remote endpoint needs a separate
  setting that says "This sends your queries off this computer".
- **Indexes only what the user chooses**: folders picked in the
  provider's settings, never the whole home directory, never clipboard
  history, never window titles. The index sits under Compass's data
  directory, and a "Delete index" action removes it.
- **No network by default.** The Flatpak has `--share=network` for store
  extensions, so the rule is enforced in the provider's code: it makes no
  request unless the configured endpoint is local or the user turned on
  the remote setting. A test checks this.
- **Results are labelled as generated**, and every one links to its
  source document.
- **Contribution policies.** GNOME has no project-wide AI policy, but
  extensions.gnome.org bans AI-generated extensions, and several GNOME
  apps refuse LLM-written contributions (see
  [ahead of GNOME](ahead-of-gnome.md#policy-notes)). COSMIC's policy was
  not checked for this document. Check it before sending anything to
  pop-os. This work stays in tuna-os repositories. Anything sent upstream
  follows the receiving project's rules.

## Windows

Compass already speaks a small, versioned window contract,
`org.tunaos.compass.Shell.Windows`, version 4: `ListWindows`,
`ActivateWindow`, `CloseWindow`, `WindowsChanged`, `ListWorkspaces` and
`ActivateWorkspace` (`compass-shell/dbus/`). Its GNOME helper extension
serves the contract at `/org/tunaos/compass/Shell/Windows` on the
`org.gnome.Shell` bus name. Compass's Flatpak already has
`--talk-name=org.gnome.Shell`.

Tuna's GTK shell owns `org.gnome.Shell`. **Slice T2: Tuna serves the same
contract on the same path**, relaying to the compositor the way
`introspect_forward.rs` relays `Introspect`. Compass needs no new code
and no Tuna-specific backend for windows. Gating:

- a `list-windows` grant with the same caller identity, prompt and
  allowed/denied lists as the clipboard API's `read-clipboard-history`.
  Both grants live in `org.tuna.shell.launcher`
  (`list-windows-*-clients` and `clipboard-history-*-clients`), and Ohio
  pre-grants `org.tunaos.compass`;
- denied while locked;
- `ActivateWindow` and `ActivateWorkspace` go through the compositor's
  normal focus path. `CloseWindow` sends `xdg_toplevel.close`, the same
  as the window's close button;
- the contract's optional geometry keys are left out. Titles, app ids,
  pids, workspace indices and focus are enough for switching.

The shell's own control socket and `tuna-ctl` stay private to the shell.
Compass never gets them.

## Clipboard (owner decision 3)

Tuna's compositor owns the one history store, which the
[clipboard history](clipboard-history.md#the-store-and-its-client-api)
design covers (#1629, API #1651). On Tuna, Compass's clipboard view is
built on `org.tuna.Shell.ClipboardHistory1` (compass#480):

- Compass uses it only when the name has an owner, `Enabled` is true,
  and Tuna grants access. Otherwise Compass keeps its own SQLite store
  and monitor.
- While the Tuna backend is in use, Compass does not ingest copies
  itself. There is one history, and Tuna's privacy rules hold:
  sensitive copies never appear, and nothing is recorded while locked.
- `List` and `Changed` drive the view, `Get` supplies full text,
  `Select` copies, `Paste(id, shift_app_ids)` pastes, and
  `Delete`/`Clear` remove. Compass's pins and keywords stay in a small
  table keyed by Tuna's item id until Tuna adds `Pin`.
- If GNOME later publishes an official history interface, it becomes one
  more Compass backend. Compass's own store remains the fallback on other
  desktops.

**Recommendation on the overlap:** do not build two histories on Tuna.
Tuna's store is the only one that can do all three of these:

- see every copy without data-control;
- honour the lock screen and the sensitive hint;
- paste with compositor-sent keys.

Compass becomes one view of it, and Tuna's top-bar popover (from the
mockup) is the other.

## Look (owner decision 2)

Compass already draws with Adwaita-mirrored tokens. Its HIG audit
(`HIG-AUDIT.md`) lists:

- 6 px control and 12 px boxed-list radii;
- the 6/12/18/24 spacing scale;
- libadwaita's light and dark palettes;
- the nine libadwaita accents with libadwaita's Oklab "standalone"
  adjustment;
- symbolic icons;
- the interface font, followed live through the portal.

What was missing:

- the accent was read once, with `gsettings`. Inside the Flatpak that
  reads the sandbox's defaults, so the accent was always blue;
- the accent also overrode a user-chosen theme;
- the cross-desktop `org.freedesktop.appearance accent-color` was not read;
- `text-scaling-factor` (Large Text) was not read at all.

**Slice C1** (compass#484)
reads all of these through `org.freedesktop.portal.Settings`, live,
with `gsettings` as the fallback:

- `org.freedesktop.appearance accent-color`, mapped to the nearest
  libadwaita accent by libadwaita's own rule
  (`adw_accent_color_nearest_from_rgba`), so KDE's or COSMIC's accent
  also becomes an Adwaita one;
- `org.gnome.desktop.interface accent-color`;
- `org.gnome.desktop.interface text-scaling-factor`.

A chosen theme now keeps its own colours. Later Compass slices:

- `org.freedesktop.appearance contrast` (high contrast);
- `enable-animations` / reduced motion;
- following the font size live (today only the family is live).

None of this is Tuna-specific.

## Packaging

- **Compass:** the FlatPark Flatpak `org.tunaos.compass` (Flathub
  runtime), per the Flatpak remote policy: FlatPark only, never the
  tuna-os remote. The package is the same on every desktop. C2 adds
  `--talk-name=org.tuna.Shell.ClipboardHistory`.
- **Tuna Desktop:** ships no Compass and depends on none. It ships the
  services and the keys (`org.tuna.shell.launcher`, with grants empty).
- **Ohio:** preinstalls the FlatPark Compass. Ohio's dconf sets:
  - `app-ids` and the grants (ohio#98 for the clipboard);
  - the launch key and the moved input-source chord;
  - Compass's provider enabled in `org.gnome.desktop.search-providers`.

  Compass then autostarts through its existing Background-portal
  request.

## Defaults

| Item | Tuna | Ohio |
|---|---|---|
| Compass installed | no | yes (FlatPark) |
| `org.tuna.shell.launcher app-ids` | `[]` | `['org.tunaos.compass']` |
| Window contract grant (`list-windows`) | ask on first use | pre-granted to `org.tunaos.compass` |
| Clipboard history (`org.tuna.shell.clipboard enabled`) | off (GNOME 51 has none) | on |
| Clipboard history grant | ask on first use | pre-granted (ohio#98) |
| Launch key | GNOME 51's bindings | `<Super>space` → Compass, input sources on `<Shift><Super>space` (owner decision 1) |
| Compass's search provider in the overview (compass#482) | `DefaultDisabled` | enabled |
| Local AI search provider | off | off |

## Delivery

| Slice | Repo | Issue | Depends on |
|---|---|---|---|
| C1 libadwaita look: accent, text scaling, live, through the portal | compass | compass#484 | — |
| C2 Tuna clipboard backend over `ClipboardHistory1` | compass | compass#480 | #1651 |
| C3 Detect Tuna and pick backends per capability, with hints in `compass doctor` | compass | compass#481 | — |
| C4 Serve a `SearchProvider2` (default disabled, nothing sensitive) | compass | compass#482 | — |
| C5 Opt-in local AI search provider | compass | compass#483 | #1641 decision 5 |
| C6 Read GNOME search providers | compass | compass#428 | — |
| T1 Launcher placement rule for a verified launcher toplevel | tuna-desktop | #1686 | — |
| T2 Serve `org.tunaos.compass.Shell.Windows` v4 behind a `list-windows` grant | tuna-desktop | #1687 | the grant prompt from #1651 |
| T3 Clipboard history API | tuna-desktop | #1651 | #1556 slices 1–3 |
| O1 Ohio: install Compass, key, grants, provider on | ohio | ohio#98 (clipboard grant), ohio#104 | T1, T2, T3 |

Tests on the Tuna side:

- T1: a compositor test that a security-context client whose app id is in
  `app-ids` floats centred, stays out of the strip and Alt+Tab, and
  takes focus with a portal token. A host client claiming the same app id
  does not.
- T2: unit tests that check the wire shape against Compass's checked-in
  XML, and refusal without a grant and while locked. A nested-session
  run with Compass's `window_switcher` checks the end-to-end path.

## Decisions needed

1. **Ohio launch key.** `<Super>space` with input sources moved to
   `<Shift><Super>space` (recommended), or `<Alt>F2`?
2. **Local AI search.** Accept it as an opt-in Compass provider under the
   privacy rules above? (#1641, decision 5.)
3. **Window grant.** Prompt on first use (recommended, the same as the
   clipboard), or treat window titles as less sensitive and allow any
   Flatpak that holds the talk-name?
