# P-DS-03

**Behavior:** Colour management: ICC profiles, calibration, HDR and YUV colour conversion

**Status:** partial

**Owner:** Named emulated-device qualification is sufficient for v1 only under [ADR 0008 item 5](../adr/0008-v1-beta-track-and-release-scope.md); the ledger must continue to say emulated until measured physical evidence exists. Physical HDR link/luminance quality, instrumented calibration accuracy and physical hotplug remain post-v1 hardware-matrix scope, not an invented v1 connected-monitor prerequisite. Native-SDR mode 2 remains unsupported. Mutter 51.0's malformed identity-limited GLSL is corrected mathematically; it is not copied as a failure. SDR Night Light without colord/CRTC support retains the documented renderer fallback. Owner #341

**Tests:**

- proof:D-COLORD
- proof:D-GAMMA
- proof:D-CALIBRATE
- proof:D-COLOR-RESTART
- proof:D-COLOR-PIXEL
- proof:D-COLOR-HDR
- proof:D-COLOR-HDR-NIGHTLIGHT
- proof:D-COLOR-HDR-KMS
- proof:D-COLOR-HDR-CAPTURE
- proof:D-COLOR-HDR-NIGHT-LIGHT
- proof:D-COLOR-HDR-RESTART
- proof:D-COLOR-HDR-HOTPLUG
- proof:D-COLOR-HDR-REJECT
- proof:D-SDR-SCANOUT
- proof:D-COLOR-YUV
- proof:D-COLOR-YUV-CAPTURE
- proof:D-COLOR-CAPTURE
- proof:D-COLOR-VIRGL
- proof:D-COLOR-ICC
- proof:D-COLOR-FEEDBACK
- proof:G-WAYLAND-INFO
- proof:D-COLOR-GNOME
- cargo:colord_client_registers_devices_profiles_and_follows_assignment
- cargo:colord_client_reuses_an_existing_device
- cargo:colord_absence_is_reported_not_fatal
- cargo:white_point_skips_identity_until_something_was_programmed
- cargo:white_point_falls_back_to_ctm_then_to_the_renderer
- cargo:bt2100_outputs_keep_night_light_off_crtc_and_clear_prior_lut
- cargo:bt2100_outputs_keep_the_profile_vcgt_under_night_light
- cargo:bt2100_calibration_sessions_program_their_ramp_and_suspend_night_light
- cargo:a_failed_or_lost_return_to_identity_is_programmed_again
- cargo:calibration_sessions_program_raw_ramps_at_the_default_temperature
- cargo:calibration_session_admission_follows_mutter
- cargo:uncalibrated_ramp_matches_mutter_integer_math
- cargo:calibrated_ramp_scales_the_vcgt_by_the_blackbody
- cargo:blackbody_follows_colords_planckian_table
- cargo:device_profiles_follow_the_color_store_rules
- cargo:device_properties_match_generate_color_device_props
- cargo:edid_identity_matches_mutter_fields
- cargo:srgb_profile_round_trips_through_the_decoder
- cargo:vcgt_tables_and_formulas_decode_like_lcms
- cargo:supported_events_match_mutter
- cargo:output_and_feedback_describe_srgb_gamma22_sdr
- cargo:parametric_descriptions_are_ready_and_apply_to_surfaces
- cargo:icc_descriptions_are_ready_or_fail_like_mutter
- cargo:color_management_errors_follow_mutter
- cargo:color_representation_follows_mutter
- cargo:shader_matches_the_cpu_reference
- cargo:bt2020_matrix_matches_the_reference_conversion
- cargo:matrix_shaper_icc_matches_the_parametric_path
- cargo:pq_reference_white_lands_on_sdr_white
- cargo:tetrahedral_lut_reproduces_an_identity_grid
- cargo:advertised_globals_match_the_golden_list
- cargo:output_encoding_changes_notify_clients_and_preserve_old_descriptions
- cargo:removed_output_description_stays_inert_when_connector_name_is_reused
- cargo:synchronized_children_validate_representation_when_parent_applies_the_buffer
- cargo:hdr_blending_preserves_highlights_and_round_trips_to_pq
- cargo:linear_gains_scale_in_linear_light_before_pq_encode
- cargo:fp16_blend_then_ten_bit_pq_preserves_hdr_and_sdr_reference_white
- cargo:fp16_blend_then_ten_bit_pq_applies_night_light_in_linear_light
- cargo:identity_raw_shader_preserves_distinct_channels_range_and_alpha
- cargo:real_dmabuf_identity_component_import_qualification
- cargo:structural_admission_refuses_unknown_layouts_modifiers_and_interlacing
- cargo:hotplug_preserves_unchanged_assignment_and_revokes_removed_calibration
- cargo:superseded_monitor_publications_cannot_restore_a_revoked_sink
- proof:G-DARKSTYLE-OFF
- proof:G-DARKSTYLE-SUNSET
- proof:G-DARKSTYLE-MANUAL
- proof:G-DARKSTYLE-SUNRISE
- proof:G-DARKSTYLE-LOCATION
- proof:G-DARKSTYLE-DISABLE
- cargo:writes_only_at_sunset_and_sunrise
- cargo:a_manual_choice_stands_until_the_next_transition
- cargo:a_new_location_that_changes_the_phase_writes
- cargo:disabled_writes_nothing_and_enabling_applies_the_phase_again

**Evidence:**

Preserves #854's colord/EDID/ICC-store assignment and actual VCGT × white-point GAMMA_LUT/CTM path, calibration sessions and restart persistence, plus PR #867's real Wayland colour-management v2/representation v1 server, parametric/ICC matrix/TRC/33³-LUT surface transforms, GLES/single-pixel consumers and native pixel client.
Recovered production paths add per-output SDR/BT.2100 admission, checked EDID/connector/ten-bit/FP16 capabilities, extended-sRGB FP16 scene blending and final BT.2020/PQ encoding (with Night Light applied in linear light ahead of BT.2020/PQ on BT.2100 outputs instead of CRTC GAMMA_LUT/CTM or gamma-2.2 blending, proven by D-COLOR-HDR-NIGHT-LIGHT against 2700 K GEM scanout while screenshots and HDR/SDR captures stay untinted; the CRTC keeps the profile VCGT, unit-tested, and a calibration session's raw ramp with Night Light suspended, read back by the same gate), atomic connector signaling and failed-commit/persistence rollback, resume/hotplug requalification, immutable output-description/change feedback, synchronized-child validation, and generation-fenced colord calibration revocation.
HDR Night Light now applies the blackbody gains to the composed FP16 scene in linear light before BT.2020/PQ encoding;
`D-COLOR-HDR-NIGHTLIGHT` compares tinted and untinted ten-bit pixels against that reference.
`TUNA_SDR_SCANOUT=1` gives up HDR: D-SDR-SCANOUT requires the same emulated HDR-capable connector to scan out eight bits with no HDR metadata, and DisplayConfig to offer and accept no HDR mode.
HDR CRTC white-point programming leaves temperature neutral to avoid an encoded-space gamma ramp or double tint.
This does not yet replace colord/EDID ICC assignment with the upstream-gated GNOME 52 DisplayConfig property.
Identity YCbCr uses synchronized raw component views rather than an unspecified EGL driver default;
unsupported layouts/modifiers/imports are refused.
Screenshots and default casts encode declared SDR BT.709/gamma22;
active qualified HDR monitor casts negotiate actual ten-bit PQ bytes.
In the nested session (`tuna-color-capture-proof --mode icc`) a real client's ICC matrix-shaper description reaches screenshot and PipeWire pixels through its transform (D-COLOR-ICC) and its surface feedback prefers the SDR output's sRGB/gamma 2.2 (D-COLOR-FEEDBACK);
G-WAYLAND-INFO requires both globals at GNOME 51's versions.
D-COLOR-YUV and D-COLOR-YUV-CAPTURE import actual system DMA-heap buffers on drm-smoke's render-node-less llvmpipe (`scripts/tuna-color-yuv-proof`);
the native-colour virgl profile proves the FP16/PQ GL ES path on its virgl context (D-COLOR-VIRGL) and capture (D-COLOR-CAPTURE), not DMA-heap import, which Linux's virtio-gpu refuses for foreign dma-bufs under virgl 3D (`virtgpu_prime.c`).
Tuna addition beyond GNOME 51, opt-in (#4183): `org.tuna.shell dark-style-schedule` (default false) makes the compositor set `color-scheme` to `prefer-dark` at the sunset Night Light publishes from the GeoClue location and `default` at sunrise, writing only at a phase change so a manual Dark Style choice stands until the next one (`crates/compositor/src/dark_style.rs`; `just proof dark-style-schedule`).
Source/format/licensing details and the lane split: [colour contract](../protocols.md#colour-output-and-capture-contract).
**New exact-head runtime qualification is not yet recorded here**: executable gates alone do not establish a pass;
real emulated HDR output signaling, YUV/SDR/HDR display and capture, unsupported/failure/restart and installed-image evidence must succeed and retain source/executable/package/image identities ([#341](https://github.com/tuna-os/tuna-desktop/issues/341)).
