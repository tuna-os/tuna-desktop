# P-SY-14

**Behavior:** Thunderbolt device authorisation notifications

**Status:** partial

**Owner:** —

**Tests:**

- cargo:bolt_absent_does_nothing
- cargo:auto_policy_enrols_when_the_user_may
- cargo:unauthorized_device_while_locked_notifies_without_enrolling
- cargo:failed_enrolment_stops_auto_enrolment_until_restart

**Evidence:**

Implemented in #1058 (`crates/shell-gtk/src/thunderbolt.rs`) following thunderbolt.js.
No boltd or Thunderbolt hardware was involved;
ADR 0008 allows labelled emulated-device evidence.
([#1208](https://github.com/tuna-os/tuna-desktop/issues/1208))
