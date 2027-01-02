# P-ST-09

**Behavior:** Apps panel: permissions, background apps, global shortcuts, default handlers and removable-media autorun

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-SHORTCUT-CONSENT
- cargo:shortcut_consent_cannot_survive_a_lock_or_focus_change
- cargo:buttons_escape_and_close_map_to_gnome_responses
- cargo:missing_or_malformed_store_data_asks_and_never_grants
- cargo:each_request_is_answered_once_and_superseded_ones_never
- cargo:only_remembered_answers_for_known_apps_are_saved
- runa:automount_mounts_a_hotplugged_volume_with_the_mount_operation
- runa:automount_refuses_inactive_inhibited_mounted_and_locked
- runa:unlock_mounts_waiting_volumes_without_autorun
- runa:autorun_follows_the_first_content_types_setting
- runa:autorun_never_and_unallowed_mounts_do_nothing
- runa:wrong_passphrases_ask_again_other_failures_do_not
- runa:sniffer_counts_a_real_directory_tree
- runa:interface_matches_gtks_mount_operation_handler
- runa:unlock_returns_the_gvfs_detail_keys
- runa:cancel_aborts_and_a_choice_returns_its_index
- runa:a_replaced_or_closed_call_is_unhandled_not_aborted
- runa:busy_apps_are_listed_once_in_the_callers_order
- cargo:a_process_is_named_by_the_unit_that_holds_it
- cargo:a_gio_launch_names_only_the_process_it_started
- proof:G-MOUNT-HANDLER
- proof:MOUNT-PROCESSES
- cargo:actual_gtk_mount_dialog_buttons_are_hit_by_their_accessible_extents
- proof:MOUNT-BUTTON-EXTENTS
- proof:V-INTROSPECT-SANDBOX
- proof:V-INTROSPECT-TRANSIENT
- proof:V-INTROSPECT-PICK
- proof:V-INTROSPECT-X11
- cargo:x11_client_pin_accepts_a_live_process_older_than_its_window
- cargo:x11_client_pin_refuses_a_process_started_after_its_window
- cargo:x11_client_pin_refuses_a_changed_second_answer
- cargo:x11_sandbox_identity_is_published_apart_from_a_forged_wm_class
- proof:V-GLOBAL-SHORTCUTS
- proof:V-SETTINGS-APPS
- proof:V-DEFAULT-HANDLERS
- proof:V-REMOVABLE-MEDIA
- proof:V-MOUNT-HANDLER
- proof:V-ENCRYPTED-MEDIA
- proof:S-RUNA-PROMPTS
- proof:S-RUNA-NOTICES

**Evidence:**

Shortcut-inhibit requests need consent and the decision persists per app in PermissionStore (G-SHORTCUT-CONSENT).
The Background portal reads a sandboxed Flatpak app's state through Introspect on a Marlin VM (V-INTROSPECT-SANDBOX).
It omits an app whose only window is a dialog on another app's window, and gets no answer while the session is locked (V-INTROSPECT-TRANSIENT, source-built image, #410).
The ScreenCast portal's GNOME share dialog offers ordinary, sandboxed and transient dialog windows, shares the picked one and drops a closed one (V-INTROSPECT-PICK, source-built image, #410).
An X11 app gets its sandbox identity from the X server's client PID, checked against PID reuse, and not from its `WM_CLASS`; V-INTROSPECT-X11 checks this with a Flatpak and an unsandboxed client through `Background.GetAppState` (source-built image, #410).
On the source-built Marlin image, a native and a Flatpak app each bind, rebind and get back a global shortcut under their own app ID through the real portal, across app and portal service restarts, and a host process without an app ID is refused (V-GLOBAL-SHORTCUTS, #776).
The GTK shell now carries GNOME Shell 51's automount/autorun components (`media-handling` consumer, passphrase prompt, in-process hotplug sniffer; unit-tested with fake volumes).
Corral VM on the published Marlin image (2026-10-30): shipped build leaves a hotplugged volume unmounted (no consumer, no org.gnome.SessionManager in that build);
the Background portal honours PermissionStore yes/no;
GlobalShortcuts CreateSession/BindShortcuts/ListShortcuts work through GNOME Settings' provider;
the shipped (2026-10-15) build missed the chord's Activated, while this candidate sideloaded on the same image delivers Activated and Deactivated to a sandboxed client through xdg-desktop-portal-gnome's GrabAccelerators path.
The candidate sideloaded on the published image (`bootc usroverlay`) mounts a hotplugged removable volume and posts the "connected" notification whose Open with Files action opens it, mounts silently under `autorun-never`, leaves the volume unmounted while an automount inhibitor is held, defers a lock-time plug to unlock without autorun, and re-asks a wrong LUKS2 passphrase in the same dialog;
Settings > Default Apps switching changes `xdg-mime` and the shell's open path follows it.
On the source-built Marlin image, hotplugged FAT-formatted emulated USB sticks mount and offer Open with Files, mount silently under `autorun-never`, stay unmounted with `automount` off, and wait for the unlock when plugged in while locked (V-REMOVABLE-MEDIA, emulated USB only).
GNOME Settings' per-app list was empty on the published image (libmalcontent without the malcontent package). The packaging change merged in tuna-os/tunaOS#6144 (first Marlin tags `tuna-20261101` and `gnome-20261106`), and `packaging/marlin/Containerfile` installs `malcontent` in both branches for the source-built preview image; V-SETTINGS-APPS installs the visible `org.tuna.VmApps` Flatpak app on the source-built Marlin image, opens `gnome-control-center applications`, verifies native and Flatpak apps are listed without empty/error placeholders, opens its Permissions page without `App is not sandboxed`, and toggles, verifies against `org.freedesktop.impl.portal.PermissionStore`, and restores both `Run in Background` and `Notifications` ([vm-proofs.md](../testing/vm-proofs.md); no sound/microphone/location).
Main run 52562236774 (commit dd6479521; the run as a whole failed on V-CLOUDDRIVE-MOUNT and V-CAPTURE-SCREENCAST) passed V-SETTINGS-APPS, with both switches toggled and restored against PermissionStore and no cleanup failure. That was the source-built Marlin image, so it does not meet the published-image check that tuna-os/tunaos#6122 waits for.
V-SETTINGS-APPS has since gained a negative control: RequestBackground from inside the app's Flatpak sandbox must be refused with its `background` entry at `no` and granted at `yes`. It ran in main runs, including 52769660712, and failed with `TypeError: Tuple mismatches value's number of elements (sbsas)` in the test's own restore helper, before `RequestBackground` was called. The helper's `SetPermission` signature is now `(sbssas)`.
With that fix the negative control passed: `marlin-vm-integration` and its `App-integration boot` step succeeded in main push run 52950808288 (commit c363e127e, job 163962252624), and `scripts/tuna-vm-lane` exits non-zero when any gate, V-SETTINGS-APPS included, fails. That was the source-built Marlin image, not a published image, so it does not meet the published-image check that tuna-os/tunaos#6122 waits for.
V-SETTINGS-APPS now also turns both switches off with real clicks, closes GNOME Settings, restarts `xdg-permission-store` and reopens the app's page: both switches must still be off, PermissionStore must hold `no` for both, and Settings and the store must be new processes. This covers a restart of Settings and the permission store, not a reboot or a new login.
The restart persistence check passed in main push run 53121958921 (commit 88cdca10d, which contains 30f6b30e3): the `marlin-vm-integration` job (164519763652) and its `App-integration boot` step succeeded. That was the source-built Marlin image, not a published one.
The published-image check is still unmeasured. The nightly's report-only `App-integration boot on the published image` step runs the scripts of the release the image ships; in nightly run 53121924454 (2027-01-01) it was skipped because the shipped release's harness has no published app-integration boot. It can run once `ghcr.io/tuna-os/marlin:tuna` ships tuna-desktop 1.0.0beta.5 (tag v1.0.0-beta.5 has V-SETTINGS-APPS with the restart part). Its verdict is report-only, so read it from the step's results and not from the run's colour.
V-SETTINGS-APPS now also covers Camera: it seeds the `devices`/`camera` entry, turns the Camera switch off and on with real clicks, and requires `Camera.AccessCamera` from inside the app's sandbox to be refused at `no` and granted at `yes`. The camera part passed on the source-built Marlin image in CI run 53197074929 (commit cad13f940, artifact `marlin-vm-integration`, `app-integration/settings-apps.json`): the Camera switch toggled and restored against PermissionStore, and `Camera.AccessCamera` was refused at `no` and granted at `yes`. Main push run 53140900605 had been cancelled.
V-SETTINGS-APPS then covers Microphone: it seeds the `devices`/`microphone` entry and turns the Microphone switch off and on with real clicks, checking PermissionStore each time. The row is GNOME Settings 51.0's: shown when the entry exists and `disable-microphone` is off, per [cc-applications-panel.c](https://gitlab.gnome.org/GNOME/gnome-control-center/-/blob/51.0/panels/applications/cc-applications-panel.c) and [cc-applications-panel.blp](https://gitlab.gnome.org/GNOME/gnome-control-center/-/blob/51.0/panels/applications/cc-applications-panel.blp) (51.0 has a Blueprint file, not a `.ui`). Enforcement is unmeasured: [xdg-desktop-portal 1.19.0 neutralized the Device portal](https://github.com/flatpak/xdg-desktop-portal/blob/1.22.2/NEWS.md), and the 1.22.2 source never reads the `microphone` entry, so no portal call from the sandbox is answered from it. The microphone part passed in the same run 53197074929: the Microphone switch toggled and restored against PermissionStore (enforcement stays unmeasured, as above).
V-SETTINGS-APPS now also asks for Notifications enforcement: with the `notifications`/`notification` entry at `no`, `Notification.AddNotification` called from inside the app's sandbox (`tuna-vm-shortcuts-client --notify`) must leave the shell's `Notifications` frame free of that notification across a hold of at least 8 s with at least 3 readable trees; at `yes` the notification must appear there. `RemoveNotification` (`--unnotify`) and the restore of the original entries run in `finally`. Main run 53289493928 (commit d7de393, job 165055109799, artifact `marlin-vm-integration`, `app-integration/app-integration/settings-apps.json`; the job failed in its `App-integration boot` step on gates outside this row) passed V-SETTINGS-APPS, both halves. With `notifications` at `no`, `AddNotification` from the app's sandbox was refused with `org.freedesktop.portal.Error.NotAllowed: Showing notifications is not allowed` and the shell's `Notifications` frame stayed free of it across 10 readable trees. With `notifications` at `yes` the call succeeded and the notification appeared in that frame (`settings-apps-notification.png`). The refusal comes from xdg-desktop-portal, which reads the store before the shell is reached, so the shell itself does not read the permission store and no enforcement is missing. That was the source-built Marlin image, not a published one.
The shell also owns `org.gtk.MountOperationHandler` (`mount_handler.rs`: AskPassword, AskQuestion, ShowProcesses, Close, re-ask and update in the same dialog, a replaced or closed call answered unhandled as GNOME does).
ShowProcesses names the apps holding the volume, found from GLib's launch record or the process's systemd app unit; GNOME matches the pid of an app's windows instead, so a helper process is listed here under its app and not there.
In the nested session a D-Bus client drives all four methods through the real dialogs (G-MOUNT-HANDLER, MOUNT-PROCESSES);
that client used the wrong interface name (`org.gtk.…`), so until this was corrected to GTK's `org.Gtk.MountOperationHandler` the shell refused every real GTK caller.
V-MOUNT-HANDLER drives it on the source-built Marlin image with a real GTK 4 client and gvfs: unmounting a busy emulated USB stick must open the shell's own dialog naming the app that holds it, Cancel must leave the stick mounted, and closing that app must finish the unmount and end the dialog unanswered once the client exits.
gvfs finds the busy processes with `lsof`, and without it the dialog names no app and the gate fails. tuna-os/tunaOS#6158 has since added `lsof` to the image package lists, and `packaging/marlin/Containerfile` also installs it, so the gate does not depend on the base image.
V-ENCRYPTED-MEDIA hotplugs an emulated USB stick holding a LUKS2 volume with FAT inside on the source-built Marlin image and answers the shell's passphrase dialog with real input: a wrong passphrase must leave it locked and be asked again in the same dialog, the right one must unlock and mount it, and Cancel must leave it locked.
Main run 51656705652 (commit 5a7e6bb1, source-built Marlin image; the run as a whole failed) passed V-REMOVABLE-MEDIA and failed the other two media gates.
V-MOUNT-HANDLER failed twice over: the image had no `lsof`, so the dialog named no app, and the click on Cancel landed above the button, so the app's unmount call never ended. The release half was not reached, and `gvfs-udisks2-volume-monitor` crashed (SIGSEGV) while the case was being cleaned up.
V-ENCRYPTED-MEDIA opened the passphrase dialog with the stick locked, but the clicks on Unlock and on Cancel landed above the buttons: the dialog did not ask again and was still open after Cancel.
The clicks missed because GTK's AT-SPI extents leave out every ancestor's CSS padding. The mount dialogs now space their card with margins, and MOUNT-BUTTON-EXTENTS checks on real GTK that each button's accessible extents lie on the drawn button. Both gates passed in the `marlin-vm-integration` job of main run 51697866030 (commit caea43ee).
V-DEFAULT-HANDLERS installs two proof-only desktop apps for `image/jpeg` and `image/png` for the session user and sets the first as default. It opens GNOME Settings 51.0's Default Apps page (a page of the `applications` panel, [cc-default-apps-page.blp](https://github.com/GNOME/gnome-control-center/blob/6ae712c0454f2586f00821c3486150c1e8feb3e7/panels/applications/cc-default-apps-page.blp)) by clicking its row, switches the Photos row to the second app with a real click and real keys, and requires `xdg-mime query default` and `mimeapps.list` to name it for both types (the row also sets every `image/*` type the app supports, per [cc-default-apps-row.c](https://github.com/GNOME/gnome-control-center/blob/6ae712c0454f2586f00821c3486150c1e8feb3e7/panels/applications/cc-default-apps-row.c)). `gio open` of a fixture PNG must start that app once, a newly opened Settings must still show it on the row, and, as a negative control, setting the first back outside Settings must start the first app again. The proof apps and `mimeapps.list` are put back in `finally`. It is unit-tested against a simulated Settings and guest, and it passed in a VM: main run 53289493928 (commit d7de393, job 165055109799, artifact `marlin-vm-integration`, `app-integration/app-integration/default-handlers.json`, `default-handlers.png`, `default-handlers-restarted.png`; source-built Marlin image, the job failing in its `App-integration boot` step on gates outside this row). `xdg-mime` and `mimeapps.list` moved from handler A to B for both types, `gio open` of the fixture PNG started B once, a new Settings still showed B, setting A back outside Settings started A again, and cleanup left no proof app and restored the original (no `mimeapps.list`, so `mimeapps_restored` is false). Its first CI run (ci.yml run 53229702415) failed with the screenshot showing the Photos row on "Tuna VM handler A" while the gate did not see it: AdwComboRow draws its current app in a list item, which `default_apps_row_shows` skipped. It now reads labels in list items too, except while an item of the open list has focus, and a failure records the Settings AT-SPI tree (`failure_tree`) so the next run has a capture. The earlier manual Corral check of switching Photos to Firefox (comment on #361, 2026-10-30) is the only prior evidence. It covers source-built Marlin only: no published image, no Web/Mail/other rows and no `x-scheme-handler` links.
Runa Tuna runs the same files under dialogs of its own; `runa/prompts` drives the handler in a session.
Remaining: the published-image check, persistence across a reboot or a new login, runtime enforcement beyond the background, camera and notification portal answers, native-app controls and the other Apps controls (sound/location), microphone enforcement, a sandboxed caller of the mount handler, the candidate in a published image, and physical USB/optical media ([#361](https://github.com/tuna-os/tuna-desktop/issues/361))
In a headless Runa session: a drive that is plugged in is mounted and announced, and an encrypted one asks for its passphrase again after a wrong one (S-RUNA-NOTICES, `runa/notices`).
