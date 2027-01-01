# P-OV-06

**Behavior:** Escape returns to the previously focused window

**Status:** pass (nested)

**Owner:** —

**Tests:**

- cargo:overview_parks_keyboard_focus_and_restores_on_dismiss
- journey:J-OV-ESC
- proof:D-OVERVIEW-EXIT
- proof:V-OVERVIEW-FOCUS
- proof:V-RUNA-OVERVIEW

**Evidence:**

Native virtual Escape and Tuna Desktop Escape restore Beta at its original rectangle;
paired frame 20-overview-dismiss-focus is 0.4% off, with both state records committed;
see `docs/gnome-parity.md`;
on the installed Marlin image V-OVERVIEW-FOCUS restores focus for two windows with a real Escape key (`scripts/lib/vm_shell_gates.py`)
On the installed Marlin image: Escape closes the overview and the app has the keys again with Runa too (V-RUNA-OVERVIEW, `runa/vm/drive`).
