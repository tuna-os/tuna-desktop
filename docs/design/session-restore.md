# Session restore: windows and apps back after logout and reboot

Status: **accepted**, 2026-12-10. The owner signed off on the design and
delegated the open questions ("Do all that you can without real
hardware"); the [decisions](#decisions) below settle them. Slice 1 is
#1681, slice 3 #1684, slice 4 builds on both.

The owner asked where GNOME's "restore session" work stands upstream and
how Tuna Desktop should implement it. The short answer: GNOME 51 shipped
only the window-placement half, and no stock GNOME 51 app uses it. The
app-relaunch half is postponed to GNOME 52 or later. Tuna already ships
the window-placement half (P-SY-08), proven with a real GTK app (a pinned
GTK 4.23.2 build, nested, #1631) and across logout and reboot of the
installed image (#1632). Two outputs are proven on virtual
ones (#4017). What is left is to prove it on real hardware with several
monitors and with a stock GTK 4.26 app, harden it, and get ready for the
relaunch half so Tuna can turn it on the day those apps ask for it.

Labels used below: **shipped** (in a stable release), **merged** (on a
main branch or in a development release, not yet in a stable release a
user runs), **proposed** (an open merge request, draft or discussion),
**idea** (a talk or post, with no code).

## Summary

- **The Wayland protocol is shipped.** `xdg_session_manager_v1` v1 is in
  wayland-protocols **1.48** (2026-04-01) under `staging/`. An app opens a
  session, names its toplevels, and on its next run asks the compositor to
  put each one back.
- **Mutter 51 is shipped with it, always on.** Mutter 51.beta ported its
  experimental `xx` version (Mutter 47) to the staging protocol, and 51.0
  advertises the global to every client.
- **GTK 4.24 (GNOME 51) has the code but no switch.** GTK 4.23.0 used the
  protocol and had a public `GtkApplication:support-save` API; 4.23.3
  dropped the public API and deferred the feature to **GTK 4.26**. In 4.24
  nothing can set `support-save`, so **no GTK 4.24 app binds the
  protocol**. Only GTK 4.23.0 to 4.23.2 builds (for example their
  `gtk4-demo`) do.
- **App relaunch is off in GNOME 51.** gnome-session 50.alpha added a
  private `RegisterRestore` API and a relaunch store; 50.rc hid it
  (`RestoreSupported` is always false), and 51.0 still does. GNOME
  Settings 51 hides "Reopen Windows After Login" because of it. The
  public API will be a new **SaveRestore portal**
  ([xdg-desktop-portal#1818](https://github.com/flatpak/xdg-desktop-portal/pull/1818),
  draft).
- **Tuna Desktop matched GNOME 51 when this was written.** The compositor implements
  `xdg_session_manager_v1` v1 (#840), and `org.gnome.SessionManager`
  reports `RestoreSupported` false. The ledger row
  [P-SY-08](../parity/P-SY-08.md) is **pass** for GNOME 51 parity. A
  pinned GTK 4.23.2 app (nested) and the installed logout and reboot path
  are proven; real hardware with several monitors (#4017) and a stock GTK 4.26 app are later,
  unproven scope.
- **Recommendation:** finish and prove the compositor half now (slices 1
  to 3, about 1.5 weeks). Build the relaunch half behind an off switch
  next (slice 4, about 1.5 weeks), using gnome-session 51's private API so
  GTK's existing code works unchanged. Add the portal backend once
  xdg-desktop-portal merges the interface (slice 5). Turn relaunch on by
  default only when GNOME does, unless the owner decides to lead. The
  owner did on 2026-12-31 ([decision 1](#decisions)).

## Full session restore (2026-12-29)

The owner changed the scope: finish a whole session restore for Tuna
Desktop and Ohio, on top of Adrian Vovk's unfinished work, without waiting
for upstream. This supersedes "after upstream" in Layer 3, slice 5 and
decision 6 below. Nothing is submitted to GNOME or Flatpak.

| Part | What it is |
|---|---|
| GTK | `patches/gtk-session-restore/`: GTK 4.24.1 with Vovk's `avovk/async-state-saving` (`GtkRestorable`, `GtkStateNode`, builder `<state>`, his authorship kept), plus GtkApplication and GtkApplicationWindow saving and restoring through it, asynchronously, and registration with the portal, falling back to gnome-session's methods |
| Portal | `patches/xdg-desktop-portal-save-restore/`: xdg-desktop-portal 1.22.1 with `org.freedesktop.portal.SaveRestore` from #1818, fixed and tested |
| Backend | the compositor serves `org.freedesktop.impl.portal.SaveRestore` over the same relaunch store (`tuna-session.portal`) |
| Saving | at logout, restart and power off the compositor sends `SaveHint` as the end is asked for and again once it is confirmed, then waits at most 3 s in all for the answers; a forced logout does not wait. It does the same as the system goes to sleep, or restarts or powers off without asking the session (`systemctl reboot`), holding logind back under its own delay inhibitor, so the lock screen does not wait for it; such a restart also seals the store, so the apps it stops come back |
| Scroll mode | a window's session keeps its strip column, tile order, width, height share, tabbing and full screen |
| Switch | unchanged: `org.tuna.desktop.session app-restore`, on by default since 2026-12-31, in Tuna Settings (hanthor/rune-adwaita) and in GNOME Settings as "Reopen Windows After Login" |

Proven nested (`scripts/tuna-session-restore-full-proof`, G-RESTORE-*)
with the patched GTK's demo app: four windows in two strip columns over
two workspaces come back after logout and login with their text, and after
a kill on the next launch.

A sandboxed app is proven the same way (G-RESTORE-FLATPAK-*, #4015): the
demo as a Flatpak that bundles the patched GTK registers through the
portal, is relaunched with its windows and text, keeps its window session
bound to its app ID, and a second Flatpak can open neither that session
nor the state file. The gate makes a runtime of its own, so that CI does not
wait for Flathub; `scripts/tuna-session-restore-full-proof --gnome-runtime`
does the same on Flathub's GNOME 51 runtime, and passed on 2026-12-31
([run](https://github.com/tuna-os/tuna-desktop/actions/runs/53046325728)). [How Flatpak apps get the GTK](#how-flatpak-apps-get-the-gtk)
is settled below.

### Apps with no support of their own

`org.tuna.desktop.session restore-windows` (#3570, `window_memory.rs`) is a
second switch, also on by default, for the apps that save nothing, which is
most of them. Every few seconds, and once more as the session ends, the
compositor writes the open windows to `$XDG_STATE_HOME/tuna/windows.json`:
app, title, output, workspace, rectangle, state, strip place and order. At
login it starts those apps and, for a minute, puts each window that opens
where the saved one of the same title was, else the app's first.

- **A login that goes wrong.** `windows.opening` stands beside the list from
  the moment the apps are started until they have been up for a minute or
  the session ends in order. A login that finds it, because an app took the
  session down, starts none of them; the next one tries again. Apps whose
  desktop file is hidden from menus are never started.
- **With `app-restore`.** Both can be on. An app that registers to be
  restored is started once, by the relaunch store, and one with a window
  session places its own windows; this list then leaves it alone.
- **With autostart.** An app that systemd's autostart generator starts from
  `autostart/<app-id>.desktop` is not started again; its windows are still put
  back when it opens them. The generator starts no entry that is `Hidden`, has
  `X-systemd-skip` or any `X-GNOME-Autostart-Phase`, is excluded by
  `OnlyShowIn`/`NotShowIn`, is not `Type=Application`, has no `Exec` or names a
  missing `TryExec`, so this list starts those apps.
  `X-GNOME-Autostart-enabled` and `X-GNOME-HiddenUnderSystemd` do not count:
  the generator reads neither. Not checked: whether the program of `Exec`
  exists, and `AutostartCondition` or `X-KDE-autostart-condition`. An entry
  under another file name is not recognised.
- **`save-restore`.** Both switches also need GNOME's
  `org.gnome.desktop.session save-restore` (true by default), and both are
  read at login.
- **Limits.** What a window showed is lost. Several windows of an app return
  only if the app opens them. An app whose ID has no desktop file is not
  started. The list holds window titles, unlike the window-session store.

Proven nested (`scripts/tuna-session-restore-proof`, G-WINDOW-MEMORY*) in both
floating and scroll mode. The installed journey
(`scripts/tuna-corral-journey --session-restore`, steps `sr-memory-*`,
[corral-journey.md](../corral-journey.md)) now has steps for a real logout and
reboot in floating mode, but no run has passed them yet.

Not proven: real hardware and more than one output, the
installed image, and any shipped GNOME app (none calls the save API).
Tuna Settings, drawn with Rune, comes back too: on the page that was
open, in its place, after logout and on the next launch after a kill
(`runa/restore`, nested, through the session manager's `RegisterRestore`
and not yet through the patched portal). Its half is in
hanthor/rune-adwaita, whose README says how another Rune app opts in.
A GTK app keeps only what it implements `GtkRestorable` for; other GTK
apps are relaunched with their windows at most. Tuna's GTK apps find the API
at run time (`crates/restorable`), so the same binaries run on stock GTK and
save nothing there. Extensions saves its open page, beside its window
(G-RESTORE-EXTENSIONS). The transfer app saves its page and the list under
review: restoring reads and checks that file again and never applies it, an
apply is not restored, a missing file gives the start page, and a file named
on the command line wins (G-RESTORE-TRANSFER). The remote help app saves its
window only, never an invitation, code, consent, chosen host or session
(G-RESTORE-ASSIST). GTK registers
an app for restore as it starts, so the run D-Bus starts for the overview's
search does not turn saving on: asked for a window, it leaves and starts an
ordinary run, which restores as any launch does.

## Where upstream is

### The Wayland protocol

| Item | State | Source |
|---|---|---|
| `xdg-session-management-v1` in `staging/` | **shipped**, wayland-protocols 1.48 (2026-04-01), from MR !18 (merged 2026-03-23; first proposed in 2018) | [wayland-protocols!18](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/merge_requests/18), [staging XML](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/blob/main/staging/xdg-session-management/xdg-session-management-v1.xml) |
| Later fixes | 1.49 and 1.50: wording only (`already_added` error since 2026-03-28, grammar, typos); still version 1 | wayland-protocols git log |
| Rust bindings | **merged** in wayland-rs (2026-10-09), `staging` feature | [Smithay/wayland-rs#978](https://github.com/Smithay/wayland-rs/pull/978) |
| Smithay helper | none. Smithay has no `xdg_session` handler; Tuna generates its own server code from the XML | Smithay source search |

The protocol has three objects:

- `xdg_session_manager_v1.get_session(reason, session_id?)` opens a
  session. `reason` is `launch`, `recover` or `session_restore`. With no
  id, or an unknown one, the compositor makes a new session and sends
  `created(id)`. With a known id it sends `restored`. If another client
  takes the session, the old holder gets `replaced`.
- `xdg_session_v1.add_toplevel(toplevel, name)` adds a window under a
  name. `restore_toplevel(toplevel, name)`, sent before the window's
  first commit, asks for its saved state back. `remove_toplevel(name)`
  forgets one window, and `remove` forgets the whole session.
- `xdg_toplevel_session_v1` sends `restored` when state was applied, and
  has `rename`.

The compositor decides what "state" is. The protocol promises the client
nothing about positions. It only says the compositor may restore what it
saved.

### Mutter

| Item | State | Source |
|---|---|---|
| Experimental `xx-session-management-v1`, behind a debug flag | **shipped**, Mutter 47.0 | Mutter NEWS 47.0, !3825 |
| Staging `xdg_session_management_v1` | **shipped**, Mutter 51.beta, advertised to every client in 51.0 | Mutter NEWS 51.beta "Use staging xdg_session_management_v1 protocol [Carlos; !4806]" |
| Store | one file for every session, `$XDG_DATA_HOME/<context name>/session.gvdb`, written 3 s after a change and again at exit (`src/core/meta-session-manager.c`) | Mutter 51.0 |
| State per toplevel | window state (floating, maximized, tiled left or right, fullscreen), rectangle, minimized flag (written, never read back), workspace index | `src/wayland/meta-wayland-xdg-session-state.c` |
| `reason` | read and ignored | `meta-wayland-xdg-session-manager.c` |
| X11 session restore | removed in Mutter 49 ("Drop x11 session restore", !4438) | Mutter NEWS |

An Electron feature request confirms the global is on by default in
GNOME 51.1 on Fedora 45
([electron/electron#56078](https://github.com/electron/electron/issues/56078)).

### GTK

GTK has gone back and forth on this. The GTK NEWS file
([main](https://gitlab.gnome.org/GNOME/gtk/-/blob/main/NEWS)) shows:

| GTK | What happened |
|---|---|
| 4.19.3 | `GtkApplication` talks to the portal, not to session managers; `register-session` deprecated |
| 4.21.x | public `support-save`, `save()`, `forget()`, `save-state`, `restore-state`, `restore-window`; dropped again (!9395) |
| 4.22.0 (2026-03-06) | shipped without it |
| 4.23.0 (2026-04-14) | "xdg-session-management-v1 is used" (!9766, requires wayland-protocols 1.48); "The session saving support is back" (!9623, !9380) |
| 4.23.3 (2026-08-02) | "Session save/restore functionality has been deferred to 4.26"; "Drop public save/restore API" (!10196) |
| 4.24.0 / 4.24.1 (2026-09, GNOME 51) | private plumbing kept, no public switch |
| 4.25.0, 4.25.1 (2026-11) | no change |

How GTK 4.24's private code would work, if `support_save` could be set
(`gtk/gtkapplication-dbus.c`, `gtkapplication-wayland.c`,
`gdk/wayland/gdkdisplay-wayland.c`):

1. At startup GTK calls `org.gnome.SessionManager.RegisterRestore(app_id,
   dbus_name)` and gets `(reason, instance_id, cleanup_ids)`. If
   gnome-session answers `UnknownMethod`, GTK carries on with reason
   `launch` and instance `fallback`.
2. GTK keeps its own state at
   `$XDG_STATE_HOME/<app-id>@<instance-id>.state`. That file holds the
   Wayland session id and one `session-id` per window.
3. GTK calls `get_session(reason, saved id)`, then
   `restore_toplevel(xdg_toplevel, window id)` when each window is
   realized, before its first commit.
4. It emits `restore-window` once per saved window, then the normal
   `activate`/`open`. It autosaves every 15 s and at quit.
5. If the compositor has no `xdg_session_manager_v1`, GTK saves and
   restores size, maximized and fullscreen itself ("fallback state").

`GTK_OVERRIDE_RESTORE_REASON=pristine|launch|recover|restore` forces the
reason for testing. In GTK 4.23.0 to 4.23.2, `gtk4-demo` sets
`support-save` to true and implements `restore-window`, so it is a real
GTK app that uses the protocol.

### gnome-session and GNOME Settings

| Item | State | Source |
|---|---|---|
| XSMP and the old "save session" | **removed**, gnome-session 49.alpha.0 | gnome-session NEWS |
| `RegisterRestore`, `UnregisterRestore`, `DeletedInstanceIds`; a relaunch store; crash detection by watching the app's bus name | **merged** in 50.alpha ("initial plumbing"), still in 51.0 | `gnome-session/org.gnome.SessionManager.xml`, `gsm-session-save.c` |
| `RestoreSupported` | always **false**: 50.rc "Hid availability of session save/restore support. This feature has been postponed"; 51.0 still has `// TODO: For GNOME 50, we've disabled the save/restore feature.` | `gsm-manager.c` `_gsm_manager_set_active_session` |
| `org.gnome.desktop.session save-restore` | **shipped** key, default `true`: "running apps will be saved at log-out time and restored on the next login" | gsettings-desktop-schemas 51.0 |
| GNOME Settings, Multitasking, "Reopen Windows After Login" | **shipped** but hidden; shown only when `RestoreSupported` is true; bound to `save-restore` | gnome-control-center 51.0 `panels/multitasking/cc-multitasking-panel.c` |

The gnome-session 51 code is live even though it is hidden. It creates
the store at `$XDG_STATE_HOME/gnome-session@<session>.state`. At startup,
if the store relaunches anything, it **skips the normal autostart apps**
(`do_phase_startup`). It relaunches each saved instance through its
`<app-id>.desktop` file (`GDesktopAppInfo`), never through a saved
command line. It does not relaunch an instance that crashed
(`CRASH_STATE_INSTANCE_CRASHED`). When the user confirms a logout with
`save-restore` false, it discards the store. Nothing reaches this code
in GNOME 51, because no GTK 4.24 app calls `RegisterRestore`.

The XML comments say `RegisterRestore` is "a private interface between
gnome-session and xdg-desktop-portal". GTK 4.24 still calls it directly.

### The SaveRestore portal

- [Discussion #1698](https://github.com/flatpak/xdg-desktop-portal/discussions/1698)
  proposed it, and
  [xdg-desktop-portal#1818](https://github.com/flatpak/xdg-desktop-portal/pull/1818)
  implements it. That PR is a **draft**, opened 2025-09-25 and last
  updated 2026-03-11.
  - Its companion MRs are
    [gnome-session!162](https://gitlab.gnome.org/GNOME/gnome-session/-/merge_requests/162)
    (backend) and [gtk!8980](https://gitlab.gnome.org/GNOME/gtk/-/merge_requests/8980)
    (client).
  - `org.freedesktop.portal.SaveRestore` v1 has these members:
    - `Register(options) → (session_handle, registration)`. The
      `registration` holds `instance-id`, `restore-reason` (0 pristine,
      1 launch, 2 recover, 3 restore) and `discard-instance-ids`.
    - `DiscardedInstanceIds(session, ids)`.
    - `SaveHint` signal and `SaveHintResponse` (within 3 s).
    - `Quit` signal: save and exit within 3 s, so the system can free
      memory.
  - A clean shutdown closes the portal `Session`. Dropping off the bus
    without closing it counts as a crash.
  - A backend interface, `org.freedesktop.impl.portal.SaveRestore`, ships
    with it.
- xdg-desktop-portal main (2026-12) does not have it.

### The GNOME initiative and its schedule

- Adrian Vovk started the
  [Session Save/Restore initiative](https://discourse.gnome.org/t/introducing-the-session-save-restore-initiative/33127)
  on 2025-12-18 (tracking:
  [GNOME/Initiatives#62](https://gitlab.gnome.org/GNOME/Initiatives/-/issues/62);
  porting guide:
  [wiki](https://gitlab.gnome.org/GNOME/Initiatives/-/wikis/Session-Save-Restore)).
  It aimed at GNOME 50. In March 2026, GTK maintainers postponed GTK's
  part, because the save has to be asynchronous at shutdown.
- At GUADEC 2026, Vovk said it would not make GNOME 51
  ([Linuxiac, 2026-07-24](https://linuxiac.com/gnome-is-building-session-save-and-restore-but-it-wont-make-gnome-51/)).
  Mutter support was landing, the portal still needed work, and KDE and
  Firefox developers had approved its main concepts.
- He also said the user setting should not be exposed until at least
  GNOME's Core apps support it. Apps that do not opt in will not be
  restored.
- Expected next step (an **idea**, no dates promised): GTK 4.26 with
  GNOME 52 (around March 2027) brings the public GTK API back. The portal
  and gnome-session's `RestoreSupported` follow.

### Which apps support it

- **GNOME Core apps: none, in any stable release.** They build on GTK
  4.24, which cannot opt in. The initiative wiki is where apps record
  their porting.
- **GTK 4.23.0 to 4.23.2 development builds:** `gtk4-demo`, and briefly
  `gtk4-node-editor` until !9161 and !9413 removed it.
- **Qt:** QtWayland has a client implementation. KDE says it is
  experimental in Qt 6.11. Qt 6.12.1 binds `xdg_session_manager_v1` by
  default, and its windows are restored on Tuna (**proven**,
  G-SESSION-RESTORE-QT), on these conditions:
  - the app gives each window a role (`QWidget::setWindowRole`);
    QtWayland sends `restore_toplevel` only for those;
  - the app saves `QGuiApplication::sessionId()` and is started again with
    `-session <id>`;
  - Qt's 6.12 branch after 6.12.1 does not bind the protocol when
    `XDG_CURRENT_DESKTOP` contains `GNOME` (Tuna sets `Tuna:GNOME`)
    unless `QT_WAYLAND_ENABLE_XDG_SESSION_MANAGER` is set. Tuna does not
    set it.
- **Electron and Firefox:** no client support yet
  (electron/electron#56078).

### KDE, for comparison

- KWin had experimental `xx` session management in Plasma 6.4, gated by
  `KWIN_WAYLAND_SUPPORT_XX_SESSION_MANAGER=1` on the server and
  `QT_WAYLAND_ENABLE_XX_SESSION_MANAGER=1` on the client
  ([KDE bug 15329, comment 127](https://bugs.kde.org/show_bug.cgi?id=15329)).
  By Plasma 6.8 with Qt 6.12, the Yakuake report shows the staging
  protocol in use without flags. We have not confirmed this in KWin's
  release notes.
- Plasma's app relaunch remains ksmserver's XSMP-based session restore.
  We did not verify how well it works for Wayland-native apps. KDE
  developers have approved the portal's concepts, which is the
  cross-desktop path.
- KWin's X11-only "remember window positions" rule has no Wayland
  equivalent other than the protocol.

## What a GNOME 51 user sees

On an unmodified GNOME 51 session with GNOME's own apps, **windows do
not come back after logout or reboot, and apps do not relaunch.** The
global is advertised, but no GNOME app uses it. A custom client, or a Qt
6.12 app that meets [Qt's conditions](#which-apps-support-it), gets its
window placement back. "Reopen Windows After Login" is not in Settings.

This is the parity baseline. Tuna's P-SY-08 row already records it.

## Tuna today

Tuna has implemented the protocol in `crates/compositor/src/xdg_session.rs`
since #840, as Mutter 51 does, and on purpose differs in a few places:

- The global is advertised at **v1** to every client, including clients
  inside a Flatpak security context.
- The store is JSON at `$XDG_DATA_HOME/tuna/window-sessions.json`, with
  Mutter's keys and state numbers. It is written 3 s after a change and
  synchronously when the compositor exits (the runtime ends its loop on
  SIGTERM, SIGINT and SIGHUP). The directory is created `0700`.
- Saved per toplevel:
  - workspace;
  - floating rectangle;
  - maximized, tiled or fullscreen;
  - the floating rectangle under those states;
  - output name;
  - minimized (written, never restored, as in Mutter).
- State is recorded when a window closes while its session is live, and
  at compositor exit. A session that is destroyed, or a client that
  disconnects, detaches its toplevels first. Their open windows are then
  not recorded again.
- Bounds: 256 sessions (the least recently used go first) of 256
  toplevels each.
  - Data newer than format version 1 restores nothing.
  - A field with the wrong type is skipped, not the whole toplevel.
  - A window returns to its saved output while that is connected, and is
    otherwise moved wholly onto a connected one (matching rule 4).
- Unlike Mutter 51, `already_added`, `invalid_reason` and `rename` are
  honoured.
- `crates/compositor/src/session_manager.rs` reports `RestoreSupported`
  false. It does not implement `RegisterRestore`, so GTK's call gets
  `UnknownMethod`, which GTK treats as "no session manager".
- Proofs: `scripts/tuna-session-restore-proof` (gtk-shell lane:
  G-SESSION-RESTORE, -STATE, -OPTIN, -ORDER, -CRASH) and `crates/compositor/tests/xdg_session.rs`.
  The client in those proofs is Tuna's own Rust example
  (`crates/compositor/examples/tuna-session-restore-client.rs`), not GTK.
  `scripts/tuna-session-restore-outputs-proof` (hotplug lane,
  G-SESSION-RESTORE-OUTPUTS-*) covers two vkms outputs: both, one
  missing, the primary changed and another scale.
  `scripts/tuna-session-restore-gtk-proof` (G-SESSION-RESTORE-GTK*) uses
  a real GTK 4.23.2 app, and the `session-restore-journey` workflow
  covers logout and reboot of the installed session. The same script
  drives a Qt 6.12 app (G-SESSION-RESTORE-QT).
- Not proven: real hardware with several monitors (#4017) and a stock
  GTK 4.26 app.

## Design

Three layers. Each can ship and be judged on its own.

```
        app (GTK 4.26 / Qt / custom)
         |  Wayland                        |  D-Bus
         v                                 v
 [1] tuna-compositor                [2] org.gnome.SessionManager      [3] impl.portal.SaveRestore
     xdg_session_manager_v1 v1          RegisterRestore family             (after xdp#1818)
     window-sessions.json               app-sessions store                  -> calls [2]
         ^                                 |
         +---- restore_toplevel  <---------+ relaunch via <app-id>.desktop at login
```

### Layer 1: the compositor (done; three changes)

**Protocol version.** Stay at v1. That is the only version in
wayland-protocols 1.50 and what Mutter 51 advertises. Keep the vendored
XML in step with upstream; it differs from 1.50 only by a typo fix.

**Store.** Keep `$XDG_DATA_HOME/tuna/window-sessions.json`. A JSON file
is easy to inspect and has bounded size. There is nothing to gain from
copying Mutter's GVDB: no tool reads it, and the two compositors must not
share a store, because their workspace and output models differ. The
file is already written `0600` and atomically: a temporary file is
synced, then renamed over the old one, in a `0700` directory
(`xdg_session.rs`, `write_atomic`). Two changes:

- Add a test that a truncated or corrupt file restores nothing, is not
  fatal, and is replaced on the next write.
- Record the client's Flatpak sandbox identity with each session (see
  Security).

**Matching rules** (as today, written down here so tests can cite them):

1. Sessions are keyed only by the opaque id the compositor issued: a
   128-bit random UUID.
2. Inside a session, toplevels are keyed by the client's name.
3. Restore applies only to `restore_toplevel` sent before the first
   commit. After that, the request is `already_mapped`.
4. Output: the saved output name, if that output is connected. The
   rectangle moves with it when it stands elsewhere now. If not,
   the output that holds most of the saved rectangle. If none does, the
   primary output. The rectangle is kept as saved when the saved output
   still shows its centre; otherwise it is moved wholly into the chosen
   output's work area, shrinking to fit.
5. Workspace: the saved index, if it exists. Under dynamic workspaces, a
   larger index goes to the last non-empty workspace plus one, as when a
   window is moved there. Check this against Mutter's behaviour before
   relying on it.
6. State: floating rectangle first, then maximized, tiled or fullscreen.
   Fullscreen only on an output that exists. Never minimized.
7. The `reason` argument is ignored, as in Mutter.

**Security.** Who may restore which state:

- Today, as in Mutter, any client that presents a session id takes that
  session over, and the old holder gets `replaced`. Ids are unguessable,
  and an unsandboxed client runs as the user and can read the store file
  anyway, so for unsandboxed clients this is not a new hole.
- For **sandboxed clients** it is a hole: a Flatpak app that learned
  another app's id could take over that app's window layout. Proposed
  rule (a deliberate difference from Mutter):
  - A session created by a client in a security context records that
    context's `(engine, app_id)`.
  - A client in a security context may open only sessions it recorded
    under the same app id.
  - An unsandboxed client may open only sessions with no sandbox owner.
  - Anything else is treated as an unknown id: a new session is created,
    and it is not an error, so nothing leaks about whether the id exists.
- A restored window gets **placement only**. No focus, activation or
  stacking beyond what a newly mapped window gets. It never goes above
  the lock screen or into a layer-shell exclusive zone, and the usual
  placement constraints apply to it.
- While the session is locked, a restore still applies to the window, but
  the window stays hidden behind the lock like any other.
- The store never holds window titles or app content. It holds app-chosen
  names, rectangles, state and output names, and nothing from the app's
  own state file.

### Layer 2: the session manager (app relaunch)

Implement gnome-session 51's private API in
`crates/compositor/src/session_manager.rs`, so GTK's code, which already
calls it, works without changes:

- `RegisterRestore(app_id, dbus_name) → (reason, instance_id, cleanup_ids)`:
  - Look up `<app_id>.desktop`. If it is missing, refuse, so the app is
    never relaunched.
  - Allocate a short instance id prefixed with the Tuna session name, as
    gnome-session does.
  - Watch `dbus_name`: if it drops off the bus without
    `UnregisterRestore`, mark the instance crashed.
  - `reason`:
    - `restore` (3) on the first launch after a clean logout with
      `save-restore` true;
    - `recover` (2) after the app crashed, or the whole session did (the
      store was never sealed);
    - `launch` (1) otherwise.
- `UnregisterRestore(app_id, instance_id)` is a clean quit: forget the
  instance. Keep its id as the app's "next id" so the next normal launch
  gets the last window positions back. This is gnome-session's
  `saved_app_discard_instance` behaviour.
- `DeletedInstanceIds(app_id, ids)` lets the store forget those ids for
  good.
- **Seal** the store when the session starts to end (the QueryEndSession
  and EndSession phases Tuna already runs), so apps that exit during
  logout are not unregistered. **Unseal** if the logout is cancelled.
- **Discard** the store on a confirmed logout when
  `org.gnome.desktop.session save-restore` is false.
- **Relaunch at login:** before XDG autostart runs, launch each saved,
  non-crashed instance through its desktop file. Use the shell's normal
  app-launch path, so apps get their own systemd scope and an activation
  token. Crashed instances are not relaunched, and an app that crashes
  twice in a row on restore is dropped.
  - gnome-session skips the normal autostart apps when it relaunched
    anything. Tuna should **not** copy that: autostart is how the tray,
    Valent and the agents start. See [decision 3](#decisions).
- Store: `$XDG_STATE_HOME/tuna/app-sessions.json`, `0600`, written
  atomically, bounded (64 apps, 16 instances each).
- `RestoreSupported` becomes true only when the owner's switch is on.
  On by default ([decision 1](#decisions)).

**Settings and UI.** Most of this comes free:

- When `RestoreSupported` is true, GNOME Settings 51 shows "Reopen Windows
  After Login" under Multitasking and binds it to `save-restore`. Tuna
  ships GNOME Settings unchanged, so it needs no Settings work.
- Tuna's end-session dialog (the shell's
  `org.gnome.SessionManager.EndSessionDialog`) needs no change. GNOME
  51's dialog has no restore checkbox.
- The Tuna switch is a key, not an environment variable, so it can be set
  per user and flipped in a VM journey:
  `org.tuna.desktop.session app-restore`, default true
  ([decision 2](#decisions)).

### Layer 3: the SaveRestore portal backend (after upstream)

When xdg-desktop-portal merges `org.freedesktop.portal.SaveRestore`, add
`org.freedesktop.impl.portal.SaveRestore` to Tuna's existing portal
backend (`share/xdg-desktop-portal/portals/tuna.portal`,
`org.freedesktop.impl.portal.desktop.tuna`):

- It forwards to Layer 2.
- It emits `SaveHint` when a logout or suspend begins.
- It emits `Quit` for nothing at first. Memory-pressure quitting is a
  separate decision.

Flatpak apps would get relaunch without talking to
`org.gnome.SessionManager`, which the sandbox does not let them reach
anyway.

The owner has since asked for it without waiting: the interface is
carried as patches ([Full session restore](#full-session-restore-2026-12-29)).
A Flatpak app also needs a GTK with these patches, which the GNOME runtime
does not have ([below](#how-flatpak-apps-get-the-gtk)).

### How Flatpak apps get the GTK

A Flatpak uses the GTK of its runtime, so patching Ohio's GTK does nothing
for it. The choice (2026-12-31, #4015): **wait for GTK 4.26 in the GNOME
runtime.** Tuna publishes no runtime or extension, and submits nothing to
GNOME or Flatpak.

| Option | Which apps get it | Cost of security updates |
|---|---|---|
| Each app bundles the patched GTK (what the proof does) | only apps we build ourselves or whose packager takes our patches | the runtime's GTK fixes no longer reach the app: for every GTK security release, rebase the patches, then rebuild, test and publish **each** such app; a missed one stays vulnerable without any sign |
| Tuna publishes a runtime extension with the patched GTK | only apps that declare the extension in their manifest, so each still has to change | one rebuild per GTK release for each runtime branch and architecture, but Tuna becomes the security supplier of another project's toolkit, with a repository and signing key to run, and users keep the old GTK until that rebuild lands |
| **Wait for GTK 4.26 in the GNOME runtime** | every app that opts in and moves to that runtime | none for Tuna: fixes arrive with the runtime, as today |

Reasons: the first two still need each app to change, so neither reaches
the apps people already have, and no shipped app calls the save API yet.
Both would put Tuna between those apps and GTK's security fixes to deliver
a feature no shipped app uses yet. What waiting costs is that Flatpak apps
do not get their contents back until GTK 4.26 (no date is promised) and
they adopt it; until then `restore-windows` starts them again and places
their windows.

**Tuna's own Flatpaks** (the office suite and Compass, #4016) are the
exception: Tuna builds and publishes them anyway, so they may bundle the
patched GTK now, and then own those rebuilds.
[`packaging/flatpak/gtk-session-restore.json`](../../packaging/flatpak/gtk-session-restore.json)
is the module: an app lists it first in its manifest's `modules`, on
`org.gnome.Platform` 51. It needs no permission. Measured on that runtime,
the app grows by 14 MB, the GTK library, plus GTK's translations for the
user's languages (11 MB for all of them, which Flatpak splits by language).
GTK is pinned once in the module, so a GTK security release is one change
there and a rebuild of each app. Drop the module when the app moves to a
runtime with GTK 4.26. The module builds no introspection data, so an app in
Python or JavaScript has to turn that on.

Neither of them uses the module so far (#4016):

- **Letters, Tables and Decks** bring their own documents back on the plain
  GNOME runtime
  ([gtk-office-suite#3607](https://github.com/tuna-os/gtk-office-suite/pull/3607)).
  Each keeps a record of its open documents and the place in each.
  `restore-windows` starts the app again, and the app reads the record.
  Unsaved work comes back from the app's autosave copy, never over the file.
  The app only learns of a logout through GTK's existing session inhibit
  portal. Not proven on an installed Ohio yet.
- **Compass** needs nothing. It is not a GTK app, it starts at login by
  itself, its settings and history are in its database, and it holds no
  unsaved documents.

Look again if GTK 4.26 ships without the API.

### What GTK and apps get for free

| App | Window placement (Layer 1) | Relaunch (Layer 2/3) |
|---|---|---|
| GTK 4.24 (every GNOME 51 app) | no; GTK never binds the global | no |
| GTK 4.23.0 to 4.23.2 apps with `support-save` (gtk4-demo) | **yes**, today | yes, unsandboxed, with Layer 2 on |
| GTK 4.26 apps (expected) | yes | unsandboxed through Layer 2; Flatpak through Layer 3 once GTK uses the portal |
| Qt 6.12 apps with window roles and a saved session id | **proven** (6.12.1; [conditions](#which-apps-support-it)) | no (out of scope) |
| Electron, Firefox, X11 apps | no | no |

Apps that do not opt in are placed as usual. Tuna does not guess at
restoring them (no `/proc` command lines, no heuristics), as upstream
decided.

## Testing

**Unit tests** (compositor):

- Existing tests stay.
- Add tests for the sandbox-owner rule (spoof and cross-app cases), the
  atomic write and truncation recovery, and the matching rules above that
  have no test yet.
- Layer 2: reason computation (clean, crashed instance, crashed session,
  `save-restore` false), seal and unseal, discard, bounds, a missing
  desktop file.

**Nested proof with a real GTK app** (slice 1). Build GTK **4.23.2**,
pinned by tag and commit, once into a cached proof image, and run its
`gtk4-demo`, which sets `support-save`:

1. Start nested `tuna-compositor`, with a private bus and
   `XDG_STATE_HOME`/`XDG_DATA_HOME`.
2. Launch `gtk4-demo`, move and resize its window with real `xdotool`
   input, and send it to workspace 2.
3. SIGTERM the compositor. Start it again, and launch `gtk4-demo` again.
4. Assert the window is back at that geometry on workspace 2.
   `GTK_DEBUG=session` logs show `session restored` and
   `Found saved session ID`.
5. Negative controls:
   - the same binary with `GTK_OVERRIDE_RESTORE_REASON=pristine` is placed
     as usual;
   - a GTK 4.24 app (gnome-text-editor) is placed as usual, which proves
     the GNOME 51 baseline.

When GTK 4.26 ships, switch the pin to it. Assertion names:
`G-SESSION-RESTORE-GTK`, `G-SESSION-RESTORE-GTK-PRISTINE`,
`G-SESSION-RESTORE-GTK424`.

The same image holds Fedora 45's Qt 6, and `qt.py` restores a two-window Qt
app (`qt-client.cpp`) the same way, with a control run that passes no
`-session`: `G-SESSION-RESTORE-QT`.

**VM journey** (slice 2), a Corral journey on the published Marlin image:

1. Log in through the real greeter.
2. Start the restore client (shipped in the test payload, not in the
   package) and a Qt 6 app if the image has one.
3. Move windows with real noVNC input.
4. Log out from the power menu, then log in again. Assert placement.
5. Reboot (`systemctl reboot` from the power menu), then log in again.
   Assert placement.
6. Record the image digest and the package version.

This also answers the ordering risk below: whether app scopes stop before
the compositor writes at reboot.

**Layer 2 proof** (slice 4), nested:

1. Turn the switch on. GNOME Settings' Multitasking panel shows the row:
   check its accessibility tree.
2. Run `gtk4-demo` 4.23.2, then end the session through
   `org.gnome.SessionManager.Logout(1)` and start it again.
   - Assert it is relaunched with reason `restore` and its window is
     placed.
   - Kill it with SIGKILL and restart: assert it is not relaunched, and
     that its next manual launch gets `recover`.
   - Set `save-restore` false, then log out and in: assert nothing is
     relaunched.
3. With the switch off, `RestoreSupported` is false and the Settings row
   is hidden.

## Slices

| # | Slice | Depends on | Effort | Issue |
|---|---|---|---|---|
| 1 | Nested proof with a real GTK app (GTK 4.23.2 `gtk4-demo`), plus GNOME 51 negative control | none | 2 to 3 days (mostly the cached GTK build) | #1631 |
| 2 | Installed logout and reboot journey on Marlin; fix write ordering if the journey shows app scopes stop first | none | 3 to 4 days | #1632 |
| 3 | Hardening: sandbox-owner binding of sessions, truncated-store recovery test, matching-rule tests | none | 1 to 2 days | #1633 |
| 4 | App relaunch: `RegisterRestore` family, sealed store, relaunch at login, `save-restore`, the switch | 3 | 6 to 8 days | #1634 |
| 5 | SaveRestore portal backend, with the portal and GTK patches carried (see [Full session restore](#full-session-restore-2026-12-29)) | 4 | 3 to 5 days | #1635 |

Tracking: #338 (P-SY-08). Slices 1 to 3 move P-SY-08 from partial to pass
for GNOME 51 parity: the ledger row cites their assertions. Slices 4 and
5 go beyond GNOME 51 and keep their own ledger notes until GNOME enables
the feature.

Restore with several monitors on real hardware is still unproven
(#4017); it needs a person and is not a slice.

## Risks

- **Upstream may change the GTK and portal APIs again.** GTK has dropped
  and re-added its public API twice. Mitigation: Layer 2 implements only
  gnome-session 51's existing private methods, which GTK 4.24 already
  calls, and Layer 3 waits for the merge.
- **Shutdown ordering.** At reboot, systemd may stop app scopes before
  the compositor. A client that disconnects first detaches its toplevels
  without recording them, so its latest layout is lost. Mutter has the
  same rule; gnome-shell avoids it at logout because the shell exits
  first. Slice 2 measures it. If it happens, record each live toplevel's
  state when its session is destroyed by a client disconnect during the
  session's END phase only, so normal quits keep Mutter's semantics.
- **Apps the portal has no name for.** The portals take a host app's id from
  its `app-*` systemd unit, or from GTK's `Registry.Register` call if that is
  the app's first one. A PyGObject app opens its display on import, before it
  has an id, so only its unit names it. Started without one (from a terminal,
  or by plain `systemd-run`), it falls back to `RegisterRestore`. Apps Tuna
  launches or relaunches get a unit.
- **Relaunch storms and crash loops.** Restoring many apps at login
  competes with autostart and with the shell's startup. Mitigation:
  relaunch after the shell is up and in a bounded series; drop an app
  that crashes during restore.
- **Workspace model.** Under GNOME dynamic workspaces, a saved index can
  point past the last workspace. Rule 5 needs checking against Mutter 51
  in a GNOME VM before it is called parity.
- **Divergence from Mutter on security** (sandbox owner). A Flatpak app
  that moves between engines, or changes app id, loses its layout. That
  is acceptable, and is recorded in the ledger's Differences column.
- **Qt apps already restore on Tuna** (on the
  [conditions above](#which-apps-support-it)), unlike GNOME's own apps
  on stock GNOME 51. That is not a divergence: Mutter restores Qt apps too. The Yakuake
  bug shows Qt's per-screen geometry can be wrong. Treat Qt reports as Qt
  bugs unless the store shows the compositor saved the wrong rectangle.
- **The parity optics.** Turning on relaunch before GNOME does makes Tuna
  differ from GNOME 51 in a user-visible way. The owner accepted that on
  2026-12-31; P-SY-08 records it as a deviation.

## Decisions

Settled 2026-12-10 under the owner's delegation. Each records what was
asked, the choice and why.

1. **Lead or follow: build it, ship it off.** App relaunch (Layer 2) is
   built completely in Tuna now, behind a switch that is **off by
   default**. With it off, Tuna answers exactly as GNOME 51 does:
   `RestoreSupported` is false and the `RegisterRestore` family answers
   `UnknownMethod`, so GTK carries on without a session manager. Why: the
   owner's rule is to build features completely in Tuna first, and the
   parity rule is that the default matches GNOME 51. A user, or Ohio's
   dconf, can turn it on. Revisit the default when gnome-session turns
   `RestoreSupported` on.
   **Changed by the owner on 2026-12-31 (#4019): both switches,
   `app-restore` and `restore-windows`, are on by default.** Turning off
   "Reopen Windows After Login" turns both off. The verification still
   owed for that default:
   - [ ] The installed Ohio proof passes
   - [ ] `restore-windows` passes a real logout and reboot
   - [ ] Logout waits for apps to save
   - [ ] Several monitors are proven
   - [ ] The time from login to a usable desktop, with ten apps coming
     back, is measured against none (nested only so far,
     [below](#login-time-with-ten-apps-coming-back))
   - [ ] Someone has used it daily for a week
2. **The switch is `org.tuna.desktop.session app-restore`, a boolean,
   default true since 2026-12-31**, in Tuna's own schema file
   (`share/glib-2.0/schemas/org.tuna.shell.gschema.xml`, which already
   holds every Tuna-only key and is packaged everywhere). Reusing GNOME's
   `org.gnome.desktop.session save-restore` alone was rejected: its
   default is true, so it would have turned relaunch on for everyone. With the
   switch on, `save-restore` keeps GNOME's meaning: GNOME Settings 51 shows
   "Reopen Windows After Login", bound to it, and a confirmed logout with
   it false discards the saved apps. The switch is read when the session
   manager starts, so changing it takes effect at the next login.
3. **Autostart runs as usual when apps are relaunched.** gnome-session
   skips XDG autostart when its store relaunched anything; Tuna does not.
   Autostart is how the tray, Valent and the agents start, and skipping it
   would leave a restored session without them. An autostarted app that
   also saved an instance can then run twice; the relaunch is the one
   that registers with reason `restore`. This is a deliberate difference
   from gnome-session, recorded in P-SY-08.
4. **Sandbox-owner rule: accepted** (owner decision, slice 3, #1684), as a
   deliberate difference from Mutter recorded in P-SY-08 and
   `docs/protocols.md`.
5. **GTK for the proof: a pinned GTK 4.23.2 build** (owner decision, slice
   1, #1681), cached in CI, until GTK 4.26 ships the API again.
6. **Upstream comment on xdg-desktop-portal#1818: not now.** Tuna comments
   once Layer 2 has run on real sessions and there is a concrete
   finding, for example asking that `SaveHint` also be sent at suspend.
   That follows the rule of finishing a feature in Tuna before
   upstreaming. The PR is a draft with no activity since 2026-03; slice 5
   stays blocked on it.

Implementation notes for slice 4, where it narrows the design above:

- Relaunch runs in the compositor's session manager, through GLib's own
  launcher (`gio launch <app-id>.desktop`, `GDesktopAppInfo`), as
  gnome-session relaunches through `g_desktop_app_info_launch_uris_as_manager`.
  It does not go through the shell: Tuna's shell launches apps as plain
  children, without a systemd scope or an activation token, so it would
  add nothing, and the session manager must not depend on the shell being
  up. Relaunch starts 2 s after the manager owns its name, one app every
  0.5 s.
- An app that crashes after it was relaunched is marked crashed and not
  relaunched again; a relaunch that never registers again is dropped at
  the next login. This replaces "dropped after crashing twice".
- The store is sealed when an end of the session is asked for (before
  the dialog), for logout, power off and restart alike, and unsealed on
  cancel.

## Login time with ten apps coming back

**Nested results, not an installed image or hardware.**
`scripts/tuna-restore-login-time-proof` (G-RESTORE-LOGIN-TIME, runa-switcher
job) runs the compositor and Runa on Xvfb with `restore-windows` and
`save-restore` on, and times a login with nothing saved and one that brings
ten saved apps back. Times are from compositor start. "Usable" is the first
popover opened by a click on the top bar's clock.

Five runs on 2026-12-31, in a 2-CPU container with software rendering and
debug builds, after an untimed login that fills the caches:

| Seconds, median (range) of 5 | Nothing saved | Ten apps |
|---|---|---|
| Usable desktop | 0.48 (0.45 to 0.51) | 0.45 (0.44 to 0.55) |
| Tenth window placed | | 6.65 (6.63 to 6.68) |

- The ten apps made no measurable difference to the time to a usable
  desktop. The first relaunch waits 2 s after login, so the desktop is
  usable before any app starts. Responsiveness while they start was not
  measured.
- About 6.5 s of the 6.65 s is deliberate pacing: the 2 s delay and 0.5 s
  between apps.
- The apps are one-window Wayland test clients that start almost at once.
  Real apps will take longer and compete for the CPU and disk.
- A nested compositor keeps windows only with `TUNA_RESTORE_WINDOWS=1`, so
  the proof sets it as well as the two keys. It does not show that the keys
  alone turn restore on in an installed session.

Each CI run records its own times in `restore-login-time.json` in the
`runa-switcher` artifact. No time has a limit.

## Sources

- wayland-protocols:
  [MR !18](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/merge_requests/18);
  1.48 tag (2026-04-01); `staging/xdg-session-management/`.
- Mutter 51.0: `NEWS` (47.0, 49, 51.beta);
  `src/core/meta-session-manager.c`;
  `src/wayland/meta-wayland-xdg-session-manager.c`; `meta-wayland-versions.h`.
- GTK: [NEWS](https://gitlab.gnome.org/GNOME/gtk/-/blob/main/NEWS);
  4.24.1 `gtk/gtkapplication-dbus.c`, `gtk/gtkapplication-wayland.c`,
  `gdk/wayland/gdkdisplay-wayland.c`; 4.23.2 `gtk/gtkapplication.h` and
  `demos/gtk-demo/main.c`.
- gnome-session 51.0: `NEWS`; `gnome-session/org.gnome.SessionManager.xml`;
  `gsm-manager.c`; `gsm-session-save.c`.
- gsettings-desktop-schemas 51.0: `org.gnome.desktop.session.gschema.xml.in`.
- gnome-control-center 51.0: `panels/multitasking/`.
- [xdg-desktop-portal#1818](https://github.com/flatpak/xdg-desktop-portal/pull/1818),
  [discussion #1698](https://github.com/flatpak/xdg-desktop-portal/discussions/1698).
- [GNOME Discourse: Introducing the Session Save/Restore Initiative](https://discourse.gnome.org/t/introducing-the-session-save-restore-initiative/33127);
  [GNOME/Initiatives#62](https://gitlab.gnome.org/GNOME/Initiatives/-/issues/62).
- [Linuxiac on the GUADEC 2026 talk](https://linuxiac.com/gnome-is-building-session-save-and-restore-but-it-wont-make-gnome-51/).
- [KDE bug 15329](https://bugs.kde.org/show_bug.cgi?id=15329);
  [electron/electron#56078](https://github.com/electron/electron/issues/56078);
  [Smithay/wayland-rs#978](https://github.com/Smithay/wayland-rs/pull/978).
