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
- cargo:a_time_zone_change_redraws_the_clock_at_once
- cargo:the_zone_is_the_one_localtime_names_now

**Evidence:**

Week numbers and first weekday update the calendar live;
timedate1 time-zone round trip and rejection, NTP, manual time (SetNTP/SetTime as the Settings panel does them, restored), the GNOME 51 polkit rule for the desktop user (admin allowed, non-admin refused), missing-NTP-provider behaviour and the panel clock following zone and clock changes are gated in the Marlin VM lane ([datetime-proof.md](../datetime-proof.md));
on the published image (Corral, marlin@sha256:ae6363c1, 2026-10-30) every gate but the clock following a zone change passed, the Settings panel changed zone and manual time with real input and the zone survived a reboot.
The `marlin-vm-autotz` leg runs the standalone native automatic-timezone consumer against this run's image with the GeoClue fixture and requires its complete qualification (V-AUTOTZ, [datetime-proof.md](../datetime-proof.md)).
Remaining: the shell's polkit agent cannot authenticate with polkit 128's non-setuid helper, so a non-admin cannot unlock the panel ([#884](https://github.com/tuna-os/tuna-desktop/issues/884));
GeoClue automatic time zone awaits actual current-build service/UI qualification by the standalone official-static-source observer (the historical VM had no supplied usable source; this is not a GPS requirement);
RTC hardware accuracy and hardware evidence are unmeasured ([#359](https://github.com/tuna-os/tuna-desktop/issues/359))
