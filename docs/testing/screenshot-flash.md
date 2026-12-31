# Screenshot flash feedback

The compositor consumes the `flash` argument of `Screenshot` and `ScreenshotWindow`, after the PNG has been saved successfully. `FlashArea` uses the same authenticated caller policy, rechecks that the session is unlocked on delivery, and rejects invalid output bounds using widened arithmetic.

The reference is [GNOME Shell 51 Flashspot](https://github.com/GNOME/gnome-shell/blob/51.0/js/ui/screenshot.js#L3225): white immediately, fading over 500 ms with out-quad. The shared motion preference scales that duration, retains the fade in reduced motion, and suppresses it with animations off. Locking clears feedback. At most 32 simultaneous feedback rectangles and screenshot completion replies are retained. A flashing screenshot completes its D-Bus reply when the fade ends; locking or disabling animations ends pending feedback promptly. `FlashArea` replies immediately after admission, matching the reference method.

Tuna's shells pass `flash=false` for their own direct screenshot keys (#3964): the white screen was harsh on the eyes. The flash stays for other callers that ask for it.

Feedback is a separate output scene pass, above normal content and below the idle shield. Capture and screencast offscreen scenes leave this pass empty, so the feedback cannot enter the saved PNG or recording. Native damage signatures include the pass and its opacity commit metadata; removal also changes the scene signature. Rectangles are projected independently for each output.

## Verification scope

Unit tests in `crates/compositor/src/screenshot_flash.rs` cover GNOME 51's captured flashes, opacity at 0/250/500 ms, zero duration, invalid geometry, and bounded concurrent feedback with immediate clearing.

[`scripts/tuna-screenshot-flash-proof`](screenshot-flash-proof.md) runs in CI's gtk-shell lane and checks production D-Bus admission through a supervised proof caller and actual nested output pixels. Its `G-SCREENSHOT-FLASH-*` gates are cited by P-AN-10.

The proof does not exercise the GTK screenshot UI, hardware scanout, cursor inclusion, a locked session, or a frame-by-frame comparison with GNOME (it compares GNOME's measured opacities). Those remain separate qualification work.
