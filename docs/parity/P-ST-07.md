# P-ST-07

**Behavior:** Date & Time: calendar preferences, automatic time and time zone on the shipped image

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-CAL-PREFS
- proof:G-DATETIME-NTP
- proof:G-DATETIME-TZ
- proof:G-DATETIME-TZ-REJECT
- proof:G-DATETIME-RTC
- proof:G-DATETIME-CLOCK
- proof:G-DATETIME-CLOCK-TZ
- proof:G-DATETIME-MANUAL
- proof:G-DATETIME-CLOCK-SET
- proof:G-DATETIME-POLKIT
- proof:G-DATETIME-NTP-ABSENT
- proof:V-AUTOTZ
- proof:V-DATETIME-PERSIST
- cargo:a_time_zone_change_redraws_the_clock_at_once
- cargo:the_zone_is_the_one_localtime_names_now
- cargo:socket_comes_first_and_speaks_polkits_wire_protocol
- cargo:wrong_password_over_the_socket_is_denied

**Evidence:**

Week numbers and first weekday update the calendar live;
timedate1 time-zone round trip and rejection, NTP, manual time (SetNTP/SetTime as the Settings panel does them, restored), the GNOME 51 polkit rule for the desktop user (admin allowed, non-admin refused), missing-NTP-provider behaviour and the panel clock following zone and clock changes are gated in the Marlin VM lane ([datetime-proof.md](../datetime-proof.md));
on the published image (Corral, marlin@sha256:ae6363c1, 2026-10-30) every gate but the clock following a zone change passed, the Settings panel changed zone and manual time with real input and the zone survived a reboot.
The `marlin-vm-autotz` leg runs the standalone native automatic-timezone consumer against this run's image with the GeoClue fixture and requires its complete qualification (V-AUTOTZ, [datetime-proof.md](../datetime-proof.md)):
the session's own gsd-datetime moves the zone, `/etc/localtime` and the panel clock from Auckland to New York, and the zone stays put while either automatic time zone or Location Services is off.
Its location is a static GeoClue source and its reverse geocoder a loopback stub, not GPS or the live provider.
The shell's polkit agent reaches polkit's non-setuid helper through `/run/polkit/agent-helper.socket` (`crates/shell-agents/src/polkit_helper.rs`);
on the same published image with that shell sideloaded, a non-admin unlocked the panel with an administrator's password after a wrong one was refused ([evidence](../marlin/2026-10-30-polkit-884/polkit-884-vm.txt)).
In the Marlin VM lane a zone set through timedate1 survives the real restart: timedate1, `/etc/localtime` and the next session's panel clock all keep it, with the RTC still in UTC (V-DATETIME-PERSIST, [vm-lifecycle.md](../vm-lifecycle.md)).
On the published image marlin@sha256:7078d673 (tuna-desktop 1.0.0beta.3-1, 2026-12-24) all ten G-DATETIME gates passed on the one boot that runs them, but the nightly run as a whole failed, on V-LOGOUT and V-LIFECYCLE ([datetime-proof.md](../datetime-proof.md#published-image-evidence-2026-12-24)).
Remaining on [#359](https://github.com/tuna-os/tuna-desktop/issues/359): a nightly on the next release that shows V-DATETIME-PERSIST and V-AUTOTZ on the published image. Both are wired from the first release that contains them (V-AUTOTZ report-only, [marlin-tuna-nightly.md](../marlin-tuna-nightly.md#automatic-time-zone-boot-report-only)); the `v1.0.0-beta.4` harness has neither and no published run of either has happened yet. No G-DATETIME gate failed there, but that harness predates G-DATETIME-MANUAL's timer check (#1286).
Remaining on [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049): RTC hardware accuracy is unmeasured; it is a physical-machine check ([runbook](../hardware-qualification.md#real-time-clock-optional)), which no VM lane can supply
