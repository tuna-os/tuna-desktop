# P-IN-08

**Behavior:** Scrolling: what a client is sent for touchpad two-finger scrolls, wheel detents and high-resolution wheel fractions

**Status:** pass

**Owner:** Remote desktop `NotifyPointerAxis` smooth scrolls are sent as finger scrolls without Mutter's source and finish flags

**Tests:**

- proof:G-SCROLL-PARITY
- cargo:wheel_scrolls_the_client_under_the_pointer
- cargo:a_high_resolution_wheel_fraction_is_a_wheel_step
- cargo:a_finger_scroll_of_120_px_is_not_a_wheel_detent
- cargo:natural_scrolling_is_an_inverted_relative_direction
- cargo:touchpad_scroll_is_continuous
- cargo:a_finished_finger_scroll_sends_axis_stop

**Evidence:**

mutter 51 `meta-seat-impl.c` `handle_pointer_scroll` (wheels in value120, fingers and continuous devices as libinput's scroll value, unscaled: `notify_scroll`'s 1/`DISCRETE_SCROLL_STEP` is undone by `meta-wayland-pointer.c` `handle_scroll_event`'s factor 10), `meta_seat_impl_notify_discrete_scroll_in_impl` (10 px per detent, value120 / 12), `handle_scroll_event` (`axis_source`, `axis_value120`, `axis_relative_direction` inverted for a natural-scroll device, `axis_stop` on libinput's terminating zero).
No pointer speed or acceleration setting scales a scroll;
the `scroll-speed` touchpad key in gsettings-desktop-schemas is read by no Mutter 51 code.
G-SCROLL-PARITY (`scripts/tuna-scroll-parity-proof`, drm-smoke lane): himachal's FTCS0038 clickpad, a wheel mouse and a high-resolution wheel mouse through uinput and real libinput on vkms;
a probe window's `wl_pointer` frames against Mutter 51 itself on the same devices (`tests/gnome-reference/scroll-reference.json`, captured by `--compositor mutter` from the GNOME 51 reference image), touchpad distance compared as its gain over libinput's own report so the host's libinput version does not matter
