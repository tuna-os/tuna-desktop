# P-WM-17

**Behavior:** Niri scroll mode keeps a separate view position for each workspace

**Status:** partial

**Owner:** Vertical workspace slides (proposed in `docs/adr/0016-scroll-mode-vertical-workspaces.md`) and per-output strips remain follow-ups tracked in #1669.

**Tests:**

- cargo:scroll_view_offset_is_restored_per_workspace
- proof:G-SCROLL-WORKSPACE-VIEW

**Evidence:**

Scroll mode stores strip offsets per workspace, restores them when switching back, and keeps each offset with its workspace when insertion shifts indices.
The desktop proof runs the workspace-view regression.
