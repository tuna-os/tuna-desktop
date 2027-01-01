# P-SY-14

**Behavior:** Thunderbolt device authorisation notifications

**Status:** pass (nested)

**Owner:** —

**Tests:**

- proof:G-THUNDERBOLT-UNAUTHORIZED
- proof:G-THUNDERBOLT-ENROLL
- proof:G-THUNDERBOLT-LOCKED
- runa:bolt_absent_does_nothing
- runa:auto_policy_enrols_when_the_user_may
- runa:unauthorized_device_while_locked_notifies_without_enrolling
- runa:failed_enrolment_stops_auto_enrolment_until_restart
- proof:S-RUNA-PROGRAMS

**Evidence:**

Implemented in #1058 (`crates/shell-common/src/thunderbolt.rs`) following thunderbolt.js.
Emulated-device evidence (ADR 0008): `scripts/tuna-thunderbolt-proof` runs the distribution's unmodified boltd over a umockdev Thunderbolt domain at security level `user` (`scripts/lib/tuna-bolt-testbed.py`), with python-dbusmock's polkitd on a private system bus, and hot-plugs devices into the nested session.
Unlocked without the `org.freedesktop.bolt.enroll` permission, the "Unauthorized Thunderbolt device" banner shows and nothing is enrolled;
with it, the shell's `EnrollDevice` reaches boltd, which writes the device's sysfs `authorized` and reports it authorized and stored with policy `auto`, and no notice is posted;
locked, "Unknown Thunderbolt device" is posted and nothing is enrolled.
As in GNOME, the notice has no Authorize button: the shell enrols silently when polkit already allows it.
No physical Thunderbolt hardware was involved, and polkitd is a mock.
([#1208](https://github.com/tuna-os/tuna-desktop/issues/1208))
In a headless Runa session: a stand-in's Thunderbolt device is announced (S-RUNA-PROGRAMS, `runa/programs`).
