# P-SY-15

**Behavior:** The GNOME 51 Core applications (#397) run from their native packages in the session: each one's principal operation, IME, scaling, lock and restart

**Status:** partial

**Owner:** —

**Tests:**

**Evidence:**

Exercised by the six `native-core-apps` legs ([testing.md](../testing.md#gnome-core-applications-installed-image-evidence), [vm-lifecycle.md](../vm-lifecycle.md#required-native-core-applications));
no complete `V-CORE-APPS` matrix yet.
In dispatched full CI [run 52011199767](https://github.com/tuna-os/tuna-desktop/actions/runs/52011199767) on `main` (commit `e9ac7f958efa3ca3b2012ff0e1266b076c765cc4`, after PR #3414's `3883e22c5c6a64314a5c24597ea429e1ac5e19a6`), `native-core-apps-system` passed (`V-CORE-APPS-LEG` true) with all six system applications completed (`org.gnome.Connections`, `org.gnome.Software`, `org.gnome.DiskUtility`, `org.gnome.SystemMonitor`, `org.gnome.Logs`, `org.gnome.baobab`).
In the same run's `native-core-apps` join, `V-CORE-APPS` failed (`core-apps-leg` overall result `failure`, `installed_signed_release_qualified` false): `basic`, `data`, `calendar`, and `system` passed, while `media` (`org.gnome.Showtime`, `org.gnome.SimpleScan`, and `org.gnome.Snapshot` not completed) and `web` (automatic timezone not qualified) failed.
In that run the media leg stopped at Showtime (`01322-failed-showtime-reopened-paused.json`, `timeline.json`): the fixture had played to 1:30 when the broken file replaced it, so reopening it showed Showtime's Resume/Start Again choice over a "Pause" transport and no "Play" for the leg to press. The leg then pressed Resume and also required the choice to leave the accessibility tree; the Play path is unchanged. SimpleScan and Snapshot were never reached, so that run shows nothing about the camera stream loss.
Runs after that Resume fix (for example [run 52674836701](https://github.com/tuna-os/tuna-desktop/actions/runs/52674836701) at commit `14f33e91f`) stopped at that assertion (`showtime-resumed`): the tree still listed `Resume` and `Start Again` after the press.
Showtime 50.1 hides the choice only by animating its opacity to 0 and clearing `can_target` (`showtime/widgets/window.py` `_set_overlay_revealed`), so the widgets stay visible to accessibility.
The leg now requires "Pause" shown and the Showtime position to advance at least 1 s past a reading taken after the press.
[Run 52735604201](https://github.com/tuna-os/tuna-desktop/actions/runs/52735604201) (commit `9762213a8`) got past Showtime with it and stopped in Snapshot: four camera starts crashed in llvmpipe (below), the last two in one step, so the camera stream loss was not reached.
Run 52011199767 also failed overall on unrelated jobs (including `journey-package`, `clouddrive-mount`, `gtk-shell-shard (4)`, and `journey`), so `parity-ledger` did not pass.
Upstream gap: Connections 51 does not copy remote text to the local clipboard.
gtk-vnc 1.6.0 negotiates the extended clipboard and, with clipboard sync off by default, drops inbound text (`vncdisplay.c` `on_clipboard_text_received`), while Connections listens only to `vnc-server-cut-text` (`vnc-connection.vala`).
The system leg checks local → remote copy only and asserts nothing about the local clipboard afterwards.
Upstream gap ([report](../upstream-reports/gnome-calendar-delete-focus-abort.md)): Calendar 51 aborts about 5 s after an event is deleted from its editor, when the undo toast expires.
AdwDialogHost restores focus to the event widget Calendar has just hidden (`adw-dialog-host.c` `last_focus`).
Removing the event unparents that widget while it holds focus, so GTK's after-paint focus move (`gtkwindow.c` `maybe_unset_focus_and_default`) reaches `gcal_month_view_focus` with a detached event widget, and `g_assert (GCAL_IS_MONTH_VIEW_ROW (self))` fails (`gcal-month-view-row.c:1459`).
The calendar leg checks that the delete reached EDS and DAV, requires exactly that abort (SIGABRT, the assertion, the coredump frame), and starts Calendar fresh;
any other departure fails.
Upstream gap ([report](../upstream-reports/pipewire-gst-src-silent-disconnect.md)): `pipewiresrc` can stop without a bus message when PipeWire stops, so Snapshot 51 keeps its normal camera page on a frozen picture and reports nothing (run 51859607353).
The media leg still accepts "Could not play camera stream".
Without it, the leg requires exactly that gap: every camera unit inactive, the same Snapshot with its main thread running or idle, the normal shutter and no message in any read, an unchanged picture after the Vivid pattern is changed, and no photo.
From the stop to the verdict, no tree read may end 5 s or more after the previous one started, so a five-second toast cannot fall between them; a toast read late still counts as the toast.
The shell starts applications with their output on `/dev/null`, so for this Snapshot the leg uses a per-user copy of its desktop entry that runs it under `systemd-cat`, checks that stdout and stderr are that journal stream, and requires no error line since the stop.
It records this as `native_silent_disconnect`, never as a toast; the shutter-refused and restore checks apply either way.
Upstream gap, llvmpipe only ([report](../upstream-reports/mesa-llvmpipe-dmabuf-unmap.md)): on software GL, GTK downloads Snapshot's camera dma-bufs through llvmpipe.
PipeWire exports V4L2 buffers read-only, llvmpipe's own import maps read-write and fails, and the dri_sw fallback munmaps the texture on the next sampler bind while a queued scene still samples it.
Snapshot then crashes intermittently in shader code.
Real GPUs do not take this path.
On software GL the shell now starts Snapshot with `GDK_DISABLE=gl`, `GSK_RENDERER=vulkan` and `GDK_VULKAN_DISABLE=dmabuf`, so GTK maps the camera's frames itself; without Vulkan ([run 52779885230](https://github.com/tuna-os/tuna-desktop/actions/runs/52779885230)) it streamed and took two photos without a crash, but too slowly for the leg's next step.
The media leg allows a bounded number of such Snapshot crashes (at most 4 per leg), each identified by its exact signature (SIGSEGV, rip in anonymous r-x JIT code, fault inside a camera buffer plane in the unmapped hole, `gdk_texture_downloader_download_into` inside libgallium), and starts Snapshot again once for the launch or streaming step that crashed;
a step that crashes twice, a crash past the cap, a core already recorded, or any crash with a different signature fails.
The Marlin image configures `io.github.kolunmi.Bazaar` as the `.flatpakref` default (a TunaOS image choice): the system leg asserts that the session honours that configured default (GIO, `xdg-mime` and the configuring `mimeapps.list` agree), not that Software is the default, and opens the fixture in Software through Software's own `gnome-software-local-file-flatpak.desktop`.
The Marlin image also sets and dconf-locks `org.gnome.software allow-updates=false` (a TunaOS image choice; updates come from the image's own updater): Software then hides its Updates page (`gs-shell.c` `gs_shell_setup`), and the system leg records the setting, override and lock and asserts that behaviour with an outdated app installed, rather than an in-app update.
