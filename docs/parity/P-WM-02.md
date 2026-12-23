# P-WM-02

**Behavior:** Super+Up maximizes, Super+Left/Right tiles halves

**Status:** pass (nested)

**Owner:** —

**Tests:**

- cargo:super_arrows_drive_layouts_and_consume
- proof:V-TILING-KEYS

**Evidence:**

Native and Tuna Desktop key captures produce identical work-area rectangles;
frame 21-maximized is 0.3% off, frame 22-tiled-left 0.5%, frame 22b-tiled-right 0.3%;
state records and comparison in `docs/gnome-parity.md`;
on the installed Marlin image V-TILING-KEYS drives the same keys through QMP (`scripts/lib/vm_shell_gates.py`)
