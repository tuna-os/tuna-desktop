# P-ST-12

**Behavior:** Captive-portal login window for hotspot networks

**Status:** pass

**Owner:** —

**Tests:**

- runa:portal_state_opens_the_helper_for_the_primary_connection
- runa:full_connectivity_closes_an_open_helper
- runa:done_with_retry_rechecks_connectivity
- proof:V-CAPTIVE-PORTAL
- proof:S-RUNA-NOTICES

**Evidence:**

Implemented in #1054 (`crates/shell-common/src/captive_portal.rs`) following network.js `CaptivePortalHandler`.
Offers sign-in as a notification as GNOME does;
needs the gnome-shell portal helper, which the marlin image build now asserts (executable, owned by gnome-shell, D-Bus service file present, no missing libraries).
Emulated captive-portal gate `V-CAPTIVE-PORTAL` in `scripts/lib/vm_shell_gates.py` points NetworkManager at a local redirecting HTTP server, asserts `PORTAL`, clicks `"Sign in to Network"`, verifies `org.gnome.Shell.PortalHelper` opens and loads the redirected page, and verifies `FULL` closes it.
The installed Marlin image passed the check in ci.yml run [50901677011](https://github.com/tuna-os/tuna-desktop/actions/runs/50901677011) (main `604ef10ed`): NetworkManager reached PORTAL, the sign-in banner showed, activating it opened the helper window, the redirected page loaded, and the window closed on FULL.
The portal is emulated by a local HTTP server in the VM;
no physical hotspot was tested.
([#1042](https://github.com/tuna-os/tuna-desktop/issues/1042))
In a headless Runa session: a network with a login page is announced and a click opens the page (S-RUNA-NOTICES, `runa/notices`).
