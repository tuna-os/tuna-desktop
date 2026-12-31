# P-ST-08

**Behavior:** Background placement modes, shading and slideshow (dynamic XML) wallpapers

**Status:** partial

**Owner:** —

**Tests:**

- cargo:static_modes_reveal_distinct_real_image_regions
- cargo:gradients_and_transparency_compose_under_none_and_centered
- cargo:spanned_maps_real_global_union_instead_of_repeating_each_monitor
- cargo:tiles_share_global_phase_across_monitor_origins
- cargo:static_metadata_and_file_replacement_change_all_render_keys
- cargo:slideshow::tests::wall_clock_cycles_boundaries_and_negative_delta
- cargo:slideshow::tests::variants_prefer_large_aspect_then_width_and_reverse_ties
- cargo:slideshow::tests::bounded_invalid_timeline_does_not_expand_entities_or_accept_nan
- cargo:xml_reference_replacement_changes_epoch_and_rejects_stale_worker
- cargo:blend_places_each_image_before_transparent_underlay
- cargo:slideshow_sample_due_on_interval_resume_and_clock_step_only
- cargo:slideshow_refresh_resamples_after_suspend_and_clock_steps
- cargo:xml_observation_follows_a_live_timezone_change
- cargo:static_cache_persists_raster_decodes_but_never_failed_fallbacks
- cargo:no_picture_desktop_and_lock_do_not_schedule_ignored_source_observations
- cargo:missing_unreadable_and_undecodable_pictures_fall_back_to_the_color
- proof:G-WALLPAPER-GNOME-XML
- proof:G-WALLPAPER-COLORS
- proof:G-WALLPAPER-COLORS-RESTART
- proof:D-WALLPAPER-GNOME-XML
- proof:V-BACKGROUND-PLACEMENT
- proof:V-BACKGROUND-SLIDESHOW
- proof:V-BACKGROUND-CLOCK-STEP
- proof:V-BACKGROUND-OUTPUTS
- proof:V-BACKGROUND-STOCK
- proof:V-BACKGROUND-PERSIST
- proof:V-BACKGROUND-SUSPEND
- cargo:bluefin_shaped_jpeg_xl_decodes_with_its_icc_profile
- cargo:large_png_decodes_shrunk_and_keeps_its_intrinsic_size
- cargo:source_admission_and_retained_size_keep_aspect_within_budget
- cargo:shrunk_pictures_keep_their_intrinsic_placement
- cargo:formats_no_in_process_codec_reads_go_to_the_native_loader
- cargo:actual_svg_beyond_the_retained_budget_renders_at_the_retained_size
- cargo:a_helper_that_fails_once_is_run_again
- proof:S-RUNA-LOOKS

**Evidence:**

The GTK shell publishes live placement, shading and both colours;
the compositor renders all seven placement modes, gradients, transparency and global monitor layout, samples GNOME XML slideshows on the wall clock with bounded worker parsing and premultiplied crossfades, re-samples at once after suspend or a wall-clock step and re-reads the local start time on a zone change (`crates/compositor/src/slideshow.rs`, `wallpaper.rs`), and renders SVG/SVGZ through the bounded `tuna-wallpaper-svg` Glycin stream helper (#458);
a no-picture lock never observes its ignored URI.
Pictures are decoded at full size like GNOME's (sources up to 8K UHD's pixel count), then kept within the 64 MiB retained budget and placed at their intrinsic size;
JPEG XL with an ICC profile is colour-managed (moxcms), and AVIF/HEIF go to the Glycin helper.
G-WALLPAPER-GNOME-XML (nested) and D-WALLPAPER-GNOME-XML (KMS scanout on vkms) paint Bluefin-shaped light/dark XML slideshows over 6300x2700 ICC JPEG XL (static phases and the overlay transition), a 5652x3000 SVG slideshow and 6300x2700 PNG/JPEG/WebP;
before, every one of them (and GNOME 51's own 4096x4096 JPEG XL defaults) showed only the primary colour (himachal on ohio:stable, 2026-12-04).
G-WALLPAPER-COLORS and G-WALLPAPER-COLORS-RESTART show both colours and the solid, horizontal and vertical shading on desktop pixels, live and across a shell restart (nested only; the matched-image capture is unmeasured).
The stock GNOME 51 chooser drives six placements, two gradients and light/dark XML slideshows matching GnomeBG's reference (portal-security stock-backgrounds and stock-slideshow, CI run 38878636595; [dynamic](../../tests/portal-reference/dynamic-backgrounds.md), [static](../../tests/portal-reference/static-backgrounds.md)) and SVG selections ([svg](../../tests/portal-reference/svg-backgrounds.md), CI run 39317849236).
Corral VM 2026-10-30 on published Marlin `sha256:ae6363c1…` (ships tuna-desktop 1.0.0-beta.1): stock Settings selections of a stock picture and a light/dark pair pass on desktop pixels;
XML and SVG fail there because beta.1 predates both.
The same image with main `a3308583` sideloaded passes stock-Settings XML, Add Picture… SVG, same-URI SVG/XML edits, malformed/oversized SVG fallback, lock pixels, real s2idle resume, clock steps, zone changes and restart persistence;
it also showed beta.1 persisting colour fallbacks of failed decodes, which main then read instead of the SVG (fixed by static cache version 6, which persists only actual raster decodes).
V-BACKGROUND-PLACEMENT and V-BACKGROUND-SLIDESHOW (`scripts/lib/vm_desktop_gates.py`) passed in CI run 51467868304 on the Marlin test image built from source `b63c0b1cf01b95dc6f4eeb0b89cbd00570587386`: its framebuffer shows the six drawn placements, an SVG centered and zoomed, and one whole cycle of an XML slideshow following the guest's clock, with a malformed XML falling back to `primary-color`; they cover one output at scale 1.
V-BACKGROUND-OUTPUTS (`scripts/lib/vm_app_integration.py`) checks, on the Marlin test image's two virtio-gpu heads at 150% and 200%, `zoom`, `centered` and `spanned`, an SVG, and the repaint after an unplug; the `marlin-vm-integration` job that carries it passed in CI run 51520161111 at source `c2635fdd0d3255a8d26da2fad9c835cf26a104b9` (other jobs of that run failed, the lifecycle `marlin-vm` job and `package-proofs` among them). Its heads are virtual, and it shows no paired GNOME 51 capture and no physical monitor. A two-output XML slideshow check has since been added to V-BACKGROUND-OUTPUTS (both heads must show the day picture in a day hold and the night picture in a night hold, by the guest's clock); V-BACKGROUND-OUTPUTS with this check passed in the `marlin-vm-integration` job (id 160461036990) of CI run 51898602068 (see below).
V-BACKGROUND-STOCK (same boot, the primary head alone) selects the light/dark pair the installed gnome-backgrounds package ships, GNOME's default `adwaita-l.jxl`/`adwaita-d.jxl` when present, over a magenta `primary-color`: the head's physical pixels must be the light picture under `color-scheme` `default` and the dark one under `prefer-dark`, zoomed as Mutter places them, compared with the colours GNOME's own loader (Glycin) decodes in the guest. A missing package or pair, the magenta fallback and the wrong variant each fail it. The `marlin-vm-integration` job that carries it passed in CI run 51559692112 at source `8bcbf04671ada01182e52ff541e9c60859243669` with gnome-backgrounds 51.0.1-1: at 1115 compared points the furthest channel difference was 7.3 of 255 for the light picture and 0.9 for the dark one, against a tolerance of 16. The run as a whole failed (gtk-shell, journey and native-core-apps legs), so its `parity-ledger` job was skipped.
V-BACKGROUND-PERSIST (`scripts/lib/vm_background_persist.py`) sets an XML slideshow and a dark-style SVG before V-RESTART's reboot and checks that the new compositor process draws them with no background key written again. It passed in the `marlin-vm` lifecycle job of CI run 51640282877 on the Marlin test image built from source `04e37411025c7e5c8b0f08c8369581cefaa0fa81`: after the reboot (boot ID `c0bb81e7…` to `b41668d2…`) five frames from 54 to 64 s into the slideshow followed the guest's clock, the middle point going from `(38, 0, 217)` to `(166, 0, 89)`, `prefer-dark` showed the stored SVG and the original values were restored. The run as a whole failed on an unrelated gate, V-LOCK-POWER-MENU (and so V-REPEAT, 4 of 5 boots); V-BACKGROUND-PLACEMENT and V-BACKGROUND-SLIDESHOW passed in it too.
V-BACKGROUND-CLOCK-STEP (`scripts/lib/vm_desktop_gates.py`) shows an XML slideshow with 300 s slides, steps the guest's wall clock 400 s forward, into the night slide, and requires the night picture within 10 s, then puts the clock back and requires the day picture within 10 s; time synchronization is held off in between. The compositor samples a slideshow when it draws, and in the session the panel clock's redraw on a clock change is what makes it draw, so the gate measures the two together. It passed in the `marlin-vm` lifecycle job (id 160461037032) of CI run 51898602068 (see below).
V-BACKGROUND-SUSPEND (`scripts/lib/vm_background_suspend.py`) shows an XML slideshow of two stills, `zoom` on both picture keys, whose one boundary is 120 s ahead, suspends the guest for real, keeps it in QEMU SUSPENDED past that boundary by the guest's clock, and requires the night picture within 20 s of the wake and unlock. It passed in the same `marlin-vm` lifecycle job (id 160461037032).
CI run 51898602068 (`workflow_dispatch` on main, source `1a5828f81555f8f160c62065e54f5d0135c17202`, which contains c7e43dd63) passed its `marlin-vm` (id 160461037032) and `marlin-vm-integration` (id 160461036990) jobs, with their boot and app-integration steps executed. The run failed overall (gtk-shell, journey and native-core-apps legs), so its `parity-ledger` job was skipped.
CI run 51888758936 (source `22d6e1e1d8056efe05088d9414177b963f338e6c`) also passed the same two jobs (`marlin-vm` id 160430192232, `marlin-vm-integration` id 160430192274).
`scripts/tuna-vm-lane` exits non-zero on any failed assertion, so these results for V-BACKGROUND-CLOCK-STEP, V-BACKGROUND-SUSPEND and V-BACKGROUND-OUTPUTS (with its two-output XML slideshow check) rest on the job conclusions; the job logs were not read.
V-BACKGROUND-OUTPUTS failed once on main (run 51942162437, #3433): the second head showed `primary-color` for the whole `night-zoom` stage. The compositor keeps the first result of a picture's decode, and an SVG whose Glycin helper failed or overran its 5 s wall time renders as the background colour, which is the most likely cause (the job log was not read); the helper now runs up to three times before the decode is given up (`crates/wallpaper/src/svg.rs`). CI must confirm the gate on main.
Open ([#360](https://github.com/tuna-os/tuna-desktop/issues/360), [#452](https://github.com/tuna-os/tuna-desktop/issues/452)):
these gates run on the source-built test image, so qualification on a published image carrying the XML/SVG code and #1502 is open.
Unmeasured: physical multi-output and scale (every gate's heads are virtual), and paired GNOME 51 captures.
In a headless Runa session: a background without a picture has its colour and shades into the second one (S-RUNA-LOOKS, `runa/looks`).
