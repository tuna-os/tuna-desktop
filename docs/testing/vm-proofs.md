# VM, installed-image and hotplug proofs

The lanes that boot an image or drive real DRM connectors through vkms.
Part of [running tests locally](../testing.md).

## Marlin VM lane

The `marlin-vm` job (#68) boots the real TunaOS Marlin image with Tuna Desktop
installed and checks that the display manager logs into the Tuna Desktop
hardware session. A CI-only guest service probes the calendar and portal
on the test user bus; the runner reads the serial log and takes QMP
screendumps from outside.

The paired native GNOME/Tuna reference consumers separately bind the original
compositor's open DRM character devices to their actual PCI ancestor and QMP
topology. The graphics driver's name comes from the read-only kernel
`DRM_IOCTL_VERSION` query on that same character device, not from its sysfs
parent's `driver` link: the latter can correctly name the `virtio-pci` bus
driver rather than the DRM `virtio_gpu` driver. Missing, changed, non-DRM or
malformed device observations fail admission; the required virtio GPU,
connected output and preserved PCI checks remain unchanged.

1. It builds `packaging/marlin/Containerfile` (Marlin GNOME 51 plus the
   Tuna Desktop Arch package from `arch-package`) with rootful podman. On top of
   that it builds the CI-only layer `packaging/marlin/vm-lane/Containerfile`.
   This layer adds a `tuna-test` user and turns on GDM automatic login
   into "Tuna Desktop (preview)". It also sends the kernel console and the
   journal to `ttyS0`. The shipped image does not get these changes.
2. It runs `bootc install to-disk --via-loopback --generic-image` from
   that image to write a 20 GB raw disk.
3. `scripts/tuna-vm-lane --disk disk.raw --out vm-lane-artifacts --boots 5` boots
   the disk in QEMU/KVM with OVMF firmware and virtio-vga at 1280x800.
   It writes these assertions to `assertions.txt`:

| ID | What it asserts |
|---|---|
| `V-DRM` | The serial journal has `tuna-compositor: drm: output ...`, so the compositor lit an output on the DRM/KMS backend |
| `V-SHELL` | `tuna-shell-gtk: keybindings:` appears and shell supervision never logs `BudgetExhausted` |
| `V-PANEL` | The session opens on the overview, where the panel is transparent. After Escape, a screendump shows a pure black strip at y=5 across at least 90 percent of the width (the top panel) over a desktop that is not one flat color |
| `V-NOPANIC` | No `panicked` anywhere in the serial log |
| `V-WAYLAND-0` | The login session's compositor listens on `wayland-0` and hands its shell `WAYLAND_DISPLAY=wayland-0`, as GNOME's login session does, so libwayland clients with no `WAYLAND_DISPLAY` reach it (source-built image only; published packages before it used `tuna-nested-<pid>`) |
| `V-WAYLAND-INFO` | `wayland-info`, run as the logged-in user on the login compositor's socket, lists every global of GNOME 51's native Marlin session (`tests/protocols/marlin-gnome51-globals.tsv`) at its version or newer, `wp_drm_lease_device_v1` included; an incomplete capture fails. Source-built image, `lifecycle` profile only. Keeps `wayland-info.txt` and `wayland-info-marlin-compare.txt` ([protocols.md](../protocols.md)) |
| `V-NO-UPDATER` | The test layer's masked updaters (uupd and its timer, bootc's and podman's auto-updaters) never started, uupd's failure notifier never ran, only vetted timers armed or fired, and the serial journal shows no updater or update notification, so no gate depends on the time of day ([vm-lifecycle.md](../vm-lifecycle.md#no-updater-during-the-lane)) |

The lane retains plymouth and makes five pristine snapshot boots. Tuna Desktop
explicitly registers its ready session and display with GDM instead of
relying on GDM's delayed fallback. Every boot must retain DRM ownership
and show the panel. Earlier tests disabled plymouth after a greeter stole
DRM master about ten seconds after autologin; the repeated gate now tests
that startup path directly.

Additional gates are `V-GDM` (explicit registration, no session pause),
`V-CALENDAR` (CalendarServer responds), `V-PORTAL` (portal Settings responds),
`V-PORTAL-SCREENSHOT` and `V-PORTAL-SCREENCAST` (the portal frontend exports
both interfaces, so `tuna-portals.conf` routes them to a working backend),
`V-LOCK` (the final tour observes unlocked → locked → unlocked), and
`V-REPEAT` (all five boots pass). Earlier boots keep their own artifacts
under `repeat-NN/`; `repeat-manifest.json` records every boot, while the
root `assertions.txt` aggregates results for the parity ledger.

The installed strip gate validates both PNG and PPM pixels against the same
owned window geometry. A transient obstruction or an unpresented frame may
retry for at most 10 seconds, within the existing 120-second strip deadline.
The first rejected image pair is retained as `*-not-ready.{png,ppm}`; the
receipt records capture attempts. Window identity/geometry drift, malformed
images and QMP failures remain terminal. A retry never qualifies pixels from
the rejected frame or claims presentation latency.

The separate `marlin-vm-integration` matrix leg runs in parallel with those
five boots. It builds the same ordinary fixture image from the run's own
package, runs the [fresh-account journey](../vm-lifecycle.md#record-free-fresh-accounts-tunaos4092)
into `vm-lane-artifacts/fresh-accounts/`, then boots its disk once more with
`scripts/tuna-vm-lane --app-integration` into
`vm-lane-artifacts/app-integration/`. That boot gives virtio-vga a second,
initially disconnected scanout (`max_outputs=2`) and exposes QEMU's D-Bus
display (`-display dbus`) on a private bus, so the lane can plug, resize and
unplug the second head with `org.qemu.Display1.Console.SetUIInfo`, which is
real DRM connector hotplug in the guest. Guest fixtures
(`packaging/marlin/vm-lane/tuna-vm-picker`, `tuna-vm-introspect-watch`,
`tuna-vm-sandbox-client`, `tuna-vm-shortcuts-client`,
`tuna-vm-documents-client` and `tuna-vm-xcb-client` packaged as the Flatpaks
`org.tuna.VmSandbox`, `org.tuna.VmSandboxHost`, `org.tuna.VmShortcuts`,
`org.tuna.VmDocuments` and `org.tuna.VmSandboxX11` in a local
repository, and the root probe `tuna-vm-app-integration`, reached
through `tuna-vm-lifecycle app-*`) only launch clients and read state; every
click and key is QEMU input.

The same boot also runs on the published image
(`scripts/tuna-vm-lane --published --app-integration`), as a report-only step
of the [published nightly](../marlin-tuna-nightly.md#app-integration-boot-report-only),
from the first release that contains that wiring. `Containerfile.published`
installs the same fixtures there, except the Wayland clients of
V-SHORTCUT-INHIBIT, V-VIEWPORTER and V-PROTOCOL-CLIENTS: those gates are
reported as failed on the published image. It adds no `fuse3` for
V-CLOUDDRIVE-MOUNT, whose defaults check requires `fusermount3`; whether the
image's own packages already provide it is unverified.
The `v1.0.0-beta.4` harness cannot run it,
and no published run has happened yet (#404).

| ID | What it asserts |
|---|---|
| `V-XWAYLAND` | Runs first. No Xwayland process and no X11 readiness before any X11 client, with the X display already reserved; a `GDK_BACKEND=x11` GTK 4 app (the picker's X11 caller, unarmed) then starts Xwayland on demand, the session's systemd user environment publishes the reserved `DISPLAY`, and its X11 window maps, takes focus and receives a real key and click (`app-integration/xwayland.json`) |
| `V-X11-RESIZE` | With one X11 (`GDK_BACKEND=x11`) and one native Wayland GTK 4 app (`tuna-vm-app-integration --x11-app`; this row and the next three): a real Super+middle-button drag by 80x60 from the X11 window's lower right third grows the window by that much with its origin unchanged, the client is allocated exactly that size, and the framebuffer shows the client's colour in the new corner (`app-integration/x11-apps.json`) |
| `V-X11-DIALOG` | A real key opens the X11 app's own dialog: a transient child of its window, focused, stacked above it and horizontally centred on it; a real key reaches the dialog and not the parent; Escape closes it and focus returns to the parent. Blocking the parent of an X11 modal dialog is GTK's work here, not the compositor's, and is not asserted |
| `V-X11-CLIPBOARD` | Real `c`, Alt+Tab and `v`: the text the X11 app copies pastes in the Wayland app, and the Wayland app's in the X11 app |
| `V-X11-CAPTURE` | Real Alt+Print saves one picture in `Pictures/Screenshots`, of exactly the X11 window's size and showing its colour at the centre and near all four corners |
| `V-PICKER` | For an X11 (`GDK_BACKEND=x11`) and a native Wayland GTK 4 caller, each opening the installed GNOME FileChooser portal (Nautilus) through its own parent handle: the caller is allocated its requested 1100x700 (the X11 caller, with no title bar of its own, is framed by `tuna-x11-frames` and its managed rectangle is that size grown by the frame's `_NET_FRAME_EXTENTS`); for OpenFile and SaveFile, cancel (Escape) and accept (type-ahead and Enter), the dialog maps as the focused transient child of the caller, horizontally centred on it; a click on the exposed parent is blocked; the portal answers 1 with no URI or 0 with the chosen file (SaveFile's file is then written by the caller); focus returns to the caller and a real key and click reach it; an unrelated bystander app receives nothing |
| `V-PICKER-LOCKED` | For the same X11 and native Wayland callers, with the Nautilus OpenFile and then SaveFile dialog open as the focused modal child, the owner's `loginctl lock-session` locks the session; a real pointer click on the exposed parent and a real key reach neither the caller nor answer the picker; the framebuffer shows the caller's solid colour before the lock and nowhere in its rectangle while locked; a real Alt+Print saves no picture; after `loginctl unlock-session` the same dialog is still the only focused modal child of the caller, Escape answers 1 with no URI, focus returns to the caller and a real key and click reach it (`app-integration/picker-locked-*.json`). The published-image run remains under #404 |
| `V-INTROSPECT-SCREEN` | A session-bus client subscribed to Introspect `PropertiesChanged` sees `ScreenSize` equal the union of Mutter `GetCurrentState` logical monitors initially (1280x800), after hotplugging a 1024x768 second head, after rotating it 90° through `ApplyMonitorsConfig`, and after unplugging it, with no notification that repeats an unchanged size |
| `V-MULTI-OUTPUT` | During V-INTROSPECT-SCREEN's hotplug: with two outputs the compositor's snapshot shows GNOME 51's one top bar across the primary output and none on the new one (GNOME's `layout.js` keeps `panelBox` on the primary monitor); a GTK window fullscreened on the new output's connector (`tuna-vm-desktop-gates --window placed`) fills it; after the unplug it survives on the remaining output, still fullscreen as in Mutter, so the top bar is hidden while it covers that output (`layout.js` hides `panelBox` while its monitor is in fullscreen) (`app-integration/multi-output.json`) |
| `V-INTROSPECT-SANDBOX` | After installing the local Flatpak, xdg-desktop-portal-gnome's `Background.GetAppState` omits an unsandboxed client claiming the app ID `org.tuna.VmSandbox`, reports the Flatpak-sandboxed one as running or active, and drops it after it exits |
| `V-INTROSPECT-TRANSIENT` | Two local Flatpaks: `org.tuna.VmSandboxHost` exports its window through xdg-foreign and `org.tuna.VmSandbox` maps only a dialog on it. xdg-desktop-portal-gnome's `Background.GetAppState` lists the host and not the dialog's app; it adds the app while that also has a standalone window, drops it again when that window closes, and lists it alone once the host exits and the dialog has no parent. Closing the standalone window happens inside `loginctl lock-session`, because the backend asks Introspect again only when the running apps change: `GetAppState` must then fail with `org.freedesktop.portal.Error.Failed`, and answer again after unlocking. Unlocked and locked, the session user's ordinary `gdbus` must get `AccessDenied` for `GetRunningApplications` and `GetWindows` on both `org.gnome.Shell` and `org.gnome.Shell.Introspect` (`app-integration/introspect-transient.json`). Source-built image only; Snap confinement is not covered, and picking a window in the portal's dialog is `V-INTROSPECT-PICK`'s |
| `V-INTROSPECT-PICK` | A small client running as the session user (`tuna-vm-app-integration --screencast-app`) asks the installed `org.freedesktop.portal.ScreenCast` for one window (`types` 2, `multiple` false). Three windows of different titles and sizes are mapped: `org.tuna.VmSandboxHost`'s, the `org.tuna.VmSandbox` dialog on it, and an ordinary GTK 4 app's. The GNOME share dialog, read through AT-SPI, must offer all three each time: it takes its rows from Introspect `GetWindows`, where a transient dialog is listed although it makes no app run. Escape must answer nonzero with no stream. Choosing the transient dialog's row and then Share, with real Tab, arrow and Enter keys, must answer 0 with exactly one stream, of `source_type` 2 and of that window's size in the compositor's scene. Once that window is closed, a new share dialog must offer the other two and not it. Evidence: `app-integration/introspect-pick.json` and `introspect-pick-*.png`. Source-built image only; the stream's size is checked, not its pixels, and Snap confinement is not covered |
| `V-INTROSPECT-X11` | `V-INTROSPECT-SANDBOX` for an X11 app. `tuna-vm-xcb-client` maps one window with a given `WM_CLASS`. Run unsandboxed with the class `org.tuna.VmSandboxX11`, it must show in the compositor's scene as an X11 window while xdg-desktop-portal-gnome's `Background.GetAppState` does not list that app. Run as the Flatpak `org.tuna.VmSandboxX11`, whose only permission is the X11 socket, with the unrelated class `org.tuna.VmX11Class`, it must again show as an X11 window, and `GetAppState` must report `org.tuna.VmSandboxX11` as running or active and not the class. After it exits `GetAppState` must drop it. Evidence: `app-integration/introspect-x11.json`. Source-built image only; Snap is not covered |
| `V-SERVICE-BOUNDARY` | On the installed Marlin image, the session user's ordinary app (`tuna-vm-service-boundary`, never the compositor or a portal) must be denied eight controls with `AccessDenied`: `ServiceChannel.OpenWaylandServiceConnection` roles 1-3, Introspect `GetWindows`, ScreenCast and RemoteDesktop `CreateSession`, Screenshot and Screencast. Service types 0 and 4 and a 1025-byte `window-tag` must return `InvalidArgs`; two ordinary tagged displays, a 1024-byte tag and a tag of the wrong type must complete a real `wl_display.sync`. It then opens ordinary connections until `LimitsExceeded` (the bound of 32 is shared by the session, so it records how many opened), closes one and must get a working connection in its place within 10 s. It requests the forged names `org.freedesktop.impl.portal.desktop.gnome`, `org.gnome.Settings.GlobalShortcutsProvider` and `org.gnome.Nautilus`, records each as acquired/queued/already-owned/refused, and re-runs all eight controls while holding any name it did get; a name it did not get is reported as unmeasured, not as a pass. Finally the lane locks the session with `loginctl lock-session`, re-runs the eight controls, checks the session is still locked and unlocks it. The caller is untrusted throughout, so the locked pass shows that a lock opens no way in, not that a lock revokes anything. Source-built image only. Document grants (`V-PICKER-FLATPAK`), file-chooser provider restart (`V-PICKER-TEARDOWN`) and GlobalShortcuts provider restart (`V-GLOBAL-SHORTCUTS`) have their own gates. Revocation on lock of a granted ScreenCast session (`V-CAPTURE-LOCK`) and of a granted RemoteDesktop session (`V-REMOTE-LOCK`) have their own gates. Not covered: the published image (#776 stays open); no result generalises to other variants (ADR 0008) |
| `V-PICKER-FLATPAK` | `org.tuna.VmDocuments` (`tuna-vm-documents-client`), an installed Flatpak whose only permission is the Wayland socket, exports its window through xdg-foreign v2 and calls the FileChooser portal with that handle, for OpenFile and SaveFile, each cancelled (Escape) and accepted (type-ahead and Enter, or Enter). The caller runs with `/.flatpak-info` and cannot read the target or a sibling file at its host path before the request; the Nautilus dialog is the focused child of its window, horizontally centred on it. Cancel answers 1 with no URI, adds no document-portal permission and creates no SaveFile destination. Accept answers 0 with one URI, `file://MOUNT/ID/NAME`, whose mount is the sandbox's `/run/flatpak/doc` or the one `GetMountPoint` reports to a host process (`/run/user/UID/doc`): OpenFile's app reads the file's exact random content through it and still cannot read the ungranted sibling, at its host path or beside the granted file in the mount; SaveFile's text is at the chosen host path as root reads it. `org.freedesktop.portal.Documents` lists that one new document for the app, with the chosen host path, granted to no other app. Focus returns to the caller, which is then ended, its grants revoked and its files removed (`app-integration/picker-flatpak.json`). Source-built image only |
| `V-PICKER-TEARDOWN` | For the X11 and then the native Wayland GTK 4 caller of `V-PICKER`, with the bystander open, four cases that each build on the one before. `provider-exit`: with the Nautilus OpenFile dialog the focused child of the caller, exactly the process that owns `org.gnome.Nautilus` on the session bus gets SIGKILL; within 15 s the dialog is gone, the caller has exactly one Response, not 0 and with no URI (the code is recorded), focus is back on its window, and a real key and click reach it and not the bystander. `provider-restart`: the same caller's next request starts a new Nautilus process (other PID or start time; same executable, SHA-256 and pacman package), whose dialog is again its focused child; a real Escape answers 1 with no URI and focus and input return. `caller-exit`: the caller gets SIGKILL under an open dialog; within 15 s its window and dialog are both gone, focus is never sampled on a window that no longer exists, a click focuses the bystander, a real key and click then reach it, and the compositor is the same process. `new-caller`: a fresh caller opens and cancels a picker the same way. `app-integration/picker-teardown.json` lists every case as passed, failed or unmeasured (never reached), and either of the last two fails the gate, with the provider's identity before and after; a failure also saves a frame. Source-built image only; SaveFile, a Flatpak caller, and a crash of the portal or its GNOME backend under an open dialog are not covered |
| `V-CAPTURE-LOCK` | The session user's ScreenCast caller of `V-INTROSPECT-PICK` asks the installed portal for one window and, unlike there, reads the stream it is granted (`OpenPipeWireRemote`, `pipewiresrc`). Four cases that each build on the one before. `granted`: the ordinary window's row and then Share, chosen in the GNOME share dialog with real keys, give exactly one window stream of that window's size; its PipeWire node exists, at least one frame arrives and the session is not `Closed`. `lock-revokes`: `loginctl lock-session`; within 15 s of the session being locked the caller has the portal session's `Closed` and the node, matched by id and `object.serial`, is gone (both times recorded); for at least 2 s more no frame arrives, and the session is still locked at the end. `stays-revoked`: after `unlock-session` and a real click that reaches the window, neither the node nor frames return, and `OpenPipeWireRemote` on the old session handle is refused. `asks-again`: a fresh caller gets the share dialog again, and a real Escape answers nonzero with no stream. A missing GStreamer element or typelib fails the gate by name. `app-integration/capture-lock.json` lists every case as passed, failed or unmeasured (never reached), and either of the last two fails the gate; a failure also saves a frame. Source-built image only; monitor streams and the published image are not covered (#776); a RemoteDesktop grant is `V-REMOTE-LOCK`'s |
| `V-CAPTURE-CAST-PIXELS` | The grant of `V-CAPTURE-LOCK` (one window, picked with real keys in the GNOME share dialog of the installed portal) and then one decoded PipeWire frame, which the caller hands over: it must have the window's pixel size and, at each point of a 24×24 grid, the window's magenta. That a cancelled share gives no stream is `V-CAPTURE-LOCK`'s `asks-again` case. `app-integration/capture-cast-pixels.json` and `capture-cast-pixels-frame.ppm` record it. Source-built image only; passed in CI run [52892124078](https://github.com/tuna-os/tuna-desktop/actions/runs/52892124078) (commit `55009a31a`), which failed as a whole on other jobs |
| `V-CAPTURE-CAST-MONITOR` | An ordinary app of the session user asks ScreenCast for a monitor source; real keys choose the only, so primary, monitor in the GNOME share dialog of the installed portal and press Share. `frame`: exactly one monitor stream, and one decoded PipeWire frame of the primary output's mode size with the two halves of a magenta and green window where it is on screen. `lock-revokes`: `loginctl lock-session` closes the portal session and removes the node, no frame arrives while locked, neither returns after unlock, and the old session opens no PipeWire remote. `app-integration/capture-cast-monitor.json` and `capture-cast-monitor-frame.ppm` record it. Source-built image only; passed in CI run [52969015499](https://github.com/tuna-os/tuna-desktop/actions/runs/52969015499) (commit `a08eccdf3`), which failed as a whole on other jobs |
| `V-CAPTURE-SCREENSHOT` | An ordinary app of the session user (`tuna-vm-app-integration --screenshot-app`) calls the installed `org.freedesktop.portal.Screenshot` with `interactive` true, and the lane answers in the shell's screenshot UI with real keys. Six cases in order. `escape`: once the UI's layer is mapped and before any response, Escape gives a nonzero response, no URI and no new file in Pictures/Screenshots. `screen`: S then C, each until its mode button reads checked over AT-SPI, then Return, give response 0 and the URI of a PNG of the primary output's mode size with more than one color. `area`: a rectangle dragged with the real pointer across a two-color window's left edge, then Return, give a PNG of that rectangle's size whose pixels equal the screen's there and differ from those 40 px beside it. `window`: in Window mode (W), a click on the selector of a window without the focus, then Return, give a PNG of that window's size with both its colors. `lock-closes`: `loginctl lock-session` with the UI open closes it, and the request ends without a URI or file. `locked`: a new request while locked never maps the UI and returns nothing. `app-integration/capture-screenshot.json` lists every case as passed, failed or unmeasured (never reached), and either of the last two fails the gate; a failure also saves a frame. All six passed with no cleanup failures in main run [51756905775](https://github.com/tuna-os/tuna-desktop/actions/runs/51756905775) (commit `53ba036dd`), which failed as a whole on other gates. Source-built image only; the `screen` picture is not compared with the screen, and PickColor and the published image are not covered |
| `V-CAPTURE-SCREENSHOT-MULTI` | With a 1920x1080 second virtio-gpu head hotplugged at 125% (`1536x864` logical) beside the 100% primary one, two shot windows open: `target` on the second output and `front` focused on the primary. An ordinary app calls the installed `org.freedesktop.portal.Screenshot` with `interactive` true, W switches to Window mode, and AT-SPI confirms `front`'s selector lies within the primary output and starts checked while `target`'s lies within the second output and is unchecked. Real Right arrow moves the check onto `target` (unchecking `front`), Left arrow moves it back to `front`, and Right arrow then Return capture `target` alone at its 125%-scaled pixel size (`450x300`) with both its colours. Cleanup closes any open UI, client, screenshot file or shot window and unplugs the second head (`app-integration/capture-screenshot-multi.json`, failure frame `capture-screenshot-multi-failure.png`). Source-built image only; passed in CI run [52892124078](https://github.com/tuna-os/tuna-desktop/actions/runs/52892124078) (commit `55009a31a`), which failed as a whole on other jobs |
| `V-CAPTURE-SCREENSHOT-POINTER` | With the two-colour `target` shot window (`360x240`, magenta left half and green right half) open on the primary output, two interactive `org.freedesktop.portal.Screenshot` passes run in Selection mode (`S`) over an area (`340x160`) spanning both halves, with the tablet pointer moved onto the solid left half before each UI opening and outside the selection after dragging before `Return`. On the first pass AT-SPI confirms `Show Pointer` starts unchecked and `P` toggles it on; on the second pass `P` toggles `Show Pointer` back off (leaving it off). Decoded PNGs (`app-screenshot-request-pixels`) must have the scaled selection size, the `off` capture must match the left half throughout the pointer box while the `on` capture differs from `off` there, both must match the right half away from the pointer, and no frozen output file may remain in `tuna-screenshot-outputs` after either capture. Cleanup closes any open UI, client, screenshot file or shot window (`app-integration/capture-screenshot-pointer.json`, failure frame `capture-screenshot-pointer-failure.png`). Source-built image only; passed in CI run [52892124078](https://github.com/tuna-os/tuna-desktop/actions/runs/52892124078) (commit `55009a31a`), which failed as a whole on other jobs |
| `V-CAPTURE-SCREENCAST` | With the same two-colour `target` window open on the primary output, real `Print` opens the shell's screenshot UI, `V` switches it to Record Screen, and `S` keeps Selection mode. A real drag selects a `340x160` area spanning both halves, the pointer moves outside it, and `Return` starts the WebM. The panel's `Stop Screencast` button stops it after 2 s. The one new file in `Videos/Screencasts` must decode with at least one frame and the scaled selection size, and its left and right samples must match the window's magenta and green halves. Cleanup clicks any remaining indicator, closes the UI, stops the window and removes leftover WebM files (`app-integration/capture-screencast.json`, failure frame `capture-screencast-failure.png`). Source-built image only; passed in CI run [52892124078](https://github.com/tuna-os/tuna-desktop/actions/runs/52892124078) (commit `55009a31a`), which failed as a whole on other jobs |
| `V-CAPTURE-PICK-COLOR` | An ordinary app of the session user (`tuna-vm-app-integration --pick-color-app`) calls the installed `org.freedesktop.portal.Screenshot.PickColor`, and the lane answers in the shell's color picker with real input. Four cases in order. `pick`: twice, the screen is captured, the request is made, the pointer moves to a point and nothing may answer before the click; a click then gives response 0 and the color of that pixel in the earlier capture, within 1/255 per channel. The two points are the halves of a two-color window and must differ. `escape`: response 1 and no color. `lock-closes`: `loginctl lock-session` closes the open picker, with response 1 and no color. `locked`: a new request while locked never maps the picker and returns no color. No file may be left in `tuna-screenshot-outputs` after any request. `app-integration/capture-pick-color.json` lists every case as passed, failed or unmeasured. Source-built image only; passed in CI run 51920681093 (commit `e5d08ba8f`), which failed as a whole on other gates |
| `V-REMOTE-LOCK` | The session user runs two callers of the installed `org.freedesktop.portal.RemoteDesktop`, each with its own consented session for keyboard and pointer (`SelectDevices` types 3, no screen): one injects through `Notify*`, the other connects a libei sender (`tuna-vm-remote-eis-client`) through `ConnectToEIS`. They are two because the portal refuses `Notify*` on a session that called `ConnectToEIS`. The portal, its GNOME backend and the compositor that provides `org.gnome.Mutter.RemoteDesktop` are recorded by PID, start time, root-owned executable, SHA-256 and pacman package. Each caller injects one key and one left click by its own route. A grant is judged by what a real GTK 4 window receives. A locked session hands that window nothing, so the end of a grant is judged by what each route answers: the portal must refuse all four `Notify*` calls (press and release of each) with a D-Bus error that does not mean the portal is gone, the EIS client must have been disconnected, and its socket must be hung up. Four cases that each build on the one before. `granted`: "Allow Remote Interaction" and then Share, chosen with real keys in each of the two GNOME dialogs (the `Notify*` caller's, then the EIS caller's), answer 0 with devices 3, and after a real click both routes' keys and clicks reach the window with neither session ended. `lock-revokes`: `loginctl lock-session`; within 15 s both sessions get the portal's `Closed` and the EIS caller also gets an EIS disconnect (each recorded with its time), another injection finds both routes dead as above, and the session is still locked. `stays-revoked`: after `unlock-session` and a real click, another injection finds both routes dead again and changes nothing in the window for 2 s, while a real key reaches it. `asks-again`: once both callers have ended, a fresh caller gets the consent dialog again, and a real Escape answers nonzero with no devices. `app-integration/remote-lock.json` lists every case as passed, failed or unmeasured (never reached), and either of the last two fails the gate; a failure also saves a frame. Source-built image only; touch, clipboard, a linked screen cast, gnome-remote-desktop and the published image are not covered (#776) |
| `V-REMOTE-KEYSYM` | The legacy keysym call. An ordinary app of the session user asks the installed `org.freedesktop.portal.RemoteDesktop` for a keyboard (`SelectDevices` types 1, no screen, no EIS). Three cases that each build on the one before. `granted`: the portal, backend and compositor are identified as in `V-REMOTE-LOCK`; "Allow Remote Interaction" and then Share, chosen with real keys in the GNOME dialog, answer 0 with devices 1. `types`: after a real click focuses a GTK 4 window, the app presses and releases keysyms `a` and `!` with `NotifyKeyboardKeysym`; the window must be given `a` with no modifier and `!` with Shift held (the image's US layout), and a following real `c` must arrive with no modifier. `closed-refuses`: the app closes its session and sends the same calls again; the portal must refuse all four with a D-Bus error that does not mean the portal is gone, nothing reaches the window for 2 s, and a real key still does. `app-integration/remote-keysym.json` lists every case as passed, failed or unmeasured (never reached), and either of the last two fails the gate; a failure also saves a frame. Source-built image only; other layouts, third-level (AltGr) keysyms, gnome-remote-desktop and the published image are not covered. It passed all three cases on the booted source-built Marlin image in [CI run 53101726241](https://github.com/tuna-os/tuna-desktop/actions/runs/53101726241) (commit `1c7cc6554`), a run that failed as a whole on other jobs |
| `V-REMOTE-TOUCH` | The legacy touch calls. An ordinary app of the session user asks the installed `org.freedesktop.portal.RemoteDesktop` for a touchscreen (`SelectDevices` types 4) and, on the same session, one monitor (`ScreenCast.SelectSources`), whose stream the `NotifyTouch*` positions are relative to. Three cases that each build on the one before. `granted`: identified as in `V-REMOTE-LOCK`; "Allow Remote Interaction", the monitor and Share, chosen with real keys in the GNOME dialog, answer 0 with devices 4 and one stream. `touches`: a first contact, which makes the seat's touchscreen and may arrive before the GTK 4 window has bound `wl_touch`, is not judged; once the window's seat has touch, `NotifyTouchDown`, `Motion` and `Up` must give it exactly a begin, an update and an end at the asked window positions (within 1 px), once, with no retry. `closed-refuses`: the app closes its session and sends the same calls again; the portal must refuse all three, the window receives nothing from before the close until 2 s after the calls (so no contact was still held), and a real click still reaches it. `app-integration/remote-touch.json` lists every case as passed, failed or unmeasured, and either of the last two fails the gate; a failure also saves a frame. Source-built image only; one monitor at scale 1, gnome-remote-desktop and the published image are not covered. It passed all three cases on the booted source-built Marlin image in [CI run 53145796725](https://github.com/tuna-os/tuna-desktop/actions/runs/53145796725) (commit `cc13494901`, job `marlin-vm-integration` 164591193857, App-integration boot), a run that failed as a whole on other jobs |
| `V-REMOTE-CLIPBOARD` | The RemoteDesktop clipboard. An ordinary app of the session user creates a `org.freedesktop.portal.RemoteDesktop` session, selects a keyboard (`SelectDevices` types 1), calls `org.freedesktop.portal.Clipboard.RequestClipboard` before `Start` and subscribes to `SelectionOwnerChanged` and `SelectionTransfer`. Four cases that each build on the one before. `granted`: the portal, backend and compositor are identified as in `V-REMOTE-LOCK`; "Allow Remote Interaction" and then Share, chosen with real keys in the GNOME dialog, answer 0 with devices 1 and `clipboard_enabled` true. `remote-to-local`: the app offers text with `SetSelection` (`text/plain;charset=utf-8`), a real `v` in a focused GTK 4 Wayland window pastes it, and the app must see `SelectionTransfer`, answer it with `SelectionWrite` and `SelectionWriteDone(true)`; the window must paste exactly the offered text. `local-to-remote`: a real `c` makes the window copy its own text; the app must get `SelectionOwnerChanged` with `session-is-owner` false and the text type, and `SelectionRead` must return exactly the window's text. `closed-refuses`: the app closes its session and tries `SetSelection`, `SelectionRead`, `SelectionWrite` and `SelectionWriteDone`; the portal must refuse all four with a D-Bus error that does not mean the portal is gone, the compositor must send the session no further `SelectionTransfer`, and a real `v` must still paste the window's own text (the local clipboard is untouched). `app-integration/remote-clipboard.json` lists every case as passed, failed or unmeasured (never reached), and either of the last two fails the gate; a failure also saves a frame. Source-built image only; text only (no files or other types), other mime types, gnome-remote-desktop and the published image are not covered; not yet passed on a VM |
| `V-GLOBAL-SHORTCUTS` | One binary (`tuna-vm-shortcuts-client`, which states no app ID) calls the installed `org.freedesktop.portal.GlobalShortcuts` as a host process outside any app unit, as a native app (desktop entry and `app-` systemd user unit) and as a Flatpak. The first is refused with `NotAllowed`. Each app gets GNOME Settings' own dialog: a real Escape binds and saves nothing and the chord stays dead; Add, reached by real Tab and Enter, saves the chord under that app's ID in `org.gnome.settings-daemon.global-shortcuts`, and the held and released chord delivers Activated then one Deactivated to that session. `ConfigureShortcuts` opens the dialog again, a second chord typed in GNOME's shortcut editor (after the shell's shortcut-inhibit question) arrives as ShortcutsChanged and is saved, and the first chord goes dead. The rebound chord comes back with no dialog, although the app still prefers the first, after the app restarts and after the portal, its GNOME backend and the provider all restart under a live session. The portal, backend and provider are recorded by PID, start time, root-owned executable, SHA-256 and pacman package. `app-integration/global-shortcuts.json` lists every case as passed, failed or unmeasured (never reached). Source-built image only; the Settings app page is not used, and the rest of #776 stays open |
| `V-SWITCH-MONITOR` | With the 1024x768 second head hotplugged, a real Super+P (QEMU key events, Super held) maps the shell's switch-monitor popup (layer namespace `tuna-monitor-switch` in the compositor's state); P pressed until Mirror is selected (switchMonitor.js `_initialSelection`: the hotplug layout is no switch choice, so it opens on Join Displays) and Super released leaves Mutter `GetCurrentState` with one primary logical monitor at 0,0 showing both heads at the largest mode both offer; Super+P again opens on Join Displays and its release leaves one logical monitor per head at its preferred mode, the primary first at 0,0 and the other beside it; neither choice awaits a Keep Changes confirmation. Evidence: `switch-monitor.json` and `switch-monitor-*.png` |
| `V-SCALE-MIXED` | On the installed Marlin image with QEMU virtio-gpu hotplug (`scripts/lib/vm_app_integration.py`), exercises denied/unsupported `ApplyMonitorsConfig` scales (1.3, 2.0 on 1280x800, stale serial) and Revert Settings without writing `tuna/monitors.xml`; saves persistent 125% (single head) and mixed-DPI 150%+200% (two heads) to `tuna/monitors.xml` via `Keep Changes`; verifies `1280x720`+`960x540` logical geometry, `tuna-panel` at 150% (48 physical px tall in head-0 `screendump`), a GTK 4 Wayland client switching `wp_fractional_scale_v1` (1.5 -> 2.0 -> 1.5) when `Super+drag`ged across the 150%/200% boundary with matching logical pointer events and physical scanout pixels on both heads, a genuine X11 GTK 4 client painting and receiving clicks at 150%, and per-topology scale restoration across unplug/replug (`app-integration/scale-mixed.json`) |
| `V-BACKGROUND-OUTPUTS` | Directly after V-SCALE-MIXED (P-ST-08, #360): a 1920x1080 second head is hotplugged and set to 200% beside the primary one at 150%, both for the session only. With solid magenta `primary-color`, `gsettings` as the session user selects V-BACKGROUND-PLACEMENT's fixture pictures for both `picture-uri` keys, and the physical pixels of both heads (`screendump`) must show the PNG at `zoom` whole on each output, at `centered` in its own 320 physical pixels with magenta around it, and at `spanned` as one picture across the union of the outputs, a different part on each head; and the SVG at `zoom` on each. Then an XML slideshow, `zoom` on both keys, must show its day picture on both heads in a day hold and its night SVG on both in a night hold, by the guest's clock, with the frames accepted before the hold ends; this stage passed in CI ([P-ST-08](../parity/P-ST-08.md) evidence). The expected colours follow Mutter 51 `meta-background.c` `get_texture_area` from the output rectangles and scales, at every point of a 48x27 grid per head that is 16 px inside one colour and clear of windows, layers and the pointer; those points must also tell the placement from the others (`spanned` from `stretched` on each head too), or the gate fails. After the second head is unplugged the primary must repaint `spanned` for itself alone, not keep its share of the two-output picture. Settings, fixture files, mode and scale are put back whatever fails (`app-integration/background-outputs.json`, `background-outputs-*.ppm`). No paired GNOME 51 capture and no physical monitor |
| `V-BACKGROUND-STOCK` | Directly after V-BACKGROUND-OUTPUTS (P-ST-08, #360), on the primary head alone. The guest probe takes a light/dark pair from the installed `gnome-backgrounds` package's own `/usr/share/gnome-background-properties/*.xml` (`filename`, `filename-dark`, `options` `zoom`), GNOME's default `adwaita-l.jxl`/`adwaita-d.jxl` if there, and records the package version, both paths, SHA-256 and sizes; a missing package or pair fails the gate. Over solid magenta `primary-color`, `gsettings` as the session user selects the pair, and the head's physical pixels (`screendump`) must be the light picture under `color-scheme` `default` and the dark one under `prefer-dark`. The reference is GNOME's own loader, Glycin (`Gly-2`), run as the session user in the guest, not Tuna's decoder; it hands GNOME's default pair over in Display P3 (CICP 12/13), which the probe converts to sRGB, and any other colour space it names fails the gate. Each point of a 48x27 grid clear of windows, layers and the pointer is compared as the mean of 5x5 physical pixels with the mean of the part of the picture Mutter's `zoom` puts there, within 16 of 255 per channel, where both pictures are smooth (a range of at most 32 per channel in that part); at least 100 points must be compared and must tell light, dark and magenta apart by more than twice that. All background keys and `color-scheme` are put back whatever fails (`app-integration/background-stock.json`, `background-stock-light.ppm`, `background-stock-dark.ppm`). Not a comparison with a GNOME 51 session's own pixels |
| `V-PICKER-OUTPUTS` | With a 1920x1080 second head hotplugged and set to 125% (1536x864 logical) beside the 100% primary one, the X11 and the native Wayland caller each open on the second output (the Wayland one at `wp_fractional_scale` 1.25), the bystander on the primary; all four `V-PICKER` cases then pass there, and each dialog also lies within the second output and is stacked above its caller. The scale Nautilus itself draws at is not measured (`app-integration/picker-outputs.json`) |
| `V-WORKSPACES-SETTINGS` | On V-PICKER-OUTPUTS' layout, with a coloured GTK window on the second output and stock GNOME Settings opened on its Multitasking page on the primary one (P-WM-08, #337). Each workspace setting is changed by real keys on the page's own rows, reached by Tab over the AT-SPI focus (where the dump marks nothing focused, the number row's field is known by the row Tab entered it from; a failure records `focus_trail` and `focus_tree`), and must reach the compositor. *Workspaces on all displays*: Super+Page Down takes both windows away, and the second head's `screendump` no longer has the window's colour; *Workspaces on primary display only*: the same keys leave the second output's window shown in its own pixels while Settings goes. *Fixed Number of Workspaces*: the number row steps to 5, Super+Shift+End moves Settings to the last workspace, and each step down to 2 must leave it on the new last one. *Dynamic Workspaces* compacts to Settings' workspace and one empty. The session's own values are restored. This gate does not operate the page's App Switching, Window Resize and Hot Corner controls. Two virtual outputs only; physical monitors are #1049 (`app-integration/workspaces-settings.json`, `workspaces-*.ppm`) |
| `V-MULTITASKING-SETTINGS-APPS-EDGES` | Directly after V-WORKSPACES-SETTINGS, on the primary head alone, with stock GNOME Settings on its Multitasking page (P-WM-08, #337). With another app's window moved to the second workspace and Settings on the first, *Include apps from all workspaces*, *from the current workspace only* and all workspaces again are each chosen by real keys, and the apps the shell lists while Super is held after Tab (its AT-SPI list items) must be both, Settings alone, and both. Not Alt+Tab: this image binds that to `switch-windows`, whose switcher follows `org.gnome.shell.window-switcher current-workspace-only` (default true). *Window Resize* is turned off and then on by real keys, and must reach the compositor; each time a GTK window is dragged by its title bar to the left screen edge with real pointer input: off, no tile preview may show and the window must drop floating at its size; on, the preview shows and the window tiles on the left half. What dconf stored for both keys is put back (`app-integration/multitasking-apps-edges.json`, `multitasking-edges-*-held.png`). Restart persistence of these keys is not covered |
| `V-SETTINGS-APPS` | Installs the visible Flatpak app `org.tuna.VmApps` (`Tuna VM Apps client`) from the local `tuna-vm` repository, opens stock GNOME Settings on its `applications` panel (`wm-settings open <key> applications`), and waits for its AT-SPI tree without `"No Apps Found"` or `"Unable to List Apps"` and with both a native app (`Files` or `Settings`) and `Tuna VM Apps client` listed (P-ST-09, #361). Clicks `Tuna VM Apps client` with real pointer input, asserts `"Permissions"` is shown without `"App is not sandboxed"`, and requires both `"Run in Background"` and `"Notifications"` switches to be present: clicks each switch to toggle and restore it, verifying both updates against `org.freedesktop.impl.portal.PermissionStore` (`("background", "background")` and `("notifications", "notification")` as `["no"]`/`["yes"]`) and restoring the exact original PermissionStore entries in `finally` (`app-integration/settings-apps.json`, `settings-apps-list.png`, `settings-apps.png`). Then, as a negative control, calls `org.freedesktop.portal.Background.RequestBackground` from inside the app's Flatpak sandbox (`tuna-vm-shortcuts-client --background`): with the `background` entry at `no` the Response must be 1 or `background=false`, with `yes` it must be 0 and `background=true`; the same `finally` restores the original entries. Then it turns both switches off with real pointer input, closes GNOME Settings, restarts the user's `xdg-permission-store.service` and reopens the app's page: both switches must be off, PermissionStore must hold `["no"]` for both entries, and the store and Settings processes must both differ (PID and start time) from those before (`settings-apps-restarted.png`). This covers a restart of Settings and the permission store, not a reboot or a new login; this restart check passed in main push run 53121958921 (commit 88cdca10d, job `marlin-vm-integration` 164519763652: the job and its `App-integration boot` step succeeded). Last, for Camera it seeds the `("devices", "camera")` entry at `["yes"]`, reopens the app's page, requires the `Camera` switch to be on, and turns it off and on with real pointer input, checking PermissionStore each time (`settings-apps-camera.png`); then `org.freedesktop.portal.Camera.AccessCamera`, called from inside the app's sandbox (`tuna-vm-shortcuts-client --camera`), must answer Response 1 with the entry at `no` and 0 at `yes`. The same `finally` restores the original entry, or deletes it if there was none. The camera part passed on the source-built Marlin image in CI run 53197074929 (commit cad13f940, `app-integration/settings-apps.json`); main push run 53140900605 had been cancelled. Notifications, which runs right after the Background control: with the `("notifications", "notification")` entry at `no`, `org.freedesktop.portal.Notification.AddNotification` called from inside the app's sandbox (`tuna-vm-shortcuts-client --notify ID TITLE`, which reports `/.flatpak-info`) must not show up in the shell's `Notifications` frame (`gates-a11y`, as in `V-REMOVABLE-MEDIA`) for a hold of at least 8 s with at least 3 readable trees; at `yes` the notification must appear there (`settings-apps-notification.png`). `RemoveNotification` (`--unnotify ID`) and the restore of the original entries run in `finally` (`notification_control` in `settings-apps.json`). This check is pending VM confirmation on the marlin-vm-integration job, together with `V-DEFAULT-HANDLERS`, whose marlin-vm-integration result in ci.yml run 53255077361 was not reported; the shell does not read the permission store itself, so the `no` half may fail on the image and show that the enforcement is missing. After Camera, Microphone: it seeds the `("devices", "microphone")` entry at `["yes"]`, reopens the app's page, requires the `Microphone` switch (subtitle "Record audio with the microphone") to be on, and turns it off and on with real pointer input, checking PermissionStore each time (`settings-apps-microphone.png`); the same `finally` restores or deletes the entry. GNOME Settings 51.0 shows the row when the entry exists and `disable-microphone` is off ([cc-applications-panel.c](https://gitlab.gnome.org/GNOME/gnome-control-center/-/blob/51.0/panels/applications/cc-applications-panel.c) and [cc-applications-panel.blp](https://gitlab.gnome.org/GNOME/gnome-control-center/-/blob/51.0/panels/applications/cc-applications-panel.blp) (51.0 has a Blueprint file, not a `.ui`)). Microphone enforcement is unmeasured: [xdg-desktop-portal 1.19.0 neutralized the Device portal](https://github.com/flatpak/xdg-desktop-portal/blob/1.22.2/NEWS.md), and the 1.22.2 source never reads the `microphone` entry. The microphone part passed in the same run 53197074929. Source-built Marlin image only: main run 52562236774 (commit dd6479521) passed the gate as it was before the control. The control ran in main runs, including 52769660712, and failed with `TypeError: Tuple mismatches value's number of elements (sbsas)` in the test's own restore helper, before `RequestBackground` was called; with the helper fixed, the control passed in main push run 52950808288 (commit c363e127e, job 163962252624: `marlin-vm-integration` and its `App-integration boot` step succeeded); this does not meet the published-image check that tuna-os/tunaos#6122 waits for. Not covered: persistence across a reboot or a new login, native-app controls, enforcement beyond those two portal answers (and the pending Notifications one), sound/location permissions, microphone enforcement, and the published image |
| `V-DEFAULT-HANDLERS` | Directly after V-SETTINGS-APPS (P-ST-09, #361). `app-default-handlers prepare` installs two proof-only desktop apps (`org.tuna.VmHandlerA`, `org.tuna.VmHandlerB`, each recording its launches) for `image/jpeg` and `image/png` in the session user's `~/.local/share/applications`, backs up `mimeapps.list`, checks GIO offers both and sets A as default with `gio mime`; a baseline `gio open` of a fixture PNG must start A once. The lane opens stock GNOME Settings on `applications`, clicks the `Default Apps` row, requires the `Photos` combo row to show A, clicks it and presses `down`/`ret` on the open list until it shows B (`default-handlers.png`). `xdg-mime query default` and the `[Default Applications]` entry of `mimeapps.list` must name B for both types, and `gio open` of the fixture must start B exactly once. After closing Settings and opening it again the row must still show B (`default-handlers-restarted.png`). As a negative control, `gio mime` sets A again and the fixture must start A once, not B. `finally` closes Settings, removes the desktop files, refreshes `update-desktop-database`, restores `mimeapps.list` and deletes the runtime fixtures (`app-integration/default-handlers.json`). It has unit tests against a simulated Settings and has not yet run in a VM: the accessible names come from GNOME Settings 51.0's [cc-default-apps-page.blp](https://github.com/GNOME/gnome-control-center/blob/6ae712c0454f2586f00821c3486150c1e8feb3e7/panels/applications/cc-default-apps-page.blp) and `cc-default-apps-row.c`. Not covered: the Web, Mail and other rows, `x-scheme-handler` links, a published image, a reboot or new login, and GNOME Settings' own Apps permission controls for native apps |
| `V-REMOVABLE-MEDIA` | QEMU hotplugs an emulated USB stick (`usb-storage`, `removable=on`, its own serial) four times, each a new FAT image made on the host by `mkfs.vfat`, with one text file copied in by `mcopy`; without either tool (`dosfstools`, `mtools`) the gate fails (`scripts/lib/vm_removable_media.py`). (1) With `automount` on and `autorun-never` off, udisks, gvfs and the kernel's mount table all have it at `/run/media/tuna-test/<label>`, the session user reads the file, the shell's "“label” connected" notification shows, and a real click on its Open with Files opens a Files window on the mount. (2) With `autorun-never` on it still mounts, and no such notification or Files window shows for 8 s. (3) With `automount` off, udisks and gvfs have it, gvfs reports the volume as automountable (`should_automount`), and it stays unmounted for 8 s. (4) Plugged in while the session is locked, again with gvfs reporting it as automountable, it stays unmounted for 8 s; after the unlock it mounts, again with no notification or Files window. The gate mounts nothing itself and overrides no udev property; it unmounts and unplugs each stick and restores the settings on every path (`app-integration/removable-media-{ask,autorun-never,automount-off,locked}.json`, `removable-media-notification.png`). Source-built image only. Not covered: physical USB and optical media, ext2/3/4 sticks (left unmounted on this image, because the e2fsprogs udev rule sets `UDISKS_AUTO=0`), partitioned, encrypted or multi-volume sticks, the automount inhibitor, and the other `autorun-x-content-*` choices |
| `V-MOUNT-HANDLER` | Directly after V-REMOVABLE-MEDIA, on one more such stick with `automount` and `autorun-never` on (`scripts/lib/vm_mount_handler.py`). An app with a desktop entry, in its own systemd user unit, keeps the stick's file open, and a GTK 4 client running as the session user unmounts gvfs's `GMount` with a `Gtk.MountOperation`; nothing but GTK calls `org.gtk.MountOperationHandler`. (1) The "Volume is busy" dialog is in the shell process's accessibility tree and on the shell's `tuna-mount-operation` layer, the client has no window of its own, the dialog lists the holding app by name, and the stick is still mounted. (2) A real click on Cancel ends the client's call with `G_IO_ERROR_FAILED_HANDLED`, the dialog goes, and udisks, gvfs and the kernel's mount table keep the stick mounted for 5 s. (3) Asked again, the holder is stopped instead: all three have the stick unmounted, the client's call succeeds, and the dialog goes with no answer once the client exits. gvfs 1.62 replies to the client before it signals `aborted`, so GTK never sends `Close` here; `open_until_app_exit` records whether the dialog was still up until then. gvfs lists the processes with `lsof` (or `fuser`, a build option); an image without it fails the gate, which names the program (`app-integration/mount-handler-busy.json`, `mount-handler-dialog.png`). Source-built image only. Not covered: a sandboxed caller, a caller that stays running after the release, Unmount Anyway, passphrase and question prompts, eject, encrypted volumes, and physical media |
| `V-ENCRYPTED-MEDIA` | Directly after V-MOUNT-HANDLER, with `automount` and `autorun-never` on, two more such sticks, each holding a LUKS2 volume with a FAT filesystem inside (`scripts/lib/vm_encrypted_media.py`). The host encrypts each FAT image with `cryptsetup reencrypt --encrypt`, without root, under a random passphrase for the run; without `cryptsetup` the gate fails. (1) The shell's "Authentication Required" dialog is on its `tuna-mount-operation` layer and udisks has the volume locked. A wrong passphrase, typed with real keys and sent with a real click on Unlock, leaves it locked and unmounted for 5 s while the same dialog shows its "Sorry, that didn’t work" message. The right one unlocks it: udisks, gvfs and the kernel's mount table have the cleartext filesystem at `/run/media/tuna-test/<label>`, the session user reads the file, and the dialog goes. (2) On a fresh stick a real click on Cancel closes the dialog, and the volume stays locked and unmounted for 5 s. Each case closes the dialog, unmounts, locks and unplugs its stick on every path (`app-integration/encrypted-media-{unlock,cancel}.json`, `encrypted-media-dialog.png`). The JSON lists the clicks made; a case that fails also records the dialog's tree (`failed`) and saves `encrypted-media-<case>-failure.png`, both from before the cleanup. Source-built image only. Not covered: physical media, LUKS1, VeraCrypt, ext filesystems inside, a remembered passphrase, and a volume plugged in while locked |
| `V-CLOUDDRIVE-MOUNT` | Checks that `tuna-clouddrive.service` is inactive and not enabled by default with `NoNewPrivileges=yes`, `LockPersonality=yes`, `RestrictRealtime=yes`, no `--placeholders` in `ExecStart`, `/usr/share/tuna-desktop/examples/tuna-clouddrive/placeholders.conf`, `fusermount3`, `/dev/fuse` and `nautilus` present. Copies the example drop-in, runs `systemctl --user daemon-reload`, verifies `systemctl --user show` reports `NoNewPrivileges=no`, `LockPersonality=no`, `RestrictRealtime=no` and `--placeholders` in `ExecStart`, stops any running `goa-daemon`, starts the session GOA/WebDAV stand-in (asserting it owns `org.gnome.OnlineAccounts`) and `tuna-clouddrive.service`, and verifies `~/Nextcloud` mounts as `fuse.tuna-clouddrive` with `.nomedia` and the sample entries, zero `GET` requests and an empty content folder. Opens `~/Nextcloud` in real Nautilus, navigates via `Ctrl+L` to `docs/` and back, triggers Files search (`Ctrl+F` for `readme`), and asserts zero `GET` requests and an empty content folder during browsing and search while only recording thumbnailer entries, LocalSearch units/processes, seen session processes, open FDs on the mount, thumbnails and journal lines, and for each `GET` of a file the threads waiting on a FUSE reply (`openers`) and the session user's processes that may not be inspected (`uninspected`), with their parents (`app-integration/clouddrive-mount.json`, `clouddrive-nautilus.png`, `clouddrive-nautilus-search.png`). Explicitly reading `unread.txt`, also after a browsing failure, must return its exact SHA-256 content and have sent a `GET` (one that browsing already sent counts). Cleanup closes Nautilus, stops `tuna-clouddrive.service` and the stand-in, unmounts and removes `~/Nextcloud` and the drop-in, restores `goa-daemon` via D-Bus activation if stopped, and verifies the unit reverts to shipped hardening. The CI test layer adds `fuse3`; `Containerfile.published` does not, and whether the published image has `fusermount3` is unverified. It passes in `marlin-vm-integration` (main run 52892124078, commit 55009a31a) |
| `V-IME` | Changes the session's IBus engine, so it runs after the other GTK input gates. The session's one `ibus-daemon` and one `tuna-ibus-bridge` are the installed, root-owned programs of the `ibus` and `tuna-desktop` packages. The nested proof's engine (`scripts/lib/tuna-ibus-test-engine.py`) becomes IBus's global engine and a GTK 4 entry (`GTK_IM_MODULE=wayland`) publishes its own text and preedit. Real `nihao` waits as preedit with the entry empty and Space commits 你好; the engine reads that text with the cursor after 2 characters, not 6 bytes, and F2 deletes the character before it; IBus's global caret is inside the window and moves exactly with a real Super+drag, without typing; `ni` opens the shell's popup under the caret showing 你 尼 泥, and a real click on 尼 commits it, closes the popup and leaves the focus in the entry. The engine is then ended and an ordinary one selected (`app-integration/ime.json`, `ime-preedit.png`, `ime-candidates.png`). Source-built image only. Not covered: XWayland apps (nested G-IME-XIM only), real language engines, Escape and lock transitions, and a GNOME 51 comparison |
| `V-SHORTCUT-INHIBIT` | After V-IME. The nested consent gate's client (`crates/compositor/examples/shortcut-inhibit-client.rs`), run as the logged-in user under two proof-only app IDs with desktop entries, asks for `zwp_keyboard_shortcuts_inhibit_v1` once its window has the focus. Each request must start inactive, and stay so while the shell's question, which must name the app, is open; real Tab and Enter choose the answer. Allow: the client becomes active and a real Super tap does not open the overview; Super+Escape makes it inactive and a Super tap opens the overview, which Escape closes. Deny: the client never becomes active and a Super tap opens the overview. A new process of each app then gets the same answer with no question, and the real PermissionStore (table `gnome`, id `shortcuts-inhibitor`) holds `GRANTED` and `DENIED` for the two apps. What must not happen is watched for 2 s and every look is recorded. Afterwards the clients, their desktop entries and only those two permission entries are removed, and a question, window or overview left on screen fails the gate (`app-integration/shortcut-inhibit.json`, `shortcut-inhibit-*-question.png`). Same client fixture layer as V-PROTOCOL-CLIENTS, so it fails on the published image |
| `V-VIEWPORTER` | After V-SHORTCUT-INHIBIT. `protocol-probe viewporter`, run as the logged-in user, first raises `viewport_exists`, `bad_value` and `out_of_buffer`, then maps a 160x200 source of its 320x200 red and green buffer at 480x300. With the pointer off the window and the map animation over, the window must be 480x300, and in head 0's `screendump` the pixels 12 px inside its left and right edges and in its middle, converted with the output's scale, must be the source's green within 6 per channel. The window must go with its client (`app-integration/viewporter.json`, `viewporter.ppm`). A virtual GPU's composited scanout; same fixture layer, so it fails on the published image |
| `V-PROTOCOL-CLIENTS` | Runs last, with no input sent. The nested protocol gates' client (`crates/compositor/examples/protocol-probe.rs`), run as the logged-in user on the login compositor's socket, passes five checks one at a time: `xdg-foreign-v1`, `frame-pacing` (presentation-time and fifo), `idle-inhibit`, `xdg-dialog` and `activation`. Each must exit 0 with at least one `ok ` line; a failure, a 60 s timeout or a missing client fails the gate, and the other checks still run (`app-integration/protocol-clients.json`). The `arch-package` job builds the three gates' two clients and `packaging/marlin/vm-lane/Containerfile.protocol-clients` installs them for the integration leg only, so on the published image this gate fails. A virtual GPU; what stays nested-only is in [protocols.md](../protocols.md#real-clients) |

The `marlin-vm-integration` artifact holds `fresh-accounts/` and
`app-integration/`. The lifecycle artifact (`marlin-vm`) holds `serial.log`, `tuna-lines.log` (every
`tuna-*` line), the boot frames, `V-OVERVIEW.png` (the login overview),
`V-SESSION.png` (the desktop), and `manifest.json`.
The manifest records the base image digest, the test image ID, the Tuna Desktop
package, and the QEMU version. If the run fails or times out (15
minutes), the script prints the relevant serial lines before exiting.

When the shell has printed but has not logged `keybindings:` within
20 seconds, a bounded startup watchdog captures
`shell-startup-stack-1.json` in that boot's artifact directory. It captures
again at 60 seconds if startup is still stalled. If the shell prints
nothing, the first capture is 40 seconds after the DRM output appears.
The CI-only guest layer installs gdb; the dump includes every session
shell thread's kernel wait site/stack and user backtrace, without frame
arguments, locals, or debuginfod downloads. Guest transport/debugger errors
are retained in the JSON instead of hiding the startup failure. This
diagnostic does not restart the shell or relax any readiness gate.

After the assertions pass, `--tour` records a feature tour. The script
sends keys and pointer clicks through QMP to open the overview and search,
the app grid, quick settings, and the calendar. It then opens Disks,
System Monitor, and Files, switches between them with Alt+Tab, and turns
scroll mode on and off (Super+Shift+T, Super+R, Super+Left/Right). Last,
it locks the screen with Super+L and unlocks it with the `tuna-test`
password through PAM. Only the last repeated boot records the tour. The
script takes a screendump twice a second and plays the result back at
double speed. Before each section it inserts a title card, a committed
PNG in `scripts/lib/vm-tour-cards/` (`render.py` there redraws them). The
`tuna-tour` artifact, kept for 30 days, holds `tuna-tour.webm`,
`preview.webp`, and one `T-<section>.png` still per section. The tour
asserts nothing; only a missing video fails the job.

You need `/dev/kvm`, about 30 GB of free disk, and the podman and
`bootc install` commands from the job to run this locally. Do not use your
desktop session for it.

To drive the published image through GDM in a KubeVirt VM with keyboard
and pointer input and save a console frame for every step, see
[Published-image journey through Corral](../corral-journey.md).

To try guest-side code in a running VM before pushing, without the CI
queue or an image rebuild, see [Fast iteration on karnataka](../ci-fast-iteration.md).

## GNOME Core applications: installed-image evidence

`tuna-app-content` qualifies nested Chromium content, not the 28 Core
applications in [#397](https://github.com/tuna-os/tuna-desktop/issues/397).
The [2026-11-01 native Corral receipt](https://github.com/tuna-os/tuna-desktop/issues/397#issuecomment-6551467493)
records real installed-app operations on the owned `karnataka` KVM VM
`tuna-q-coreapps-native`. **No whole-app row is qualified by that partial run.**
Untested applications are not reported broken.

The published base was
`marlin@sha256:5ccc023cc73296d5e4d17cfbe38526935a405abcfb0095aad43b3a28bff182e6`,
with the original `tuna-desktop 1.0.0beta.2-2` package/source
`1e6ce28f4d5dfd7918ac7340bd93454a9fcc211c`. The explicit, local-only
app-installation fixture has image digest
`sha256:2a10d804cba17cc8fd7ef6a2bff7360adfc0f5821285632c1601e104fbf1ccfe`.
It installs normal Arch packages against the image's own sync databases,
preserves every originally shipped package/version and Tuna/GDM payload
hash, and does not add these applications to the shipping image.

All entries below are **native Arch packages**, identified by their actual
installed desktop-entry IDs. No Flatpak application installation is claimed.
The operation column is deliberately narrower than whole-app acceptance:

| Core application / application ID | Installed package and version | Actual bounded operation receipt |
|---|---|---|
| Audio Player — `org.gnome.Decibels` | `decibels 49.6.1-1` | Not exercised |
| Calculator — `org.gnome.Calculator` | `gnome-calculator 51.1-1` | Keyboard arithmetic, focused result and actual clipboard; different-result control |
| Calendar — `org.gnome.Calendar` | `gnome-calendar 51.0-1` | Real Cancel/Save; exact event UID, summary and dates in local EDS data |
| Camera — `org.gnome.Snapshot` | `snapshot 51.0-1` | Real camera-portal denial and denied consumer state; capture not exercised |
| Characters — `org.gnome.Characters` | `gnome-characters 51.0-1` | Not exercised |
| Clocks — `org.gnome.clocks` | `gnome-clocks 51.0-2` | Not exercised |
| Connections — `org.gnome.Connections` | `gnome-connections 51.0-1` | Not exercised; no remote-endpoint claim |
| Console — `org.gnome.Console` | `gnome-console 51.0-1` | Real shell pipeline/file bytes and inter-app clipboard paste |
| Contacts — `org.gnome.Contacts` | `gnome-contacts 51.0-1` | Actual local-book setup, Cancel/Add/Edit/Done; genuine EDS vCard payload |
| Disk Usage Analyzer — `org.gnome.baobab` | `baobab 50.0-1` | Not exercised |
| Disks — `org.gnome.DiskUtility` | `gnome-disk-utility 46.1-3` | Not exercised; disposable virtual disk is a fixture, not an operation pass |
| Document Scanner — `org.gnome.SimpleScan` | `simple-scan 50.0-1` | Not exercised; no scanner hardware claim |
| Document Viewer — `org.gnome.Papers` | `papers 51.1-1` | Actual PDF rendering, zoom and focused text selection/copy |
| Files — `org.gnome.Nautilus` | `nautilus 51.1-1` | Create/copy/rename/move/Trash/Undo with actual bytes, Trash origin and unchanged control |
| Fonts — `org.gnome.font-viewer` | `gnome-font-viewer 50.0-1` | Real external-font preview/install; installed bytes and changed fontconfig match |
| Help — `org.gnome.Yelp` | `yelp 49.2-1` | Not exercised; real `gnome-user-docs 51.0-1` content installed |
| Image Viewer — `org.gnome.Loupe` | `loupe 51.1-1` | Known image rendered; actual file-reference clipboard MIME/path observed |
| Logs — `org.gnome.Logs` | `gnome-logs 50.0-1` | Not exercised |
| Maps — `org.gnome.Maps` | `gnome-maps 51.2-1` | Not exercised; no Geoclue/location-service claim |
| Music — `org.gnome.Music` | `gnome-music 1:50.0-1` | Not exercised |
| Settings — `org.gnome.Settings` | `gnome-control-center 51.1-1` | Desktop launch/search only; no changed-control acceptance |
| Software — `org.gnome.Software` | `gnome-software 51.1-1` | Actual Flathub catalog and denied/cancelled system install; positive transaction not exercised |
| System Monitor — `org.gnome.SystemMonitor` | `gnome-system-monitor 51.1-1` | Not exercised |
| Text Editor — `org.gnome.TextEditor` | `gnome-text-editor 51.0-1` | Real picker cancel/grant, content edit, clipboard paste and Save As byte roundtrip |
| Tour — `org.gnome.Tour` | `gnome-tour 50.0-1` | Not exercised |
| Video Player — `org.gnome.Showtime` | `showtime 50.0-1` | Not exercised |
| Weather — `org.gnome.Weather` | `gnome-weather 50.0-1` | Not exercised; no weather-service claim |
| Web — `org.gnome.Epiphany` | `epiphany 51.2-1` | Not exercised |

The retained local archive is
`/home/ubuntu/dev/tuna-coreapps-397-20261101-partial.tar.gz`, SHA256
`3fdb26509936ebcd6cf91318aedcc150fb3d906ea5dffa76e4d1268620f89283`.
It includes numbered command/exit/output receipts, full-resolution frames,
the native inventory, actual payload controls and the original fixture-build
log. The issue comment gives exact package/archive/ELF/disk identities and
receipt numbers. This is private Corral evidence, not a trusted CI artifact
or final shipped-image certification.

Failed observations remain failures: an invalid QMP display-console selector
crashed the owned emulator; initially coalesced pointer motion/press was not
a reliable click; a requested image-clipboard MIME was not offered; and PDF
copy before focusing the document retained the previous clipboard. Corrected
input and actual consumer data distinguish those fixture/interaction outcomes
from application defects. No Contacts defect was inferred after correctly
positioned input selected its real address book. A normal user font install
resolved missing CJK glyph coverage without changing the default image.

Remaining #397 acceptance includes the unexercised principal operations,
per-app linguistic IME, applicable handlers/portal grants, scaling, settings
persistence, service-owner/negative/restart controls, complete lock/restart
recovery, and a rerun against the qualified final package/image. Camera and
scanner physical behavior remains separate from explicitly named emulation.
The run stopped when `karnataka` SSH/SFTP/legacy-SCP transport became
unreachable; final beta3 qualification inputs had not been supplied.
No timeout, lock policy, host capacity setting or qualification floor was
relaxed.

The recovered current-build producer payload lives in
`scripts/lib/core_apps.py` and the typed installed observers under
`packaging/marlin/vm-lane/core-apps/`. It uses the existing native
QMP/QGA/GDM lifecycle, not a second VM producer. Its explicit CI-only
`CORE_APPS=1` image installs the 28 original distro applications and retains
the installed package delta. The UID 1000 account's `wheel` membership comes
from the ordinary fixture layer (`useradd -G wheel`, shared with the native
automatic-timezone row); the Core layer requires that baseline, records both
group sets and that it changed none, and does not install authorization rules
or replace stock polkit/consent. The two ordinary lifecycle rows use that
same account.

The private `TUNA_COMPOSITOR_STATE` opt-in additionally exposes per-live-binding
**server emission**, not application-consumption, counters at the actual
`WlSurface::key` → `WlKeyboard.key` send path. The default does not count keys,
allocate observer storage, or take observer snapshots. Evidence joins actual
kernel-accepted or D-Bus-admitted original PID/UID with a live process pin,
generational connection/resource identity, native window, and seat focus to
the original installed process. Mutter ServiceChannel sockets are created
by the compositor and passed to the admitted application; their raw
`SO_PEERCRED` identifies the socket-pair creator, not the application.
Both window and focus observer records therefore use the original pinned
caller credentials already retained at connection admission. Missing
credentials, missing UID/pin, and exited peers are unevaluable; there is no
fallback to the compositor PID or a later numeric-PID lookup. Every app requires a fresh
prelock positive delta, unchanged counters during locked negative input and
unlock, and another fresh postunlock positive delta. Missing, recreated,
retired, late-enabled or overflowing bindings are unevaluable, never zero
passes. Independent application text/payload, frames, service outcomes,
100%/150% scaling and restart persistence remain separate requirements.
IME evidence is physical `nihao`/Space through installed libpinyin with visible
preedit in the original packaged app, its exact commit and clipboard readback;
a helper or file chooser cannot qualify the app's editable interface.

This source payload is not a 28-app receipt. The fixture uses genuine packaged
production Radicale inside the existing guest for authenticated CalDAV and
CardDAV, original Calendar/Contacts UI and EDS consumption, independent DAV
payload readback, wrong-password denial, and service/frontend persistence.
Its owned loopback service is not an HTTP echo, host listener or shipping
service. Software requires genuine signed previous/current Flathub objects
for install/update/remove; maps, forecasts and reverse geocoding require
their real providers. GeoClue's named New York static source is emulated
input, not GPS.

Normal image construction runs the packaged `tuna-geoclue-agent-policy`
helper, which verifies the pristine packaged vendor main configuration and
adds the real `tuna-shell` ID to its complete vendor agent list in an early
fragment. It preserves later administrator overrides and refuses a modified
administrator main configuration or a later policy that excludes Tuna.
GeoClue's [whitelist replacement semantics](https://man.archlinux.org/man/geoclue.5.en.txt)
require retaining that full list, not replacing it with only Tuna. The helper
does not change application grants, vendor main bytes, or any live session.
The qualification fixture only reads effective admission; it never spoofs
`gnome-shell` or adds `allowed=true` for Maps/Weather. The actual shell logs
successful `AddAgent` completion; absent errors alone do not prove acceptance.
Automatic timezone
requires the original active packaged `gsd-datetime` PID/UID and passive real
service traffic through timedated, `/etc/localtime` and the panel, including
both disabled controls and restoration. Absent inputs fail the full run;
source coverage, counter tests and the old nine-operation archive cannot
close #397 or #359.

The [native Core job in CI run 41464650830](https://github.com/tuna-os/tuna-desktop/actions/runs/41464650830/job/125362607498)
failed at `desktop.discover` (`guest.py:142`) before completing the matrix.
Its retained `native-core-apps` artifact `13156997730`,
`core-apps/00025-normal-launch-org.gnome.Nautilus.json`, records Nautilus
window 2 with `client_pid=1935`; `session-owner.json` identifies PID 1935 as
the original compositor. This exposed the observer's use of socket-pair
creator credentials on the service connection. The correction preserves
the strict app bus/PID/UID join and actual server-emission requirements.
Socket regression controls cover the separate live admitted process,
expired pins, and absent original credentials/pin/UID, but do not qualify
Nautilus or any of the 28 applications. A fresh source-bound native Core
matrix on the installed app/service/reference-GDM path is still required;
the failed run is not a pass and must not be retried merely for green.

The [native Core job in CI run 42395487640](https://github.com/tuna-os/tuna-desktop/actions/runs/42395487640/job/128507853672)
completed Fonts, Calculator and Image Viewer and failed in Document Viewer at
`picker-actual-content-cell`. Its `native-core-apps` artifact shows the host
driver's fault, not the product's or the chooser filter's. The Files location
entry is a `GtkEntryCompletion`: typing `<fixture>/` pops the directory's
children up in a list below the entry, that list selects the row under the
pointer, and Return with a selected row puts the row into the entry instead
of activating it. In `core-apps/00728-guest-desktop-tree.json` the picker
window is at `[195, 141, 890, 550]`, the list at `[275, 59, 426, 176]` inside
it, and the compositor's `pointer_position` is `[797.6, 253.3]`, where the
previous chooser's file cell had been clicked. After Return
(`00733-guest-desktop-tree.json`) the list is gone, the entry is still focused
and reads `<fixture>/web/`, and the view still shows Papers' empty start
folder. The first Image Viewer chooser (`00453`, pointer at `[617.5, 419.5]`,
outside the list) navigated; its later choosers (`00480`, `00679`) took the
same `web/` row and passed only because Files had reopened in the fixture
directory. `Desktop.enter_location` now rests the real pointer on the entry,
counts exact reads only while the compositor reports it there, and requires
Return to close the entry; the Disks journey uses the same helper.
`scripts/tests/test_core_apps_desktop.py` replays that geometry. The host
driver and guest observer unit tests (`scripts/tests/test_core_apps_*.py`,
`test_vm_native_await.py`, `test_geoclue_agent_policy.py`) run in the CI
`check` job; they do not qualify any application.

That run also measured the budget: 10 min 46 s of setup, 68 s to a logged-in
session, then 139 s, 86 s and 173 s for the three completed applications.
At that pace 28 applications need about 63 minutes, more than the 60-minute
job allows after setup, so a single boot could not pass even with every
application working. The consumer now runs as six parallel boots of one
admitted image, split by domain (the data domain in two), and a join job recomputes completeness from
their receipts before `V-CORE-APPS` is written
([Required native Core applications](../vm-lifecycle.md#required-native-core-applications)).
The partition, the per-leg share and the join verdict are covered by
`scripts/tests/test_core_apps_legs.py`, and selection by
`scripts/lib/ci-select-lanes-tests.py`. The split has run in CI, but only the
`basic` leg has passed ([#1881](https://github.com/tuna-os/tuna-desktop/issues/1881)).

Connections' clipboard is checked from local to remote only: the URI copied
from its own entry must reach the VNC server's clipboard, which Connections
forwards from its local clipboard (`vnc-connection.vala`
`on_owner_change_cb` → `client_cut_text`). Copying remote text to the local
clipboard is an upstream GNOME 51 gap, not a Tuna one. gtk-vnc 1.6.0
negotiates the extended clipboard and, with clipboard sync off by default,
drops inbound text in `vncdisplay.c` `on_clipboard_text_received`, while
Connections 51 listens only to `vnc-server-cut-text`. The system leg
therefore claims no remote → local copy, and it does not assert that the
local clipboard stays unchanged, which would pin the upstream bug
(parity-ledger row P-SY-15).

Calendar, already running when Files opens the exported `.ics` in it,
shows its import dialog in its existing window and stays unfocused behind
Files, as on GNOME 51. Files passes a valid activation token, but
`gcal_application_open` calls `g_application_activate`, and since GLib
2.85.2 (commit 1bb48a76) that runs `before_emit` with the instance's own
platform data, which resets GTK's startup id. Calendar then presents with
a token it mints while unfocused, which Mutter and Tuna refuse
(`meta-wayland-activation.c` `token_can_activate`): the window demands
attention and the shell posts "“<window title>” is ready" under
"Calendar" (`windowAttentionHandler.js`). The calendar leg asserts that focus
stayed on Files while the compositor state flags Calendar's window
(`windows[].demands_attention`), moves the pointer onto the banner as it
shows (it holds the banner past its four seconds), reads the title and
body from the shell's accessibility tree, clicks the banner, and requires
Calendar's window to take focus, its flag to clear and the notification to
go before it cancels the import dialog (parity-ledger row P-WM-13).

Software opens its `.flatpakref` fixture explicitly, not through the
session's default handler. The Marlin image configures
`io.github.kolunmi.Bazaar` as the default for `application/vnd.flatpak.ref`,
a TunaOS image choice outside this repository, and Bazaar is not the app
under test. The system leg records the default three ways (GIO's default for
the file, `xdg-mime query default application/vnd.flatpak.ref`, and the
`mimeapps.list` entry that configures it, by the XDG MIME Applications
lookup order) and requires them to agree: the claim is that Tuna honours the
image's configured default, not that Software is the default. It then opens
the file with GNOME Software's own `.flatpakref` entry,
`gnome-software-local-file-flatpak.desktop`
(`Exec=gnome-software --local-filename %f`), via `gio launch`;
`gs-application.c` hands `--local-filename` to the running Software's
`filename` action, whose details page the install/remove journey
continues from.

Software offers no updates on the Marlin image. The image sets
`org.gnome.software allow-updates=false` and locks the key in dconf, which
leaves updates to the image's own updater. GNOME Software binds its Updates
page's visibility to that setting (`gs-shell.c` `gs_shell_setup`), and the
updates page and update monitor refuse to check (`gs-updates-page.c`,
`gs-update-monitor.c`). The system leg records the setting, its schema
override and its lock, and with gitg rolled back to its previous commit it
requires that Software shows no Updates page and leaves the outdated app
alone. If an image allows updates, the leg updates gitg from that app's own
row on the Updates page instead.

Calendar and Contacts are restarted after the EDS outage before the
delete step. Neither reconnects to a restarted EDS factory. Calendar
connects each calendar's `ECalClient` once (`gcal-calendar.c`
`gcal_calendar_initable_init`), folks connects each address book's
`E.BookClient` once (`edsf-persona-store.vala` `prepare`), and neither
handles `backend-died`. Until restarted, Calendar shows the recovered
calendar read-only, with its event popover offering "View Additional
Details" (`gcal-event-popover.c`).

Maps opens the searched place at the viewport's maximum zoom, 18: libshumate
raises the vector source's limit to at least 18 (`shumate-vector-renderer.c`)
and Maps disables zoom-in there (`mainWindow.js`
`_updateZoomButtonsSensitivity`). The web leg therefore requires the Zoom In
control to be insensitive, then checks that Ctrl+minus and Ctrl+= each store
the expected zoom level.

Maps' place view keeps a spinner instead of its title and Share Location
until the public Overpass server answers for the chosen OSM object
(`placeView.js` → `overpass.js` `populatePlace`). Maps waits as long as its
query allows, `[timeout:180]`, with no client timeout, and populates the
view on any answer. Run 46251591807 still showed the spinner at 30 s, and
the server took 33–51 s for that same query in the hour after, so the web
leg waits for the place view with the 180-second budget that
`scripts/lib/vm_native_desktop.py` reserves for waits an app itself makes on
a public service. Maps stores the place once populated
(`placeStore.addPlace`), so the Weather handoff's later view of it does not
query Overpass again.

Calendar's restart ends its process with Calendar's own `--quit`. D-Bus
activation starts it as `gnome-calendar --gapplication-service`, and as a
service it stays 3 minutes after its last window
(`gcal-application.c`: inactivity timeout `3 * 60 * 1000`); Ctrl+Q only
destroys the window (`gcal_application_quit`). Run 46251591807 saw the
process outlive the 30-second departure wait, so a relaunch would have
reused it. After Ctrl+Q has closed the window, the calendar leg runs
`gnome-calendar --quit`, which the running instance handles by quitting
(`gcal_application_command_line`), and the new process must differ from the
original.

Software's restart ends its process the same way, with Software's own
`--quit`. Its desktop entry is `DBusActivatable`, so a launch from the
shell starts `gnome-software --gapplication-service`, and for a service
the quit action (Ctrl+Q) only hides the window (`gs-application.c`
`quit_activated`); run 46285973263 saw the process stay. After Ctrl+Q has
hidden the window, the system leg runs `gnome-software --quit`, which the
running instance handles with its `shutdown` action (job manager shutdown,
then quit), and the new process must differ from the original.

Calendar's editor deletes through its Delete Event row, an `AdwButtonRow`
at the bottom of the editor's scrolled page
(`gcal-event-editor-dialog.blp`). The calendar leg scrolls it into view with
the wheel and clicks it, as a user does; an accessible press of the row
failed in run 46285973263, and it lay below the pane's visible part. For an
event without recurrence the editor closes with no confirmation and the
event leaves EDS when the "Event deleted" toast times out
(`gcal-window.c`), so the pointer then moves off the toast, which pauses
its timeout while hovered (`adw-toast-widget.ui`).

Weather's GeoClue fix is not the fixture's exact point. Weather asks for
city accuracy (`RequestedAccuracyLevel` 4), and GeoClue then serves the
static source's scrambled copy: latitude moved by up to 3 km, longitude
kept, `Accuracy` widened by the same range
(`gclue_location_source_set_location`). The web leg requires the fixture's
longitude and a latitude within the fix's own reported accuracy; exact
clients such as Maps get the fixture itself.

Showtime's resume checkpoint is brought to between 1:00 and 2:00 of the
3:00 fixture with its own seek buttons before the restart, since playback
runs on through the earlier crosscut phases: run 46285973263 paused at
2:53, and the restarted window reached the end of the video during its
probe.

## gtk-office-suite qualification lane

[#1757](https://github.com/tuna-os/tuna-desktop/issues/1757) extends the
Core matrix ([#397](https://github.com/tuna-os/tuna-desktop/issues/397)) with
one cross-repo journey that also feeds gtk-office-suite#1209: preinstall on a
fresh image, open docx/xlsx/pptx from Files (thumbnail, correct app, no
default-app prompt loop), edit and save through the portal, Overview search,
Lifafa/Mandelbrot notifications, and the Decks/Mandelbrot screen-share leg.
`scripts/tuna-office-suite-lane --results FILE [--require-all]` validates a
driver's per-leg results and prints the table to cite from both issues; a leg
with no result is `not-run`, never `pass`
(`python3 scripts/tests/test_office_suite_lane.py`).

**Not yet qualified.** The driver that runs the real GTK apps (reusing the
session-restore harness, #1631–#1634) is not written, and it depends on a
beta.4+ image, the FlatPark search-provider/thumbnailer files, and #1636
(ScreenCast v5) for the screen-share leg. This change adds the leg contract
and reporting only; no leg has run. The script exits 2 on malformed input and
1 when no leg has a result. CI wiring (a proof-lane assertion in
`.github/workflows/ci.yml` and a `scripts/ci-select-lanes` route) is still
owed and needs a change a worker cannot make; until then this unit test is
not run by CI.

The Overview search leg has its own VM journey: the report-only
`marlin-vm-suite-search` leg types the title of a real document into the
overview and opens it from the section of the FlatPark build of Letters, Tables
or Decks ([vm-lifecycle](../vm-lifecycle.md#report-only-flatpark-suite-search),
#1756). Its first run,
[51395463699](https://github.com/tuna-os/tuna-desktop/actions/runs/51395463699),
started no provider: the journey lacked the opt-in that Flatpak's
`DefaultDisabled` requires, which it now makes. It passed on `main` in
[run 51452332841](https://github.com/tuna-os/tuna-desktop/actions/runs/51452332841)
(2026-12-23).
Its Compass assertion, `V-SUITE-SEARCH-COMPASS` (#2654), was added after that run.
It runs on schedule and dispatch only, cannot fail `marlin-vm`, and is not a
ledger input. Its logic is tested without a guest by
`python3 scripts/tests/test_vm_suite_search.py`.

## Output hotplug storm

The nested backend has one fixed output, so hotplug runs on real DRM: the
`hotplug` lane of `ci.yml` (4 rounds; `scripts/ci-select-lanes` selects it
for the harness and for the DRM, window, lock, colord, ScreenCast and
DisplayConfig code, and its `H-*` assertions feed the parity ledger), and
the `hotplug` job of the `nested stress` workflow (nightly at 30 rounds, on
`workflow_dispatch`, and on pull requests touching
`scripts/tuna-hotplug-stress` or the workflow). `scripts/tuna-hotplug-stress`
creates a vkms configfs instance (Linux 6.19 or newer; the job pins
`ubuntu-26.04`) with three CRTC/connector pipes. Connector A starts
connected; writing a connector's configfs `status` plugs or unplugs any of
them and makes the kernel send a real udev `HOTPLUG=1` change for the card.
`tuna-compositor --backend drm` runs on that card under a private seatd
and session bus with the GTK shell. Three GTK 4 clients animate every
frame; each is placed on its own output by moving a uinput mouse there,
as Mutter places new windows on the pointer's monitor.

Each round plugs B and C, applies an `ApplyMonitorsConfig` (method 1)
that moves B after C and gives B, or A on odd rounds, its largest
supported scale, toggles the overview with a uinput Super and Escape,
unplugs and replugs the primary every third round, writes a
`monitors.xml` configuration for A+B and replugs B into it every other
round, then unplugs C and B. After every step the compositor state must
show:

- `H-OUTPUTS`: the wl_outputs and DisplayConfig's monitors are exactly the
  connected connectors;
- `H-REHOME`: every window sits on its own output while that is
  connected, else on the primary, and still prefers its own output
  (Mutter's `meta_window_update_for_monitors_changed`);
- `H-CLIENTS`: every client process is alive and keeps drawing frames;
- `H-SCALE` and `H-STORED`: the applied scale and arrangement, and the
  rewritten `monitors.xml`, reach the outputs;
- `H-INPUT`, `H-LIVE`: the overview answers the keyboard, the compositor
  never exits or panics and the shell never exits;
- `H-ALL-UNPLUGGED`: after the rounds, A, B and C in a row at scale 1 are
  all unplugged at once. With no connector the compositor, shell and
  clients stay alive, every window keeps its geometry and its own output
  and the pointer holds (Mutter's `meta_window_update_for_monitors_changed`
  finds no monitor and moves nothing). Plugged back, the arrangement and
  every window's pre-unplug geometry return, the clients draw again and
  the overview and pointer answer;
- `H-COLORD`: the real colord, on a private system bus as in
  `tuna-drm-smoke`'s D-COLORD, lists exactly one display device per
  connected output (`GetDevices`, `Kind` and `XRANDR_name`), and a
  replugged output gets its device id back (Mutter's
  `meta_color_manager_monitors_changed` → `update_devices`).

After the rounds, `H-CAST-REMOVED` plugs B and shares it through the
installed `xdg-desktop-portal-gnome` (the backend's restore data stands in
for the picker) to a `pipewiresrc` consumer on a private PipeWire, then
unplugs B. As Mutter's `meta-stream-monitor.c` `on_monitors_changed`
stops the stream (`meta_stream_stop`, then `on_stream_closed` closes the
session), Mutter's `Session.Closed` and the portal session's `Closed`
must arrive within 5 s, the PipeWire node and the compositor's capture
stream must go, the log must show the stop and no frame attempted for B,
and a new cast of A must stream. Monitor casts survive only a change that
keeps their logical rect (Mutter's `update_monitor`); area casts stay
open and get no frames while no output lies under them. The backend
fetches DisplayConfig's state asynchronously after it starts and on every
`MonitorsChanged` (`displaystatetracker.c`), and a `Start` it handles
before that reply finds no monitor for the restore data and opens the
picker instead. Owning its bus name is not enough, so each cast first waits,
through a session-bus monitor (`scripts/lib/tuna_display_state_watch.py`),
for the backend to have received DisplayConfig's current serial.

`H-GROWTH` bounds the compositor and shell as the churn lane does: final
PSS within round-0 PSS × 1.25 + 64 MiB and fds within round-0 + 32. Each
round's sample in `metrics.jsonl` and `report.json` has, per process, the
kernel's `Pss_Anon`/`Pss_File`/`Pss_Shmem` split, PSS by mapping kind
(heap, anonymous, shared memory, GPU, files), fds and mappings
(`scripts/lib/tuna_process_metrics.py`, shared with `scripts/tuna-stress`);
the gate's line names the processes and kinds that rose most since round
0. `smaps-round0-*` and `smaps-final-*` are each process's mappings after
the first and the last round, `state-round0.json` the compositor state
after the first, and every step in `report.json` has each process's PSS.

After the storm, `H-LOCK-HOTPLUG` locks the session with a uinput
Super+L and plugs B in: the state's `lock_outputs` must list B (the GTK
shell made B its own ext-session-lock surface, as GNOME's unlock dialog
covers every monitor on `monitors-changed`), and every locked frame B
draws (`frame_cost`) must hold no window or layer (`content_roots` 0, no
`drawn_windows`) though client B's window is re-homed onto B. B is
unplugged, then the session unlocks through a real PAM stack (pam_wrapper
serving `tuna-lock` from a private password file, typed on the uinput
keyboard); the clients must draw on A again and Super open the overview.

`H-SCROLL-ORIGIN` then plugs B and C, makes B the primary to the right of
A and turns scroll mode on with Super+Shift+T: the state's `strips` must
name B, and its first column must start at B's left edge once the view
offset is undone. It turns the mode off again, makes A primary and unplugs
C and B.

`H-SCROLL-CLIP` turns scroll mode on with A alone, so that every column starts
on A, and then plugs B to the right of A: B's client's column goes home to B.
It makes A's two remaining columns full width (Super+F), so that with the view
at the first (Super+Home) the second lies on B. It clicks on B where that
column overflows, past B's own column: that column must not take the focus. It
puts the widths back and turns the mode off.

`H-SCROLL-OUTPUTS` plugs B to the right of the primary A and turns scroll mode
on: each client's column must be in its own output's strip, and after a
workspace switch B's must be unchanged. It then turns
`workspaces-only-on-primary` off, checks each column again, and checks that
both are in A's once B is unplugged. It then turns both back.

`H-SCROLL-REPLUG` plugs B and C to the right of A, turns scroll mode on and
reads the state's `strips` list. It must have the same entries, in any order,
after B is unplugged and plugged back, and after all three connectors are.

`H-SCROLL-FOCUSED-OUTPUT` plugs B to the right of A, ends B's client, turns
scroll mode on, presses on the empty B and opens the client again with the
pointer back on A: its column must be on B.

`H-SCROLL-DRAG` plugs B to the right of A, turns scroll mode on and Super+drags
A's client to B: its column must be in B's strip, in A's once B is unplugged,
and in B's again after the replug. A second drag brings it back to A.

`H-SCROLL-MOVE-MONITOR` plugs B to the right of A, turns scroll mode on,
presses on A's client and moves its column to B with Super+Shift+Ctrl+Right,
then back with Super+Shift+Ctrl+Left.

`H-SCROLL-EDGE-SECONDARY` plugs B to the right of A, turns scroll mode on,
opens a second client on B and makes both columns there full width. With the
pointer at B's right edge the preview must be of B's off-screen column, and a
click must focus it.

`H-SCROLL-ORIGIN`, `H-SCROLL-CLIP`, `H-SCROLL-OUTPUTS`, `H-SCROLL-REPLUG`,
`H-SCROLL-FOCUSED-OUTPUT`, `H-SCROLL-DRAG`, `H-SCROLL-MOVE-MONITOR` and
`H-SCROLL-EDGE-SECONDARY` each leave A the only connected output, whether they pass or fail.

Last, with A, B and C in a row, `H-TABLET-CYCLE` (P-IN-05) rests the pen of
an emulated Wacom Intuos Pro M (`scripts/lib/tuna-uinput-tablet.py
intuos-pro-m`) on the desktop and presses its upper button, which a private
GSettings keyfile sets to `switch-monitor`. An external tablet, unlike
D-TABLET's display-integrated Cintiq, also stops at the span of all monitors
(Mutter's `cycle_logical_monitors`). Two laps must each visit A, B, C and
the span once, in the same order (`scripts/lib/tuna_tablet_cycle.py`). After
every press the state's `tablets` must name the output, a pen a quarter in
and half down the tablet must land there on it, and the tablet's `output`
key must hold it. C is then unplugged while the tablet is on it: the tablet
spans A and B and cycles only them, and once C is plugged back it is in the
cycle again.

Pull requests and dispatches run 4 rounds, nightly 30; a dispatch's
`hotplug_rounds` input (and `churn_rounds` for the churn lane) runs
another count, and its `hotplug_heaptrack` input runs the storm a second
time with `--heaptrack`: the compositor and the shell record their
allocation backtraces (`heaptrack/heaptrack-<name>-<pid>.zst`, read with
`heaptrack_print`). That run is a diagnostic, since the profiler's memory
counts in its `H-GROWTH`. The artifacts keep the compositor, shell and
client logs, every step's outputs and window rectangles (`report.json`),
the metrics and the state at a failure.

To run it on a host with Linux 6.19+, colord and sudo, after building
`tuna-compositor` and `tuna-shell-gtk`:

```sh
scripts/tuna-hotplug-stress --rounds 4 --out /tmp/tuna-hotplug-fresh
```

Configuration changes come from connector hotplug the way Mutter's
`meta_monitor_manager_ensure_configured` picks them: a stored
configuration for exactly the connected monitors, else the current or
previous configuration covering them, else a linear one with the primary
kept first. Unlike Mutter, which reads `monitors.xml` once at startup,
the stored configuration is read from the file at each hotplug. Real
panels, EDIDs and multiple GPUs are not covered.
