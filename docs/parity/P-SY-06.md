# P-SY-06

**Behavior:** Clients find the protocols Mutter offers (dmabuf, activation, viewporter, fractional scale, cursor shape, idle inhibit, presentation time, fifo, shortcuts inhibit, xdg-foreign, dialogs)

**Status:** partial

**Owner:** Global gaps: gtk_shell1 (missing), not planned. xdg_wm_base 7, wl_seat 10 and text-input 2 are at Mutter's versions (P-SY-09). dmabuf feedback has scanout tranches only with direct scanout, off by default (`docs/protocols.md`, P-SY-09). Offered only where Mutter offers them: syncobj with a timeline-syncobj renderer device, DRM lease on the native backend, the Xwayland keyboard grab to Xwayland alone (P-SY-09). Shortcut inhibition uses the GTK shell's consent dialog and GNOME PermissionStore (G-SHORTCUT-CONSENT); Xwayland grabs follow Mutter's `xwayland-grab-access-rules` instead (P-SY-09). Native reference uses the derived Marlin GNOME 51 baseline, four-vCPU/6-GiB/1280×800 KVM; Bochs still advertises dmabuf v3, so GPU-capable native-backend feedback remains unqualified (#364). Row owner #588

**Tests:**

- cargo:advertised_globals_match_the_golden_list
- cargo:dmabuf_is_advertised_only_with_renderer_formats
- cargo:focused_client_can_hand_focus_with_a_token
- cargo:background_clients_and_serial_less_tokens_cannot_steal_focus
- cargo:presentation_feedback_reports_the_frame_that_drew_the_window
- cargo:a_hidden_window_keeps_its_feedback_until_drawn
- cargo:fifo_holds_a_waiting_commit_until_the_next_refresh
- cargo:fifo_keeps_advancing_behind_the_lock_screen
- cargo:a_timed_update_waits_for_the_refresh_whose_presentation_reaches_it
- cargo:timed_updates_apply_in_commit_order_not_timestamp_order
- cargo:a_timestamp_with_a_whole_second_of_nanoseconds_is_invalid
- cargo:nested_presentation_is_timed_on_the_monotonic_clock_without_hardware_claims
- cargo:an_inhibiting_window_gets_the_shortcuts_until_super_escape
- cargo:denied_shortcut_inhibition_stays_denied_after_refocus
- cargo:shortcut_consent_cannot_survive_a_lock_or_focus_change
- cargo:modal_dialogs_keep_focus_from_their_parent
- cargo:exported_windows_parent_another_clients_dialog
- cargo:provider_exit_returns_focus_to_the_pickers_foreign_parent
- cargo:provider_exit_after_focus_moved_does_not_steal_focus
- cargo:caller_exit_then_provider_exit_never_focuses_the_dead_caller
- cargo:the_system_bell_rings
- cargo:windows_keep_their_toplevel_tag
- proof:G-GL-WINDOW
- proof:G-WAYLAND-INFO
- cargo:a_second_viewport_is_the_viewporters_viewport_exists_error
- proof:G-SHORTCUT-CONSENT
- proof:G-CURSOR-SHAPE
- proof:G-XDG-FOREIGN-V1
- proof:G-VIEWPORTER
- proof:G-FRAME-PACING
- proof:G-IDLE-INHIBITOR
- proof:G-XDG-DIALOG
- proof:G-XDG-ACTIVATION
- proof:S-FRACTIONAL
- proof:V-SYNCOBJ
- proof:V-WAYLAND-INFO
- proof:V-PROTOCOL-CLIENTS
- proof:V-SHORTCUT-INHIBIT
- proof:V-VIEWPORTER
- proof:V-PICKER
- proof:V-PICKER-LOCKED
- proof:V-PICKER-OUTPUTS
- proof:V-PICKER-FLATPAK
- proof:V-PICKER-TEARDOWN
- proof:G-SUBSURFACE-STACKING
- cargo:a_window_draws_its_subsurfaces_on_either_side_of_it
- cargo:a_popup_draws_its_subsurfaces_on_either_side_of_it_above_its_window
- cargo:a_layer_surface_draws_its_subsurfaces_on_either_side_of_it_above_windows
- cargo:a_drag_icon_draws_its_subsurfaces_on_either_side_of_it

**Evidence:**

`docs/protocols.md` lists what is advertised and each gap.
G-WAYLAND-INFO runs `wayland-info` on the nested session and compares it with a real GNOME 51 capture (`tests/protocols/gnome51-wayland-info.txt`: gnome-shell/mutter 51.0, Fedora 45 headless, fedora:45@sha256:dbb22055c0c1...).
The headless capture's 40 globals plus 3 source-derived floors remain in `tests/protocols/gnome51-globals.tsv`.
Native Marlin GNOME 51 capture [37196669447](https://github.com/tuna-os/tuna-desktop/actions/runs/37196669447) records the same 40 versions plus DRM lease v1;
`tests/protocols/marlin-gnome51-globals.tsv` represents all 41 captured globals plus two remaining source-only floors, with raw candidate/reference captures and digest/image/package/observer manifest retained.
V-WAYLAND-INFO compares the source-built installed Marlin image's native login session, in a VM, with the Marlin GNOME 51 list, DRM lease required; it lists globals and proves no client's use of them.
V-PROTOCOL-CLIENTS runs a real client in that image's login session, in a VM with a virtual GPU, for xdg-foreign, presentation-time and fifo, idle-inhibit, xdg-dialog and xdg-activation.
In the same session V-SHORTCUT-INHIBIT answers the shortcut-inhibit question with real keys (Allow, Deny, each remembered by the real PermissionStore, Super+Escape), and V-VIEWPORTER reads a cropped viewport's pixels from the virtual GPU's scanout.
V-PROTOCOL-CLIENTS, V-SHORTCUT-INHIBIT and V-VIEWPORTER passed in the `marlin-vm-integration` job (job 159543362598) of ci.yml run [51614747092](https://github.com/tuna-os/tuna-desktop/actions/runs/51614747092), on commit 089c999f2a78796e677a32532862893260ba96df; that job ran the app-integration boot, and `scripts/tuna-vm-lane` exits non-zero if any of its gates fails.
The run as a whole failed in other jobs (GTK shell shards, `marlin-vm` lifecycle, journey shards, native core apps), so this record covers only these three gates.
G-WAYLAND-INFO compares both lists, after checking each against the raw capture it was made from (`scripts/tests/test_wayland_info_compare.py`);
each global is offered at GNOME's version where Mutter offers it, except the gaps above (`scripts/tests/test_protocol_gaps.py` holds this row, `docs/protocols.md` and those lists to one gap set).
Each listed protocol answers a real client; `docs/protocols.md` ("Real clients") names the gate for each and its scope.
The G- and S- gates run nested on a software renderer; V-SYNCOBJ's client imports real dmabufs on a virtio GPU;
direct scanout and physical GPUs are not measured.
Added for parity with Mutter (#89): wl_compositor v6;
presentation-time v2 with feedback from the frame path (kernel vblank time and sequence on hardware), fifo and commit-timing released per refresh cycle, commit-timing tv_nsec validated as Mutter does (`crates/compositor/src/frame_timing.rs`);
xdg-dialog (modal dialogs attached to their parent), xdg-foreign v2 (portal dialogs parented to the app; a provider that exits or restarts while its focused picker is open hands focus back to the caller, as Mutter's `focus_ancestor_or_top_window` does, never to a dead caller and never away from an app the user moved to, #432/#404), keyboard-shortcuts-inhibit with Super+Escape restoring, pointer-warp, xdg-system-bell (GNOME's bell sound), xdg-toplevel-tag Portal file choosers from real Wayland and X11 GTK callers are parented, centred and modal on a Marlin VM (V-PICKER), also on a second output at 125% beside a 100% one (V-PICKER-OUTPUTS), and across a session lock that passes no input to the caller, shows none of it and saves no screenshot (V-PICKER-LOCKED).
V-PICKER-FLATPAK opens the same chooser from an installed Flatpak without filesystem permission, and checks that accepting grants that app alone the one chosen document and cancelling grants nothing.
On the source-built Marlin image only, V-PICKER-TEARDOWN kills Nautilus and then the caller under an open chooser, and checks that focus and input go to a live window and that the next request gets a new Nautilus process (#776).
The four picker gates before it have run only on the source-built Marlin image. The published nightly also runs them, report-only, from the first release that contains that wiring (`docs/marlin-tuna-nightly.md`); the `v1.0.0-beta.4` harness cannot run them and no published run has happened yet (#404).
wl_subsurface stacking as Mutter draws it: a subsurface placed above its parent shows over it and one placed below shows under it, in windows, popups, layer surfaces, overview previews, window screenshots and drag icons (G-SUBSURFACE-STACKING drives a real client's opaque parent and subsurfaces through the desktop, the overview and Alt+Print; `crates/compositor/src/runtime_surface_order_tests.rs`).
