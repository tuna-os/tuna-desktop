# P-EX-13

**Behavior:** Extension OS sandbox (Tuna addition beyond GNOME 51; GNOME Shell extensions run unconfined): an extension's manifest `[sandbox]` table (`fs-read`, `fs-write`, `net-connect`, `dbus-talk`) is enforced by Landlock in the launcher before exec, and `dbus-talk` by an `xdg-dbus-proxy` on both buses; without `fs-read` it cannot open files in `$HOME`, without `net-connect` it cannot connect to a loopback TCP port

**Status:** partial

**Owner:** Sandbox is opt-in per manifest (`[sandbox]`); extensions without the table run unconfined. Four in-tree manifests are ported (Power Status, Syncthing, Valent and BudsLink); Tailscale, Command Menu and Agent Quota stay unconfined for the reasons in [extensions](../extensions.md#in-tree-extensions). Unix sockets, including the session bus, are filtered only for a manifest that declares `dbus-talk`, and the real bus socket is closed only from Landlock ABI 9. Power Status, Valent and BudsLink declare it, each for the services it calls. Syncthing does not: `systemctl --user` needs the user manager's socket, which `dbus-talk` closes, and `dbus-talk` refuses `org.freedesktop.systemd1` because it can start unconfined programs. Each extension is also moved into a limited `app-tuna-ext-*.scope` (512 MiB without swap, 256 tasks, one CPU) best effort in `session.slice` (`app_scope::place_extension`). The remaining limits are listed in [Containment gaps to close first](../design/extensions-marketplace.md#containment-gaps-to-close-first). The Extensions window lists the declared needs and sandbox status; the no-shell fallback marks status unknown.

**Tests:**

- cargo:home_is_unreadable_without_fs_read_and_readable_with_it
- cargo:loopback_connect_needs_net_connect
- cargo:a_wrapper_needs_fs_read_for_what_it_execs
- cargo:an_extension_without_a_sandbox_table_is_not_confined
- cargo:sandbox_needs_parse_and_validate
- cargo:ported_in_tree_manifests_declare_their_needs
- cargo:power_status_reports_a_staged_update_under_its_sandbox
- cargo:syncthing_reaches_only_its_declared_port_under_its_sandbox
- cargo:extension_scopes_are_named_and_escaped_like_app_scopes
- cargo:the_extension_scope_carries_its_limit_properties
- cargo:a_memory_hog_is_killed_by_its_scope_and_counts_as_one_failure
- cargo:headless_host_renders_updates_and_stays_bounded_under_a_hostile_sequence
- cargo:fallback_list_includes_sandbox_needs_and_null_when_absent
- cargo:sandbox_rows_show_status_and_only_declared_needs
- cargo:dbus_talk_reaches_only_declared_names
- cargo:the_real_bus_socket_is_unreachable_under_dbus_talk
- cargo:the_proxy_ends_with_its_extension
- cargo:unix_sockets_are_closed_only_for_dbus_talk
- proof:D-EXTENSION-MEMORY
- proof:G-EXTENSIONS
- proof:G-VALENT-QS
- proof:G-EXT-BUDSLINK
- proof:G-EXT-POWER-STATUS
- proof:S-RUNA-EXTENSIONS

**Evidence:**

`crates/extension/src/sandbox.rs` applies the ruleset in `pre_exec` on the direct-spawn path;
kernels without the needed Landlock ABI run the extension unsandboxed and `Launched.sandbox` reports it (logged in the fault log's `Conn.sandbox`).
The shell's `List` response and the no-shell fallback include manifest needs and sandbox status;
the G-EXTENSIONS fixture asserts the JSON needs.
G-VALENT-QS, G-EXT-BUDSLINK and G-EXT-POWER-STATUS run the three ports that declare `dbus-talk` behind its filter.
D-EXTENSION-MEMORY (`scripts/tuna-extension-memory-proof`, in `drm-smoke`) runs the broker under a real systemd user manager:
an extension that takes 1 GiB is killed at its scope's memory limit and counted as one failure.
In a headless Runa session: Valent runs with the status "filesystem confined, network denied" and still reaches its stand-in service (S-RUNA-EXTENSIONS, `runa/extensions`). That is the status the shell reports, not an attempt to get out.
