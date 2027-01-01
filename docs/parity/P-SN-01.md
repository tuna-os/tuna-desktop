# P-SN-01

**Behavior:** Sound preferences: over-amplification, feedback sounds, visual and audible bell

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-MEDIA-AMPLIFICATION
- proof:G-MEDIA-BALANCE
- proof:V-AUDIO-AMPLIFICATION
- proof:V-SOUND-FEEDBACK
- proof:V-SOUND-BALANCE
- proof:V-SOUND-PROFILE
- proof:V-SOUND-PROFILE-RESTART
- proof:G-MEDIA-VOLUME
- proof:V-MEDIA-VOLUME
- proof:G-AUDIO-HELPER-EXIT
- proof:G-GSD-MIC-MUTE
- proof:G-GSD-VOLUME-ONCE
- proof:G-VISUAL-BELL
- proof:G-X11-BELL
- proof:G-XSETTINGS-SOUNDS
- proof:G-QS-VOLUME-FEEDBACK
- proof:G-QS-MIC-FEEDBACK
- proof:G-SOUND-ALERT-THEME
- proof:V-STOCK-SOUND-MIXER
- proof:V-STOCK-SOUND-BALANCE
- proof:V-STOCK-SOUND-ALERT-VOLUME
- proof:V-STOCK-SOUND-ALERT
- proof:V-STOCK-SOUND-SURROUND
- cargo:media_keys::tests::amplified_output_obeys_live_limit_and_preserves_unmute_level
- cargo:media_keys::tests::unmute_cannot_bypass_disabled_amplification
- cargo:media_keys::balance_tests::a_key_step_keeps_an_unbalanced_sinks_ratio
- cargo:media_keys::balance_tests::the_clamp_keeps_an_unbalanced_sinks_ratio
- cargo:media_keys::balance_tests::a_cards_balance_is_written_to_its_active_route
- cargo:media_keys::balance_tests::balanced_and_unreadable_sinks_keep_the_wpctl_path
- runa:shared::logic::service_tests::amplified_slider_ceiling_matches_gnome_without_rounding_above_it
- runa:shared::audio_state::tests::amplified_backend_level_is_not_silently_truncated
- runa:shared::audio_state::tests::an_unbalanced_sink_reads_at_its_loudest_channel
- runa:shared::audio_state::tests::a_volume_write_keeps_the_balance_of_an_unbalanced_sink
- runa:shared::audio_state::tests::a_volume_write_after_zero_restores_the_balance
- runa:shared::audio_state::tests::steps_through_rounded_levels_keep_the_balance
- runa:shared::audio_state::tests::a_balanced_node_has_no_balance_after_zero
- runa:shared::audio_state::tests::a_newer_balance_replaces_the_remembered_one
- runa:shared::audio_state::tests::a_remembered_balance_stays_with_its_device
- runa:shared::audio_state::tests::balanced_mono_and_silent_nodes_have_no_balance_to_keep
- runa:shared::audio_state::tests::a_balanced_write_targets_the_active_route_else_the_node
- runa:shared::audio_state::tests::a_microphone_write_targets_the_default_source
- runa:shared::sound_feedback::tests::feedback_requires_enabled_changed_audible_idle_sink
- runa:shared::sound_feedback::tests::microphone_feedback_follows_only_the_source
- runa:shared::audio_state::tests::recording_state_follows_the_default_source
- runa:shared::audio_state::tests::feedback_player_requires_running_stream_on_default_sink
- runa:shared::logic::service_tests::slider_feedback_sounds_once_at_drag_end_and_after_other_changes
- cargo:bell::tests::first_bell_is_silent_until_trusted_policy_arrives
- cargo:bell::tests::disabling_visual_policy_cancels_inflight_flash
- cargo:bell::tests::global_rate_limit_and_double_pulse_threshold
- cargo:bell::tests::pulse_opacity_is_bounded_and_expires
- cargo:bell::tests::delayed_frames_present_leg_endpoints_before_reversing
- cargo:bell::tests::a_frame_delayed_past_the_flash_still_shows_the_peak_and_restores
- cargo:bell::tests::x11_bells_within_100ms_of_the_last_handled_one_are_dropped
- cargo:bell::tests::a_live_alert_theme_change_reaches_the_next_bell
- cargo:the_system_bell_rings
- cargo:runtime::scene_slot_tests::frame_bell_stays_under_higher_windows_and_only_in_its_slice
- cargo:tests::live_bell_policy_survives_the_positional_control_wire
- runa:gsd_media_keys_owns_every_media_schema_key_and_nothing_else
- proof:S-RUNA-WELLBEING
- proof:S-RUNA-SPEAKERS
- proof:S-RUNA-MICROPHONES
- cargo:nothing_passes_the_ceiling
- cargo:loud_sound_that_lasts_is_turned_down_for_the_speaker
- runa:speaker_tuning::tests::only_the_speaker_port_counts
- runa:speaker_tuning::tests::amplified_speakers_get_a_ceiling_that_makes_up_for_it
- runa:mic_tuning::tests::only_chosen_microphones_that_are_connected_are_cleaned
- runa:mic_tuning::tests::a_filter_belongs_to_its_own_microphone

**Evidence:**

In the installed session the volume and mic-mute keys are gnome-settings-daemon 51's own: gsd-media-keys (started by `tuna-session.target`) grabs them through `org.gnome.Shell` and applies `volume-step`, the `allow-volume-above-100-percent` ceiling, its feedback sound and the OSD through `ShowOSD`, while the shell binds none of the media-keys schema's keys (`crates/shell-common/src/keybindings.rs`);
G-GSD-MIC-MUTE and G-GSD-VOLUME-ONCE run the distribution gsd-media-keys against the nested shell (mic-mute with its OSD; one key press, one step).
Without gsd-media-keys (the nested preview) the shell's native keys follow `allow-volume-above-100-percent` live up to GNOME's +11 dB ceiling like the slider, and disabling it clamps an already amplified level (`crates/shell-gtk/src/media_keys.rs`, `services.rs`);
G-MEDIA-AMPLIFICATION proves it in the nested shell and V-AUDIO-AMPLIFICATION on the real HDA/PipeWire sink of the Marlin image (CI run 38878636595 and the published image, nightly 38844351544);
on a sink whose channels differ, the native keys and that clamp move the loudest channel and scale the others with it through the slider's own write (`audio_state.rs`), which G-MEDIA-BALANCE proves on an unbalanced PipeWire null sink (passed in the `gtk-shell-shard (3)` job of CI run 51282142360, at `5fc20cae5`, #2400), while balanced sinks keep the `wpctl` write;
volume-change feedback follows `event-sounds`/`theme-name` and GNOME 51's own-playback rule (`sound_feedback.rs`).
In the nested GTK proof, G-VISUAL-BELL checks host pixels: a Wayland client's xdg-system-bell flashes its frame or the whole output per `visual-bell-type` with Mutter 51's timings, nothing with `visual-bell` off, and sounds `bell-window-system` only with `audible-bell` and `event-sounds`;
G-X11-BELL does the same for an X11 client's XKB bell through Xwayland, including Mutter's 100 ms repeat drop (`crates/compositor/src/bell.rs`, `xwayland.rs`);
G-XSETTINGS-SOUNDS proves the X11 window manager leaves the XSETTINGS selection free so the distribution gsd-xsettings publishes `input-feedback-sounds` live as `Net/EnableInputFeedbackSounds`;
G-QS-VOLUME-FEEDBACK drags the real output slider and gets GNOME's single drag-end `audio-volume-change`, one per scroll, none mid-drag, over a playing sink or with `event-sounds` off;
G-QS-MIC-FEEDBACK drags the microphone slider and gets the same single drag-end sound while the default source is idle, whatever the sink does, none while an app records from that source or with `event-sounds` off, and zero mutes the source while raising it unmutes;
one known difference is that Shell 51.0 plays slider feedback from its own `audio-volume-change.oga` file (`play_from_file`) while tuna plays the `audio-volume-change` theme sound;
G-SOUND-ALERT-THEME writes the `__custom` sound theme stock Settings writes for a chosen alert and sees the next bell and the shell's own player ask for it live, after a shell restart (focused run only) and not after a reset, with nothing played while `audible-bell` is off.
V-STOCK-SOUND-MIXER drives the unmodified GNOME 51 Settings Sound panel with real keys in the portal-security container ([stock sound](../../tests/portal-reference/stock-sound.md)): choosing an output or input and moving Balance change the private PipeWire's defaults and channel volumes, the shell slider follows, a playing application's slider on the Volume Levels page changes only that stream and neither a device nor a second playing stream, an untouched panel or Volume Levels page changes nothing, the choices and volumes survive a restart of the desktop and audio daemons, and a removed output falls back in Settings and the shell.
V-STOCK-SOUND-BALANCE then moves the shell's own volume slider with real keys: like libgvc it scales every channel together, so the balance set in Settings stays, and the level and balance survive the same restart (a device with an active route is written through that route, which V-SOUND-BALANCE proves on the Marlin VM's emulated HDA card: the shell's slider moved Route 1 from [0.063953, 0.125] to [0.032752, 0.064026], the channels' ratio held within 0.02; CI run [51437767671](https://github.com/tuna-os/tuna-desktop/actions/runs/51437767671), at `9d46b5c8e`).
The same gate takes the slider to zero and back up, and the balance returns, unlike in GNOME 51, where `_sliderChanged` (`js/ui/status/volume.js`) sets the stream to 0 and libgvc's `pa_cvolume_scale` then gives the silent channels one level (read from the Shell 51.0, libgnome-volume-control and PulseAudio sources, not measured in a GNOME session): the shell remembers each node's last audible channel ratio until its route or another client's volumes replace it (`audio_state.rs`), while the native media keys, which read the graph anew for each key, still lose it at zero.
V-SOUND-FEEDBACK plays a GTK3 dialog's sound through the image's libcanberra GTK3 module on the Marlin VM's emulated HDA card.
It passed in the `marlin-vm` job of [CI run 51555050830](https://github.com/tuna-os/tuna-desktop/actions/runs/51555050830) (2026-12-24), commit `d2178356432c652c896391d4d0157371bd06c00e`: test image `sha256:ebbe5a3c2c783305a3111da3497f3449104453a51b1d620acc370cd7ddd99a21`, built on `ghcr.io/tuna-os/marlin:gnome@sha256:361011e6de4e6536159a88e085c100ac3e0bd7f5d0d46e95d846b33f8cf79758` with `tuna-desktop-1.0.0beta.3-1-x86_64.pkg.tar.zst`.
The image had libcanberra `1:0.30+r2+gc0620e4-6`, gtk3 `1:3.24.52-2` and tuna-desktop `1.0.0beta.3-1`; the module `/usr/lib/gtk-3.0/modules/libcanberra-gtk-module.so` (resolving to `libcanberra-gtk3-module.so`) had SHA-256 `1ea0ddde98f12b22ddd1139dd2c6b280ea72f26f5f9f4bedf5464898e65ca8f2`.
With a Wayland client the default sink `alsa_output.pci-0000_00_05.0.analog-stereo` had a monitor peak of 3118 (RMS 230.66), and a peak of 0 with the module masked, when the client did not map it.
This is the CI test image built on the Marlin base with an emulated HDA card, not the published image or physical hardware.
The gate's first pass, in run [51437767671](https://github.com/tuna-os/tuna-desktop/actions/runs/51437767671), measured the same: peak 3118, RMS 230.66, and 0 when masked.
V-SOUND-PROFILE and V-SOUND-PROFILE-RESTART drive stock Settings' Configuration row on a USB card hotplugged into the Marlin VM, whose HDA card has a single output profile and so no such row.
Both passed in CI run [51846680659](https://github.com/tuna-os/tuna-desktop/actions/runs/51846680659) on main at `9eb7f8dff` (the run as a whole failed on the unrelated V-LOCK-FPRINT): the row changed the card's active profile and the shell's output list followed, and after the reboot the card `...-4-00` came back with `output:analog-surround-51`.
This is the CI test image with an emulated USB card, not physical hardware, which stays with [#353](https://github.com/tuna-os/tuna-desktop/issues/353).
Both are blocking marlin-vm gates.
V-STOCK-SOUND-ALERT-VOLUME moves the System Sounds slider on that Volume Levels page with real keys: Settings stores it as PulseAudio's `sink-input-by-media-role:event` stream-restore entry, WirePlumber applies it to the next compositor bell and the next notification sound, which `canberra-gtk-play` really plays there, no device or playing application changes, an untouched page changes nothing, and the level survives the same restart.
V-STOCK-SOUND-ALERT chooses an alert on that panel's Alert Sound page with real keys: Settings writes its `__custom` sound theme, the next bell from a Wayland client asks for that theme exactly once, reopening the page untouched changes nothing, and the choice survives the same restart.
V-STOCK-SOUND-SURROUND drives the Fade and Subwoofer sliders in the same session: it chooses a six-channel null output on that panel and moves both with real keys. Fade lowers only the front channels and its centre restores them, Subwoofer lowers only LFE, the shell slider stays at the loudest channel after the fade, no other device or default changes, a stereo output shows neither slider, and an untouched panel changes nothing.
Their scope is null devices in a nested session, not hardware.
Sound playback in the `G-*` gates is a logging `canberra-gtk-play` stand-in, not real audio;
the delivered nine-case audio proof ([native-sound-proof.md](../testing/native-sound-proof.md)) runs outside CI.
Still missing: physical-device and installed-image qualification (the libcanberra GTK3 module is a declared deb/rpm dependency, with `check-deb-clean-install` asserting it is installed and loads; the module's version and digests on the CI-built installed image are recorded above; qualification of the published image stays with #1072 and physical hardware with #1049);
the GTK proof's gsd-media-keys and gsd-xsettings are the runner distribution's, not 51.0 ([#353](https://github.com/tuna-os/tuna-desktop/issues/353))
In a headless Runa session: the volume slider changes the sound of a PipeWire device (S-RUNA-WELLBEING, `runa/wellbeing`).
Beyond GNOME, and off by default: built-in speakers can play through a compressor and limiter, so that amplified sound doesn't clip ([speaker-compression.md](../speaker-compression.md)). In a headless Runa session with a made-up speaker, a quiet tone arrives about 9 dB louder, a full-scale one at 150% stays below full scale, and headphones play without it (S-RUNA-SPEAKERS, `runa/speakers`). Not heard on real speakers yet.
Also beyond GNOME, and off by default: noise cancellation for each microphone ([noise-cancellation.md](../noise-cancellation.md)). In a headless Runa session with two made-up microphones, an app that records from the chosen one gets steady noise at least 25 dB quieter and a voice at about its level, and the other microphone is as it was (S-RUNA-MICROPHONES, `runa/microphones`). Not tried on real microphones yet.
