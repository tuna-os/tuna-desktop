# P-ST-10

**Behavior:** Service-backed Settings panels (network, Bluetooth, online accounts, printers, sharing, users, region, updates) on the shipped image

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-QS-PRINTERS
- proof:G-QS-PRINTERS-ABSENT
- cargo:client_lists_printers_over_http
- cargo:client_lists_jobs
- cargo:tile_subtitle_names_queue_printer_or_absence
- cargo:row_label_names_printer_status_and_jobs
- proof:G-QS-WWAN
- proof:G-QS-WWAN-ABSENT
- proof:G-QS-LOCATION
- proof:G-QS-LOCATION-ABSENT

**Evidence:**

Printers: the quick-settings Printers tile and menu list the live CUPS queue over IPP, and a row or Print Settings opens GNOME Settings' printers panel, which manages them;
with no print server the tile and menu say No Print Service (`crates/shell-gtk/src/printers.rs`, `crates/ipp`, nested proof against a CUPS stub).
Mobile broadband and location services run against live service shapes in the nested proof: the Mobile Network menu reads modems through NetworkManager `Udi` and ModemManager `Modem3gpp` (operator, signal, APN) and its tile flips `WwanEnabled`;
the shell's GeoClue2 agent registers, `InUse` drives the panel indicator, and `AuthorizeApp` answers from the permission store under the Settings-owned switch and `max-accuracy-level` ceiling with first-use consent;
without ModemManager or GeoClue the tile and indicator hide and grants stay gated (`crates/shell-gtk/src/wwan.rs`, `location.rs`).
Network panel on the source-built Marlin image, report-only: `V-SETTINGS-NETWORK` passed in ci run [51614747092](https://github.com/tuna-os/tuna-desktop/actions/runs/51614747092), switching the wired connection from stock Settings with the shell's Wired tile following. A report-only pass does not qualify the panel.
`V-SETTINGS-USERS` (report-only: a Full Name changed in stock Settings' Users panel reaches AccountsService and the shell's Log Out dialog) has no passing marlin-vm run yet.
The Network, Bluetooth, online accounts, sharing, users, region and updates panels on Marlin and printer discovery/add through cups-pk-helper remain unqualified ([#1206](https://github.com/tuna-os/tuna-desktop/issues/1206)).
The settings probe's `sharing` capture shows the Online Accounts panel, so Sharing was never opened and still needs a disposition.
CUPS is neither running nor activatable on the source-built image (it has `libcups` and `cups-pk-helper`, but no `cups` server), so the cups-pk-helper printer-add gate needs that resolved first.
The physical modem proof belongs to [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049).
