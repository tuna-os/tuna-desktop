# P-AN-04

**Behavior:** Maximize, unmaximize, tile and fullscreen size-change transition (250 ms crossfade)

**Status:** partial

**Owner:** shrinking content is not stretched past its final size (#496 direction)

**Tests:**

- proof:G-SIZE-CHANGE-ANIM
- proof:MP-SIZE-CHANGE
- cargo:waits_frozen_for_the_new_buffer_then_eases_for_250_ms
- cargo:fade_only_puts_the_window_in_place_and_fades_the_old_frame_where_it_was
- cargo:no_frame_stretches_new_content_beyond_its_final_size

**Evidence:**

The compositor snapshots the old frame, waits for the resized buffer and eases/crossfades over 250 ms (`crates/compositor/src/size_change.rs`).
Maximize, unmaximize, half-tile left/right and back, fullscreen and unfullscreen (and reduced-motion maximize/unmaximize) are paired with GNOME 51 at 0/25/62/125/187/250 ms on the old-frame snapshot's geometry and opacity and the live content's size (MP-SIZE-CHANGE).
Deviation by #496's direction: GNOME scales shrinking new content from 1/scale, beyond its final size (windowManager.js:1373-1378);
Tuna Desktop clamps it, so shrinks compare against min(1, GNOME).
Native-GPU qualification remains ([#496](https://github.com/tuna-os/tuna-desktop/issues/496))
