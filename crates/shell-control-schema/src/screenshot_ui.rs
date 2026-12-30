//! `org.tuna.Shell.ScreenshotUi`: how the compositor, which serves
//! `org.gnome.Shell.Screenshot`, asks the running shell (GTK shell or
//! Runa) to show its screenshot UI for `InteractiveScreenshot`, or its colour
//! picker for `PickColor`.
//!
//! In GNOME Shell 51 the service and the UI are one process
//! (`js/ui/screenshot.js` `InteractiveScreenshotAsync`). Here the compositor
//! authenticates the caller and the shell shows the UI, so the compositor
//! calls this object on the supervised shell's own bus connection (the one
//! that owns [`SHELL_NAME`]). The shell answers only the owner of
//! [`COMPOSITOR_NAME`].

/// The shell's bus name; its owner must be a name the shell declared.
pub const SHELL_NAME: &str = "org.gnome.Shell";
/// The compositor's bus name, the only caller the shell answers.
pub const COMPOSITOR_NAME: &str = "org.gnome.Shell.Screenshot";
pub const PATH: &str = "/org/tuna/Shell/ScreenshotUi";
pub const INTERFACE: &str = "org.tuna.Shell.ScreenshotUi";
/// `() -> (success: b, uri: s)`, GNOME's `InteractiveScreenshot` reply:
/// answered when the user captures or closes the UI, however long it takes.
pub const INTERACTIVE_SCREENSHOT: &str = "InteractiveScreenshot";
/// `() -> (success: b, r: d, g: d, b: d)`: the colour the user picked, each
/// channel 0 to 1, for `PickColor`. `success` is false when they cancelled,
/// or something else (a lock, the screenshot UI) kept them from picking.
pub const PICK_COLOR: &str = "PickColor";
