# P-SY-03

**Behavior:** Fractional scaling and mixed DPI

**Status:** partial

**Owner:** mixed DPI runs on virtual KMS and QEMU virtio-gpu connectors only (D-SCALE-MIXED, V-SCALE-MIXED), not yet on physical panels or matched Marlin GNOME 51 visual comparison (#1049, #586)

**Tests:**

- proof:S-LOGICAL
- proof:S-PANEL
- proof:S-WINDOW
- proof:S-INPUT
- proof:S-X11-WINDOW
- proof:S-X11-INPUT
- proof:D-SCALE
- proof:D-SCALE-MIXED
- proof:S-X11-SCALE
- proof:V-SCALE-MIXED
- cargo:picks_the_arrangement_for_the_lit_connectors
- cargo:windows_take_the_scale_of_the_output_they_overlap_most
- cargo:new_windows_start_at_the_scale_of_the_output_under_the_pointer
- cargo:ui_scaling_factor_is_the_ceiled_largest_logical_scale
- cargo:mutter_x11_reports_the_ceiled_scale_and_announces_changes
- cargo:mixed_dpi_boundary_drag_does_not_snap_to_primary

**Evidence:**

per-output scale and layout from GNOME's monitors.xml on hardware;
`TUNA_SCALE` for nested sessions;
the nested proof runs 100/125/150/200 percent with native and genuine X11 painted clients and physical-pointer input;
logical layout, fractional-scale clients, scaled input and cursor;
on mixed DPI each window and layer surface gets the preferred buffer and fractional scale of the output it overlaps most, re-sent every frame.
The compositor serves `org.gnome.Mutter.X11` `UiScalingFactor` — the ceiling of the largest logical scale, announced with `PropertiesChanged` on change (S-X11-SCALE) — so gsd-xsettings gives X11 clients the monitor scale instead of falling back to 1 (#1841), and dragging across an internal monitor boundary no longer edge-snaps back to the primary monitor (`windows::snap_target_for_outputs`).
D-SCALE-MIXED (drm-smoke, two vkms configfs connectors, `scripts/tuna-drm-dual`) gives one connector a fractional scale and the other scale 2 from monitors.xml: a GTK window dragged to span them gets the scale of the output it overlaps most over `wp_fractional_scale`, both ways, and its pointer events carry the logical pointer position.
V-SCALE-MIXED (`marlin-vm` two-head virtio-gpu boot, `scripts/lib/vm_app_integration.py`) exercises denied/unsupported scales, Revert Settings vs Keep Changes persistence to `tuna/monitors.xml` (125% single-head and 150%+200% mixed-DPI), logical geometry, `tuna-panel` physical pixels at 150%, a GTK 4 Wayland window switching `wp_fractional_scale` (1.5 -> 2.0 -> 1.5) across the boundary under QMP `Super+drag` with matching pointer coordinates and physical scanout pixels on both heads, an X11 client at 150%, and per-topology scale restoration across unplug/replug
