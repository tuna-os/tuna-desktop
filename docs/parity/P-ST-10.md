# P-ST-10

**Behavior:** Service-backed Settings panels (network, Bluetooth, online accounts, printers, sharing, users, region, updates) on the shipped image

**Status:** partial

**Owner:** Physical-hardware proof (the modem) is post-v1 on [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049)

**Tests:**

- proof:G-QS-PRINTERS
- proof:G-QS-PRINTERS-ABSENT
- cargo:client_lists_printers_over_http
- cargo:client_lists_jobs
- runa:tile_subtitle_names_queue_printer_or_absence
- runa:row_label_names_printer_status_and_jobs
- proof:G-QS-WWAN
- proof:G-QS-WWAN-ABSENT
- proof:G-QS-LOCATION
- proof:G-QS-LOCATION-ABSENT
- cargo:a_question_that_cannot_be_shown_is_denied_and_not_saved
- cargo:a_stale_request_number_is_ignored
- proof:V-SETTINGS-REGION
- proof:V-SETTINGS-NETWORK
- proof:V-SETTINGS-USERS
- proof:V-SETTINGS-PRINTER-ADD
- proof:V-SETTINGS-UPDATES
- proof:V-SETTINGS-SHARING
- proof:V-SETTINGS-ONLINE-ACCOUNTS
- proof:V-RUNA-LOCATION
- proof:V-SETTINGS-BLUETOOTH

**Evidence:**

Printers: the quick-settings Printers tile and menu list the live CUPS queue over IPP, and a row or Print Settings opens GNOME Settings' printers panel, which manages them;
with no print server the tile and menu say No Print Service (`crates/shell-common/src/printers.rs`, `crates/ipp`, nested proof against a CUPS stub).
Mobile broadband and location services run against live service shapes in the nested proof: the Mobile Network menu reads modems through NetworkManager `Udi` and ModemManager `Modem3gpp` (operator, signal, APN) and its tile flips `WwanEnabled`;
the shell's GeoClue2 agent registers, `InUse` drives the panel indicator, and `AuthorizeApp` answers from the permission store under the Settings-owned switch and `max-accuracy-level` ceiling with first-use consent;
without ModemManager or GeoClue the tile and indicator hide and grants stay gated (`crates/shell-common/src/wwan.rs`, `crates/shell-agents/src/location.rs`; the consent dialog is `crates/shell-common/src/location.rs`).
Network panel on the source-built Marlin image: `V-SETTINGS-NETWORK` switches the wired connection from stock Settings with the shell's Wired tile following. It passed report-only in the `marlin-vm` job of runs [51614584111](https://github.com/tuna-os/tuna-desktop/actions/runs/51614584111) (main, 2026-12-24) and [51614747092](https://github.com/tuna-os/tuna-desktop/actions/runs/51614747092). Promoted to gating on 2026-12-28 on those two passes: the `marlin-vm` leg now fails when the gate does.
Users panel on the same image: `V-SETTINGS-USERS` passed report-only in the `marlin-vm` job of ci run [51649809034](https://github.com/tuna-os/tuna-desktop/actions/runs/51649809034); a Full Name changed in stock Settings reached AccountsService and the shell's Log Out dialog, and the original name was restored. Promoted to gating on that pass: the `marlin-vm` leg now fails when the gate does.
The `marlin-vm` job of ci run [52530605926](https://github.com/tuna-os/tuna-desktop/actions/runs/52530605926) (main at `46522b652`) passed report-only gates `V-SETTINGS-PRINTER-ADD`, `V-SETTINGS-SHARING` and `V-SETTINGS-UPDATES`, and failed `V-SETTINGS-ONLINE-ACCOUNTS` and `V-SETTINGS-BLUETOOTH`; none of the five was gating then.
The push run of ci.yml on main for `dd6479521`, run [52562236774](https://github.com/tuna-os/tuna-desktop/actions/runs/52562236774) (2026-12-29), passed all five: `V-SETTINGS-PRINTER-ADD`, `V-SETTINGS-UPDATES`, `V-SETTINGS-SHARING`, `V-SETTINGS-ONLINE-ACCOUNTS` and `V-SETTINGS-BLUETOOTH`. The run and its `marlin-vm` job failed for other reasons.
Promoted to gating on that run: `V-SETTINGS-PRINTER-ADD`, `V-SETTINGS-UPDATES`, `V-SETTINGS-SHARING` and `V-SETTINGS-ONLINE-ACCOUNTS`; the `marlin-vm` leg now fails when one does. `V-SETTINGS-BLUETOOTH` stayed report-only then.
Sharing, Updates and Online Accounts are app-owned dispositions: their gates change no setting.
Bluetooth panel on the source-built image: the ci run [52674836701](https://github.com/tuna-os/tuna-desktop/actions/runs/52674836701) (dispatched on main at `14f33e91f`) passed `V-SETTINGS-BLUETOOTH`: "on an emulated adapter (hci_vhci), stock Settings' Bluetooth switch powered it off and on: BlueZ's Adapter1 Powered, the rfkill soft block and the shell's Bluetooth tile followed each time". Promoted to gating on that pass: the `marlin-vm` leg now fails when the gate does.
The adapter is emulated: physical radio hardware, pairing and hot-plug of a physical adapter are not covered.
Sharing disposition: GNOME Settings 51.2.1 hides its Sharing panel (file and media sharing) unless the `org.gnome.desktop.file-sharing` schema or the `rygel` program is present.
On the source-built image the probe of ci run [51614747092](https://github.com/tuna-os/tuna-desktop/actions/runs/51614747092) lists no such schema and no Sharing row, so `gnome-control-center sharing` stayed on the last panel, Online Accounts. There is no panel to qualify on this image, and no other argument reaches it. Gate `V-SETTINGS-SHARING` asserts that disposition on the installed image and passed in ci run [52530605926](https://github.com/tuna-os/tuna-desktop/actions/runs/52530605926).
Remote desktop is a page of the System panel (`system remote-desktop`), not recorded or qualified yet.
Bluetooth, as recorded by the same probe run: with no adapter, Settings shows No Bluetooth Found ("Plug in a dongle to use Bluetooth") and an Enable switch. The shell consumes BlueZ (the quick-settings Bluetooth tile and menu, present only with an adapter; `crates/shell-gtk/src/services.rs`, `bt_menu.rs`). The earlier form of report-only gate `V-SETTINGS-BLUETOOTH` asserted only that no-adapter state. It failed in ci run [52530605926](https://github.com/tuna-os/tuna-desktop/actions/runs/52530605926) with `Settings showed 'Settings', not 'Bluetooth'` and passed in ci run [52562236774](https://github.com/tuna-os/tuna-desktop/actions/runs/52562236774); that pass does not qualify the panel. The gate now gives the VM an **emulated adapter** (`hci_vhci` with `packaging/marlin/vm-lane/tuna-vm-bt-emulator`, as Mobile Network's evidence is emulated, and `mac80211_hwsim` as a second rfkill switch so that Bluetooth off is not Airplane Mode), switches it off and on from stock Settings, and asserts BlueZ `Powered`, rfkill and the shell's tile. Its passing run is cited above.
Online accounts, same run: Settings lists the providers to connect under an "Offline — unable to connect accounts" banner, with no account configured. Adding one is GNOME Online Accounts' own flow and needs a provider account and a connection; the shell has no `org.gnome.OnlineAccounts` client of its own. It is app-owned, and no installed-image change has been exercised. Gate `V-SETTINGS-ONLINE-ACCOUNTS` asserts that app-owned disposition on the installed image. It failed in ci run [52530605926](https://github.com/tuna-os/tuna-desktop/actions/runs/52530605926) for the same window-name reason as the Bluetooth gate. It now tells the panel by its content, and it passed in ci run [52562236774](https://github.com/tuna-os/tuna-desktop/actions/runs/52562236774).
Updates, same run: the System panel shows no Software Updates row, and neither PackageKit nor `org.gnome.Software` is owned or activatable, so Settings offers nothing to change on this image. The shell's consumer is the power dialog's offline-update checkbox, which reads `org.gnome.Software` (`crates/shell-gtk/src/power.rs`) and is not exercised here. Gate `V-SETTINGS-UPDATES` asserts that disposition on the installed image and passed in ci run [52530605926](https://github.com/tuna-os/tuna-desktop/actions/runs/52530605926).
The Formats chooser and the printers panel were recorded in ci run [51728625142](https://github.com/tuna-os/tuna-desktop/actions/runs/51728625142) (leg `marlin-vm-autotz`), and the two gates below are written from those names and from the dumps of the runs cited here. Both gates are gating.
Region: `V-SETTINGS-REGION` picks Germany (German) in the Formats chooser, asserts `org.gnome.system.locale region`, records locale1, AccountsService and the page, and restores the original. It is app-owned: the page applies the format after the next login and the repo's crates do not read the key, so no live shell reaction is claimed.
It passed in ci run [51782420732](https://github.com/tuna-os/tuna-desktop/actions/runs/51782420732) and failed in run [51782434998](https://github.com/tuna-os/tuna-desktop/actions/runs/51782434998) on the same commit.
The failure came before the first click: the first read of Settings' accessibility tree after it started found no unique application root, most likely because Settings was not yet on the accessibility bus (the number of roots was not recorded).
The gate now retries that read. With the retry in place it passed in main ci runs [51846680659](https://github.com/tuna-os/tuna-desktop/actions/runs/51846680659), [51859607353](https://github.com/tuna-os/tuna-desktop/actions/runs/51859607353), [51888758936](https://github.com/tuna-os/tuna-desktop/actions/runs/51888758936), [51898602068](https://github.com/tuna-os/tuna-desktop/actions/runs/51898602068), [51909605761](https://github.com/tuna-os/tuna-desktop/actions/runs/51909605761), [51919576076](https://github.com/tuna-os/tuna-desktop/actions/runs/51919576076) and [51920681093](https://github.com/tuna-os/tuna-desktop/actions/runs/51920681093). These runs carry the retry, but their summaries do not show whether it ever fired. Promoted to gating on 2026-12-28 on those seven passes: the `marlin-vm` leg now fails when the gate does.
The image installs `cups` with `cups.socket` enabled. The recorded printers panel showed No Printers, a "Some settings are locked" banner with an Unlock… button, and an Add Printer… button that was not sensitive.
Printer add: `V-SETTINGS-PRINTER-ADD` failed in ci runs 51782420732 and 51782434998. The evidence of run [51782434998](https://github.com/tuna-os/tuna-desktop/actions/runs/51782434998) shows that it unlocked the panel and opened Add Printer, then reported no dialog: the dialog is its own `frame` called Add Printer, not a `dialog` node.
The gate now gives that dialog the address of a print server on the guest's loopback, adds its one queue through Settings and cups-pk-helper, checks CUPS and the shell's Printers tile, and removes the queue. In those same seven main ci runs it failed with `Settings never took the focus`. The evidence of run [51920681093](https://github.com/tuna-os/tuna-desktop/actions/runs/51920681093) shows the cause: the Add Printer dialog is a focused window of its own with app_id `gnome-control-center`, belonging to the `org.gnome.Settings` window, and the gate accepted only the latter. The gate now also accepts that dialog, and it passed report-only in ci run [52530605926](https://github.com/tuna-os/tuna-desktop/actions/runs/52530605926).
The physical modem proof belongs to [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049).
On the installed Marlin image: Runa asks before a sandboxed app gets the location from the real GeoClue, Deny refuses it and Allow gives it (V-RUNA-LOCATION, `runa/vm/drive`).
