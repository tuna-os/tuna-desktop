# P-ST-06

**Behavior:** Remote desktop: GNOME Settings Desktop Sharing, Remote Control and remote login over RDP

**Status:** partial

**Owner:** —

**Tests:**

- cargo:only_the_installed_remote_desktop_daemon_may_create_sessions
- cargo:session_clipboard_and_keysyms_are_owned_bounded_and_revocable
- cargo:remote_desktop_daemon_identity_is_the_root_owned_installed_binary
- cargo:remote_desktop_daemons_need_their_sharing_enabled
- cargo:remote_access_lists_started_grants_and_stop_revokes_them_for_good
- cargo:linked_screencast_records_after_remote_start_and_serves_stream_start_stop
- cargo:a_plain_session_streams_after_start_and_ends_with_its_stream
- cargo:a_remote_grant_links_one_screencast_session_of_its_own_owner
- cargo:linked_monitor_streams_carry_the_eis_mapping_id_grd_requires
- cargo:an_empty_connector_records_the_primary_monitor_like_mutter
- cargo:pump_copies_exactly_and_stops_on_limit_revocation_idle_and_close
- cargo:a_delivered_eis_client_is_disconnected_when_its_grant_is_revoked
- proof:R-REMOTE-PORTAL
- proof:R-EIS-REVOKE
- proof:R-GRD-ENABLE
- proof:R-REMOTE-INDICATOR

**Evidence:**

Authenticated portal keyboard and pointer input work through the genuine GNOME 51 RemoteDesktop portal, including libei delivery, FD revocation and lock revocation (R-REMOTE-PORTAL, `docs/remote-desktop.md`; remote-security job, CI run 38878636595), and a delivered libei client hears the compositor disconnect it once the grant is revoked (R-EIS-REVOKE, ADR 0011 L7);
gnome-settings-daemon's sharing plugin runs in the installed session (V-GSD-PLUGINS, [plugin table](../settings-map.md#gnome-settings-daemon-plugins)).
The installed gnome-remote-desktop daemon is admitted by executable identity plus grd bus name, and only while its Desktop Sharing GSettings `enable` is on (Tuna hardening, #1162 F1; the remote-login Handover daemon is never admitted);
a started session shows GNOME 51's "Stop Screen Sharing" panel button, which revokes it for good (#1162 F2).
The remote-security job runs the genuine grd 51 Desktop Sharing daemon with a real FreeRDP client: refused while the user's switch is off, streaming once it is on, dropped when it is switched off, the panel button shown for its remote control session (R-GRD-ENABLE, R-REMOTE-INDICATOR);
NotifyKeyboardKeysym, mutter's session clipboard, RecordMonitor "", the stream `mapping-id`, Record* after Start and ScreenCast `Stream.Start`/`Stream.Stop` follow mutter 51 ([remote-desktop.md](../remote-desktop.md#gnome-remote-desktop-settings--system--remote-desktop)).
Corral VM 2026-10-30 (marlin@sha256:ae6363c1…, grd 51.0 and the candidate compositor and shell sideloaded, real FreeRDP 3 client; [evidence](../marlin/2026-10-30-rdp/manifest.json)): the client shows the desktop frame;
view-only refuses its input (also when control is switched off mid-session);
Remote Control drives Settings by pointer and keyboard;
clipboard text crosses both ways;
disconnect/reconnect, lock (disconnects and refuses until unlock, as GNOME's remote-access inhibit does), Desktop Sharing off in Settings and grd restart all end the session cleanly and reconnect afterwards.
The published image ships no gnome-remote-desktop, so Settings has no Remote Desktop row there;
RecordVirtual (extend mode and remote login), cursor metadata, touch, smartcard/Kerberos and physical hardware remain ([#358](https://github.com/tuna-os/tuna-desktop/issues/358))
