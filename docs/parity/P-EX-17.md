# P-EX-17

**Behavior:** Extension API `read-system-status` (Tuna extension beyond GNOME 51; GNOME Shell extensions read these files themselves): an extension subscribes to `restart-pending` and `uptime` and is sent each value once and again as it changes

**Status:** partial

**Owner:** Not yet: `bootc status` on an image-based system. Owner: extension ports

**Tests:**

- proof:G-SYSTEM-STATUS
- proof:G-EXT-POWER-STATUS
- cargo:each_restart_marker_is_detected_with_its_mtime
- cargo:a_staged_bootc_deployment_is_detected_without_inventing_since
- cargo:nothing_staged_or_a_failing_bootc_is_not_pending
- cargo:restart_is_sent_on_subscribe_and_on_change_and_uptime_hourly
- cargo:subscribing_needs_read_system_status
- cargo:unknown_topics_are_denied_so_extensions_can_probe
- cargo:a_restart_marker_reaches_a_subscribed_extension_with_since
- proof:S-RUNA-MARKS

**Evidence:**

Ohio ships Power Status (tuna-os/ohio `extensions/`) and runs its unit tests; the proofs here run it at a pinned commit.
The host that owns the extensions detects and polls (`crates/extension/src/system_status.rs`), in the shell and in the standalone broker alike;
in the nested proof a fixture `reboot-required` marker appears and the sample extension receives `restart-pending` with the marker's time as `since`, then the all-clear when it goes, and nothing once the capability is revoked.
Power Status shows a restart icon toned from these topics, checked in pixels.
`bootc status` is tested with a stand-in program only, not on an image-based system.
[docs/extensions.md](../extensions.md#system-status), [security-model.md](../security-model.md#system-status-topics)
In a headless Runa session: an extension with the permission hears of a restart that is due and since when, and one without it hears nothing (S-RUNA-MARKS, `runa/marks`).
