# P-ST-13

**Behavior:** Camera-in-use privacy indicator in the top bar

**Status:** partial

**Owner:** —

**Tests:**

- runa:shared::audio_state::tests::camera_in_use_needs_a_running_stream_linked_to_a_camera
- proof:S-RUNA-WELLBEING

**Evidence:**

Implemented for #1186 (`audio_state.rs` `Snapshot::camera_in_use`, panel icon in `main.rs`/`services.rs`) following gnome-shell `status/camera.js` (`Shell.CameraMonitor`).
Shown while a running `Stream/Input/Video` is linked to a v4l2/libcamera node in the pw-dump graph the shell already follows;
screen-share feeds do not count.
Unit-tested only: no nested or VM gate drives a fake camera stream yet, and it was not run against real hardware.
In a headless Runa session: the bar shows while an app gets the camera's pictures (S-RUNA-WELLBEING, `runa/wellbeing`).
