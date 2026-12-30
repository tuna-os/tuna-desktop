//! Screenshots (#61): GNOME Shell's `org.gnome.Shell.Screenshot`.
//!
//! xdg-desktop-portal-gnome's Screenshot portal (and the quick-settings
//! button) call this interface, so screenshots work the GNOME way with
//! the stock portal, as niri does it. The D-Bus side runs on its own
//! thread and hands each request to the event loop over a calloop
//! channel; the loop renders the scene offscreen, saves a PNG, and
//! answers. In the nested preview the host's GNOME Shell owns the name,
//! so this service stays down there.

use crate::workspace_policy::{output_of, OutputBounds};
use smithay::utils::{Logical, Rectangle};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// Bus name and object GNOME Shell serves.
pub const NAME: &str = "org.gnome.Shell.Screenshot";
pub const PATH: &str = "/org/gnome/Shell/Screenshot";
/// Longest a caller waits for the frame.
const DEADLINE: Duration = Duration::from_secs(10);

/// One request from D-Bus.
pub enum Request {
    /// The screen or the focused window, saved where asked (empty:
    /// GNOME's default).
    Shot {
        filename: PathBuf,
        /// The focused window alone (`ScreenshotWindow`), not the screen.
        window: bool,
        flash: bool,
        reply: mpsc::Sender<Option<PathBuf>>,
    },
    /// Every window of the screenshot UI's window selector, each saved
    /// into `directory` (Tuna Desktop's `ScreenshotWindows`).
    Windows {
        directory: PathBuf,
        reply: mpsc::Sender<Vec<WindowShot>>,
    },
    /// Every output's picture for the screenshot UI's frozen screen and
    /// its per-monitor screen selectors, each saved into `directory`
    /// (Tuna Desktop's `ScreenshotOutputs`).
    Outputs {
        directory: PathBuf,
        reply: mpsc::Sender<Vec<OutputShot>>,
    },
    /// Authorized screenshot feedback without a new capture (the shell UI).
    Flash {
        area: [i32; 4],
        reply: mpsc::Sender<bool>,
    },
}

/// One window of GNOME's screenshot window selector: the window, where
/// its preview sits (logical pixels local to `output`, laid out as GNOME's
/// `UIWindowSelectorLayout` does) and its picture at full size.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowShot {
    pub id: u64,
    pub title: String,
    pub focused: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// The connector of the output whose selector it is in.
    pub output: String,
    pub path: PathBuf,
}

/// One output as the screenshot UI freezes it: GNOME's stage screenshot
/// (`screenshot_stage_to_content`) cut along one `UIMonitorBin`. The
/// rectangle is in global logical pixels; the picture holds the output's
/// own pixels, rendered at its scale.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputShot {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub primary: bool,
    pub path: PathBuf,
    /// The same picture with the pointer in it: only for the output the
    /// pointer is on, and only while the pointer is drawn.
    pub pointer_path: Option<PathBuf>,
}

/// Which of `outputs` (global logical `[x, y, width, height]`) holds the pointer
/// at `(x, y)`. The far edges are outside, so on the edge two outputs
/// share the pointer is on one of them only.
pub fn pointer_output(outputs: &[[i32; 4]], (x, y): (f64, f64)) -> Option<usize> {
    let within = |at: f64, start: i32, length: i32| {
        at >= f64::from(start) && at < f64::from(start) + f64::from(length)
    };
    outputs
        .iter()
        .position(|&[ox, oy, w, h]| within(x, ox, w) && within(y, oy, h))
}

/// GNOME's window selector container margins
/// (`.screenshot-ui-window-selector-window-container`): 100px, and 200px
/// at the bottom of the primary monitor to leave room for the panel.
pub const SELECTOR_MARGIN: i32 = 100;
pub const SELECTOR_MARGIN_BOTTOM: i32 = 200;

/// Where the window selector lays windows out on a `width` x `height`
/// output (logical pixels): `(x, y, width, height)`. Only the `primary`
/// output, which has the panel, gets the larger bottom margin.
pub fn selector_area(width: i32, height: i32, primary: bool) -> (i32, i32, i32, i32) {
    let bottom = if primary {
        SELECTOR_MARGIN_BOTTOM
    } else {
        SELECTOR_MARGIN
    };
    (
        SELECTOR_MARGIN,
        SELECTOR_MARGIN,
        (width - 2 * SELECTOR_MARGIN).max(1),
        (height - SELECTOR_MARGIN - bottom).max(1),
    )
}

/// The window selector's slots, one selector per monitor (screenshot.js
/// `_rebuildMonitorBins`): each window goes to the output it overlaps
/// most ([`output_of`]; `window.get_monitor()`) and is spread with that
/// output's other windows inside its own size and work area. Answers
/// `(index into outputs, window, slot)`, the slot local to that output.
/// `windows` are in global logical pixels, in GNOME's stable order.
pub fn selector_slots(
    outputs: &[OutputBounds],
    windows: &[(u64, Rectangle<i32, Logical>)],
) -> Vec<(usize, u64, Rectangle<i32, Logical>)> {
    selector_slots_with_primary(outputs, windows, |_| false)
}

/// [`selector_slots`], with the windows `on_primary` names on the primary
/// wherever their rectangles are: scroll mode's columns and their dialogs.
pub(crate) fn selector_slots_with_primary(
    outputs: &[OutputBounds],
    windows: &[(u64, Rectangle<i32, Logical>)],
    on_primary: impl Fn(u64) -> bool,
) -> Vec<(usize, u64, Rectangle<i32, Logical>)> {
    let mut members = vec![Vec::new(); outputs.len()];
    for &(id, geo) in windows {
        let primary = outputs.iter().find(|o| o.primary && on_primary(id));
        let Some(output) =
            primary.or_else(|| output_of((geo.loc.x, geo.loc.y, geo.size.w, geo.size.h), outputs))
        else {
            continue;
        };
        let Some(index) = outputs.iter().position(|o| std::ptr::eq(o, output)) else {
            continue;
        };
        let local = Rectangle::new(
            (geo.loc.x - output.x, geo.loc.y - output.y).into(),
            geo.size,
        );
        members[index].push((id, local));
    }
    let top = crate::windows::WORK_AREA_TOP;
    let mut slots = Vec::new();
    for (index, (output, windows)) in outputs.iter().zip(members).enumerate() {
        let (width, height) = (output.width, output.height);
        let workarea = Rectangle::new((0, top).into(), (width, (height - top).max(1)).into());
        let (x, y, w, h) = selector_area(width, height, output.primary);
        let placed = crate::overview::window_slots_spaced(
            workarea,
            height,
            Rectangle::new((x, y).into(), (w, h).into()),
            &windows,
            crate::overview::SELECTOR_SPACING,
        );
        slots.extend(placed.into_iter().map(|(id, rect, _)| (index, id, rect)));
    }
    slots
}

struct Service {
    authority: crate::capture_security::Authority,
    to_loop: calloop::channel::Sender<Request>,
}

/// Tuna Desktop's own addition on the same object: the screenshot UI's window
/// selector needs every window's picture, and its per-monitor screen
/// selectors every output's, which GNOME Shell takes in-process
/// (`paint_to_content`, `screenshot_stage_to_content`) and never writes
/// anywhere. Only the supervised shell, GNOME Shell's in-process role, may
/// call it ([`admit_shell`]), and the pictures go only to the compositor's
/// private runtime directories ([`WINDOWS_DIR`], [`OUTPUTS_DIR`]), the
/// shell's stand-in for GNOME's in-memory content.
struct WindowsService {
    authority: crate::capture_security::Authority,
    to_loop: calloop::channel::Sender<Request>,
    /// The compositor's `$XDG_RUNTIME_DIR`, read once at start.
    runtime_dir: Option<PathBuf>,
}

/// One window as `ScreenshotWindows` answers it: id, title, focused,
/// x, y, width, height (the slot, local to the output), output, path.
pub type WindowShotReply = (u64, String, bool, i32, i32, i32, i32, String, String);

/// One output as `ScreenshotOutputs` answers it: name, x, y, width,
/// height (global logical pixels), scale, primary, path, and the path of
/// the picture with the pointer in it (empty when there is none).
pub type OutputShotReply = (String, i32, i32, i32, i32, f64, bool, String, String);

#[zbus::interface(name = "org.tuna.Screenshot")]
impl WindowsService {
    /// `(directory) -> a(tsbiiiiss)`: the active workspace's windows,
    /// each saved as a PNG into `directory`, with their selector slots and
    /// the output each slot is on.
    async fn screenshot_windows(
        &self,
        directory: String,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<Vec<WindowShotReply>> {
        self.authority.unlocked()?;
        let (_, caller) = self.authority.authenticate_caller(conn, &header).await?;
        admit_shell(caller, crate::lockdown::read_save_to_disk_key)?;
        let directory = runtime_subdirectory(
            Path::new(&directory),
            self.runtime_dir.as_deref(),
            WINDOWS_DIR,
        )?;
        self.authority.unlocked()?;
        let (reply, answer) = mpsc::channel();
        self.to_loop
            .send(Request::Windows { directory, reply })
            .map_err(|_| zbus::fdo::Error::Failed("compositor gone".into()))?;
        let shots = answer
            .recv_timeout(DEADLINE)
            .map_err(|_| zbus::fdo::Error::Failed("window screenshots failed".into()))?;
        Ok(shots
            .into_iter()
            .map(|s| {
                (
                    s.id,
                    s.title,
                    s.focused,
                    s.x,
                    s.y,
                    s.width,
                    s.height,
                    s.output,
                    s.path.to_string_lossy().into_owned(),
                )
            })
            .collect())
    }

    /// `(directory) -> a(siiiidbss)`: every output's current picture, each
    /// saved as a PNG at the output's own scale into `directory`, which
    /// must be `$XDG_RUNTIME_DIR/`[`OUTPUTS_DIR`], with its logical
    /// rectangle and whether it is the primary. The output the pointer is
    /// on is saved a second time with the pointer in it, for the UI's Show
    /// Pointer; the last path is empty for the others, and for all of them
    /// while the pointer is not drawn. The screenshot UI freezes
    /// each monitor with it, as GNOME 51's stage screenshot. Only the
    /// supervised shell, only while unlocked ([`admit_shell`]).
    async fn screenshot_outputs(
        &self,
        directory: String,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<Vec<OutputShotReply>> {
        self.authority.unlocked()?;
        let (_, caller) = self.authority.authenticate_caller(conn, &header).await?;
        admit_shell(caller, crate::lockdown::read_save_to_disk_key)?;
        let directory = runtime_subdirectory(
            Path::new(&directory),
            self.runtime_dir.as_deref(),
            OUTPUTS_DIR,
        )?;
        self.authority.unlocked()?;
        let (reply, answer) = mpsc::channel();
        self.to_loop
            .send(Request::Outputs { directory, reply })
            .map_err(|_| zbus::fdo::Error::Failed("compositor gone".into()))?;
        let shots = answer
            .recv_timeout(DEADLINE)
            .map_err(|_| zbus::fdo::Error::Failed("output screenshots failed".into()))?;
        Ok(shots
            .into_iter()
            .map(|s| {
                (
                    s.name,
                    s.x,
                    s.y,
                    s.width,
                    s.height,
                    s.scale,
                    s.primary,
                    s.path.to_string_lossy().into_owned(),
                    s.pointer_path
                        .map(|path| path.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
            })
            .collect())
    }
}

#[zbus::interface(name = "org.gnome.Shell.Screenshot")]
impl Service {
    /// `() -> (success, uri)`: the shell's screenshot UI, for an app whose
    /// portal request is `interactive`. As GNOME 51's
    /// `InteractiveScreenshotAsync`, the caller is checked, the user's own
    /// Capture is the consent, and closing the UI answers `(false, "")`.
    /// There is no deadline: the user may take their time. The save-to-disk
    /// lockdown is the UI's (`_storeScreenshot`): no file, so no URI.
    async fn interactive_screenshot(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<(bool, String)> {
        self.authority.authenticate(conn, &header).await?;
        let failed = (false, String::new());
        if self.authority.unlocked().is_err() {
            return Ok(failed);
        }
        let answer = match self.authority.shell_owner(conn).await {
            Some(shell) => shell_screenshot_ui(conn, &shell).await,
            None => Err(zbus::Error::Failure("no supervised shell".into())),
        };
        match answer {
            // A lock while the UI was open: nothing is handed out.
            Ok((true, uri)) if !uri.is_empty() && self.authority.unlocked().is_ok() => {
                Ok((true, uri))
            }
            Ok(_) => Ok(failed),
            Err(e) => {
                eprintln!("tuna-compositor: interactive screenshot: {e}");
                Ok(failed)
            }
        }
    }

    /// `() -> a{sv}` with `color`, `(ddd)`: the colour of the pixel the user
    /// clicks, each channel 0 to 1, for a portal `PickColor` request
    /// (GNOME 51's `PickColorAsync`). The caller is checked as for a
    /// screenshot, which GNOME does not do here. The click is the consent,
    /// there is no deadline, and the save-to-disk lockdown does not apply:
    /// nothing is saved.
    async fn pick_color(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<HashMap<&'static str, zbus::Variant<'static>>, PickColorError> {
        self.authority.authenticate(conn, &header).await?;
        self.authority
            .unlocked()
            .map_err(|_| zbus::fdo::Error::Failed("session locked".into()))?;
        let Some(shell) = self.authority.shell_owner(conn).await else {
            return Err(zbus::fdo::Error::Failed("no supervised shell".into()).into());
        };
        let answer = shell_color_picker(conn, &shell).await.map_err(|e| {
            eprintln!("tuna-compositor: color picker: {e}");
            zbus::fdo::Error::Failed("the color picker failed".into())
        })?;
        // A lock while picking: nothing is handed out.
        if self.authority.unlocked().is_err() {
            return Err(PickColorError::Cancelled);
        }
        let color = picked_color(answer)?;
        Ok(HashMap::from([("color", zbus::Variant::from(color))]))
    }

    async fn flash_area(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        self.authority.authenticate(conn, &header).await?;
        self.authority
            .unlocked()
            .map_err(|_| zbus::fdo::Error::Failed("session locked".into()))?;
        let (reply, answer) = mpsc::channel();
        self.to_loop
            .send(Request::Flash {
                area: [x, y, width, height],
                reply,
            })
            .map_err(|_| zbus::fdo::Error::Failed("compositor gone".into()))?;
        match answer.recv_timeout(DEADLINE) {
            Ok(true) => Ok(()),
            _ => Err(zbus::fdo::Error::Failed(
                "invalid area or unavailable feedback".into(),
            )),
        }
    }

    /// GNOME Shell's signature: `(include_cursor, flash, filename) ->
    /// (success, filename_used)`.
    async fn screenshot(
        &self,
        _include_cursor: bool,
        flash: bool,
        filename: String,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<(bool, String)> {
        let (_, caller) = self.authority.authenticate_caller(conn, &header).await?;
        refuse_without_disk(caller, crate::lockdown::read_save_to_disk_key)?;
        if self.authority.unlocked().is_err() {
            return Ok((false, String::new()));
        }
        self.request(filename, false, flash)
    }

    /// `(include_frame, include_cursor, flash, filename)`: the focused
    /// window. Tuna Desktop windows draw their own frames, so it is always in.
    async fn screenshot_window(
        &self,
        _include_frame: bool,
        _include_cursor: bool,
        flash: bool,
        filename: String,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<(bool, String)> {
        let (_, caller) = self.authority.authenticate_caller(conn, &header).await?;
        refuse_without_disk(caller, crate::lockdown::read_save_to_disk_key)?;
        if self.authority.unlocked().is_err() {
            return Ok((false, String::new()));
        }
        self.request(filename, true, flash)
    }
}

/// Why `PickColor` gave no colour.
#[derive(Debug)]
enum PickColorError {
    /// The user cancelled, or a lock did: `G_IO_ERROR_CANCELLED`, which
    /// GDBus sends under this name, and which the portal backend reports as
    /// a cancelled request. Any other error it reports as a failure.
    Cancelled,
    Other(zbus::fdo::Error),
}

impl From<zbus::fdo::Error> for PickColorError {
    fn from(error: zbus::fdo::Error) -> Self {
        Self::Other(error)
    }
}

impl zbus::DBusError for PickColorError {
    fn create_reply(&self, call: &zbus::message::Header<'_>) -> zbus::Result<zbus::Message> {
        match self {
            Self::Cancelled => {
                zbus::Message::error(call, self.name()).build(&(self.description().unwrap_or(""),))
            }
            Self::Other(error) => error.create_reply(call),
        }
    }

    fn name(&self) -> zbus::names::ErrorName<'_> {
        match self {
            Self::Cancelled => zbus::names::ErrorName::from_static_str_unchecked(
                "org.gtk.GDBus.UnmappedGError.Quark._g_2dio_2derror_2dquark.Code19",
            ),
            Self::Other(error) => error.name(),
        }
    }

    fn description(&self) -> Option<&str> {
        match self {
            Self::Cancelled => Some("Operation was cancelled"),
            Self::Other(error) => error.description(),
        }
    }
}

/// The colour in the shell's `(success, r, g, b)` answer.
fn picked_color(
    (success, r, g, b): (bool, f64, f64, f64),
) -> Result<(f64, f64, f64), PickColorError> {
    if !success {
        return Err(PickColorError::Cancelled);
    }
    // A NaN is in no range.
    if ![r, g, b].iter().all(|c| (0.0..=1.0).contains(c)) {
        return Err(zbus::fdo::Error::Failed("the color picker gave no color".into()).into());
    }
    Ok((r, g, b))
}

/// Show the colour picker of `shell`, a unique name the supervised shell
/// declared, and wait for the user.
async fn shell_color_picker(
    conn: &zbus::Connection,
    shell: &str,
) -> zbus::Result<(bool, f64, f64, f64)> {
    use tuna_shell_control::screenshot_ui::{INTERFACE, PATH, PICK_COLOR};
    conn.call_method(Some(shell), PATH, Some(INTERFACE), PICK_COLOR, &())
        .await?
        .body()
        .deserialize()
}

/// Show the screenshot UI of `shell`, a unique name the supervised shell
/// declared, and wait for the user.
async fn shell_screenshot_ui(conn: &zbus::Connection, shell: &str) -> zbus::Result<(bool, String)> {
    use tuna_shell_control::screenshot_ui::{INTERACTIVE_SCREENSHOT, INTERFACE, PATH};
    conn.call_method(
        Some(shell),
        PATH,
        Some(INTERFACE),
        INTERACTIVE_SCREENSHOT,
        &(),
    )
    .await?
    .body()
    .deserialize()
}

/// Administrative lockdown (#357): GNOME 51's `screenshot.js`
/// `_createScreenshot` answers `Screenshot`, `ScreenshotWindow` and
/// `ScreenshotArea` with "Saving to disk is disabled" while
/// `org.gnome.desktop.lockdown disable-save-to-disk` is set. Its own
/// screenshot UI and keys are in-process there and keep working
/// clipboard-only; the supervised shell is that in-process role here
/// (it enforces the clipboard-only rule itself), so only the portal —
/// GNOME's external D-Bus caller — is refused. An unreadable key reads
/// GNOME's default (allowed), the lockdown module's refresh rule.
pub fn refuse_without_disk(
    caller: crate::capture_security::CaptureCaller,
    save_to_disk_disabled: impl FnOnce() -> Option<bool>,
) -> zbus::fdo::Result<()> {
    if caller == crate::capture_security::CaptureCaller::Portal
        && save_to_disk_disabled() == Some(true)
    {
        return Err(zbus::fdo::Error::AccessDenied(
            "Saving to disk is disabled".into(),
        ));
    }
    Ok(())
}

/// Who may call `ScreenshotWindows` and `ScreenshotOutputs`. GNOME 51's
/// `screenshot.js` `_createScreenshot` checks `disable-save-to-disk`
/// before its caller allowlist, so a portal call under lockdown gets
/// GNOME's lockdown error first ([`refuse_without_disk`]). Then only the
/// supervised shell passes: GNOME's window selector and the stage
/// screenshot its UI freezes are in-process, with no D-Bus caller. The
/// shell itself keeps working under lockdown, clipboard-only, as GNOME's
/// in-process UI does.
pub fn admit_shell(
    caller: crate::capture_security::CaptureCaller,
    save_to_disk_disabled: impl FnOnce() -> Option<bool>,
) -> zbus::fdo::Result<()> {
    refuse_without_disk(caller, save_to_disk_disabled)?;
    if caller != crate::capture_security::CaptureCaller::Shell {
        return Err(crate::capture_security::denied(
            "the screenshot UI's pictures are the supervised shell's",
        ));
    }
    Ok(())
}

/// The only directory `ScreenshotWindows` writes to, under
/// `$XDG_RUNTIME_DIR` (the shell's `screenshot_ui.rs` asks for the same).
pub const WINDOWS_DIR: &str = "tuna-screenshot-windows";

/// The only directory `ScreenshotOutputs` writes to, likewise.
pub const OUTPUTS_DIR: &str = "tuna-screenshot-outputs";

/// `requested` when it is exactly `runtime_dir`/`name`: a private
/// per-session tmpfs directory, never a persistent location on disk.
/// Paths are compared by component, so `..` or another directory fails.
pub fn runtime_subdirectory(
    requested: &Path,
    runtime_dir: Option<&Path>,
    name: &str,
) -> zbus::fdo::Result<PathBuf> {
    let expected = runtime_dir
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .ok_or_else(|| zbus::fdo::Error::Failed("XDG_RUNTIME_DIR is unset".into()))?;
    if requested != expected {
        return Err(zbus::fdo::Error::InvalidArgs(format!(
            "directory must be {}",
            expected.display()
        )));
    }
    Ok(expected)
}

/// Create `directory` mode 0700 when missing and check it is a real
/// directory (not a symlink) the compositor's user owns and nobody else
/// can enter, so captures cannot be redirected out of it.
pub fn private_directory(directory: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    match std::fs::DirBuilder::new().mode(0o700).create(directory) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = std::fs::symlink_metadata(directory)?;
    if !meta.file_type().is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "screenshot directory is not private",
        ));
    }
    Ok(())
}

impl Service {
    fn request(
        &self,
        filename: String,
        window: bool,
        flash: bool,
    ) -> zbus::fdo::Result<(bool, String)> {
        let (reply, answer) = mpsc::channel();
        self.to_loop
            .send(Request::Shot {
                filename: PathBuf::from(filename),
                window,
                flash,
                reply,
            })
            .map_err(|_| zbus::fdo::Error::Failed("compositor gone".into()))?;
        match answer.recv_timeout(DEADLINE) {
            Ok(Some(path)) => Ok((true, path.to_string_lossy().into_owned())),
            // Capture rechecks lock at frame delivery. A lock arriving after
            // admission (or another normal capture failure) returns the same
            // documented failure tuple, without exposing a filename.
            _ => Ok((false, String::new())),
        }
    }
}

/// Serve the interface on the session bus from a thread. Returns the
/// receiving end for the event loop; the thread ends quietly when there
/// is no bus or the name is taken (a real GNOME Shell is running).
pub fn start(authority: crate::capture_security::Authority) -> calloop::channel::Channel<Request> {
    let (to_loop, from_dbus) = calloop::channel::channel();
    let _ = std::thread::Builder::new()
        .name("tuna-screenshot".into())
        .spawn(move || {
            let conn = match zbus::block_on(
                zbus::connection::Builder::session()
                    .serve_at(
                        PATH,
                        Service {
                            authority: authority.clone(),
                            to_loop: to_loop.clone(),
                        },
                    )
                    .serve_at(
                        PATH,
                        WindowsService {
                            to_loop,
                            authority,
                            runtime_dir: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
                        },
                    )
                    .build(),
            ) {
                Ok(conn) => conn,
                Err(e) => {
                    eprintln!("tuna-compositor: screenshot service: no session bus: {e}");
                    return;
                }
            };
            let flags = zbus::fdo::RequestNameFlags::DO_NOT_QUEUE;
            match zbus::block_on(conn.request_name_with_flags(NAME, flags)) {
                Ok(zbus::fdo::RequestNameReply::PrimaryOwner) => {
                    eprintln!("tuna-compositor: screenshot service on {NAME}");
                    // zbus's runtime keeps serving the connection in the
                    // background while this thread parks; keep it alive.
                    loop {
                        std::thread::park();
                    }
                }
                _ => eprintln!("tuna-compositor: {NAME} is taken; screenshot service off"),
            }
        });
    from_dbus
}

/// Where GNOME saves a screenshot: `~/Pictures/Screenshots/Screenshot
/// From YYYY-MM-DD HH-MM-SS.png` (XDG pictures dir when known).
pub fn default_path(now: &jiff_like::Stamp) -> Option<PathBuf> {
    let pictures = std::env::var_os("XDG_PICTURES_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Pictures")))?;
    Some(
        pictures
            .join("Screenshots")
            .join(format!("Screenshot From {}.png", now.0)),
    )
}

/// The requested filename when absolute, else GNOME's default.
pub fn target_path(requested: &Path, now: &jiff_like::Stamp) -> Option<PathBuf> {
    if requested.is_absolute() {
        return Some(requested.to_owned());
    }
    default_path(now)
}

/// A local wall-clock stamp, `YYYY-MM-DD HH-MM-SS` (no time crate here).
pub mod jiff_like {
    pub struct Stamp(pub String);

    impl Stamp {
        /// Now, via `date` for the local zone; UTC seconds as a fallback.
        pub fn now() -> Self {
            let out = std::process::Command::new("date")
                .arg("+%Y-%m-%d %H-%M-%S")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_owned());
            Self(out.unwrap_or_else(|| {
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                format!("{secs}")
            }))
        }
    }
}

/// Encode capture-target RGBA8 rows (top-down, BT.709 primaries and
/// gamma 2.2) as a PNG at `path`, creating its dir.
pub fn save_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    // Capture rendering uses Mutter 51's SDR target, not the monitor's
    // ICC/HDR state. Its transfer function is gamma 2.2, not piecewise
    // sRGB: describe the actual encoding with gAMA/cHRM, never sRGB/iCCP.
    encoder.set_source_gamma(png::ScaledFloat::from_scaled(45455));
    encoder.set_source_chromaticities(png::SourceChromaticities::new(
        (0.3127, 0.3290),
        (0.6400, 0.3300),
        (0.3000, 0.6000),
        (0.1500, 0.0600),
    ));
    let mut writer = encoder
        .write_header()
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| std::io::Error::other(e.to_string()))
}

pub struct PngJob {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl PngJob {
    /// Whether the picture's file can be created, creating it empty. GNOME
    /// opens the file before it flashes, so a screenshot that has nowhere to
    /// go fails at once and never flashes.
    pub fn create_file(&self) -> bool {
        self.path
            .parent()
            .is_none_or(|dir| std::fs::create_dir_all(dir).is_ok())
            && std::fs::File::create(&self.path).is_ok()
    }

    fn save(self) -> bool {
        let saved = save_png(&self.path, self.width, self.height, &self.rgba).is_ok();
        if !saved {
            let _ = std::fs::remove_file(&self.path);
        }
        saved
    }
}

/// A flashing screenshot's reply, held until the flash ends and the worker
/// has saved the picture.
pub struct PendingReply {
    pub deadline: Duration,
    pub reply: mpsc::Sender<Option<PathBuf>>,
    pub saved: mpsc::Receiver<Option<PathBuf>>,
}

impl PendingReply {
    /// Sends the reply once the flash is over (or `ended` early) and the
    /// save has finished; true when it was sent.
    pub fn settle(&mut self, now: Duration, ended: bool) -> bool {
        if !ended && now < self.deadline {
            return false;
        }
        match self.saved.try_recv() {
            Err(mpsc::TryRecvError::Empty) => false,
            saved => {
                let _ = self.reply.send(saved.ok().flatten());
                true
            }
        }
    }
}

/// Encode every job on worker threads, then hand `done` each item with
/// whether each of its jobs was saved. Keeps PNG encoding off the event loop.
pub fn save_in_background<T: Send + 'static>(
    items: Vec<(T, Vec<PngJob>)>,
    done: impl FnOnce(Vec<(T, Vec<bool>)>) + Send + 'static,
) {
    std::thread::spawn(move || {
        let saved = std::thread::scope(|scope| {
            let workers: Vec<_> = items
                .into_iter()
                .map(|(item, jobs)| {
                    scope.spawn(move || {
                        let flags = jobs.into_iter().map(PngJob::save).collect();
                        (item, flags)
                    })
                })
                .collect();
            workers
                .into_iter()
                .filter_map(|worker| worker.join().ok())
                .collect()
        });
        done(saved);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_past_the_primary_stays_in_the_primarys_selector() {
        let output = |x, primary| OutputBounds {
            x,
            y: 0,
            width: 1280,
            height: 800,
            primary,
        };
        let outputs = [output(0, true), output(1280, false)];
        let windows = [(7, Rectangle::new((1400, 48).into(), (600, 700).into()))];
        assert_eq!(selector_slots(&outputs, &windows)[0].0, 1);
        let slots = selector_slots_with_primary(&outputs, &windows, |id| id == 7);
        assert_eq!(slots[0].0, 0, "{slots:?}");
    }

    #[test]
    fn paths_follow_gnome() {
        let stamp = jiff_like::Stamp("2026-10-01 17-50-00".into());
        assert_eq!(
            target_path(Path::new("/tmp/x.png"), &stamp),
            Some(PathBuf::from("/tmp/x.png"))
        );
        std::env::set_var("XDG_PICTURES_DIR", "/home/u/Pictures");
        assert_eq!(
            target_path(Path::new(""), &stamp),
            Some(PathBuf::from(
                "/home/u/Pictures/Screenshots/Screenshot From 2026-10-01 17-50-00.png"
            ))
        );
    }

    #[test]
    fn the_window_selector_leaves_room_for_the_panel() {
        assert_eq!(selector_area(1280, 800, true), (100, 100, 1080, 500));
        assert_eq!(selector_area(1280, 800, false), (100, 100, 1080, 600));
        assert_eq!(selector_area(100, 100, true), (100, 100, 1, 1));
    }

    /// A 1920x1080 primary and, lower on its right, a scale-2 output of
    /// 960x540 logical pixels.
    fn selector_outputs() -> [OutputBounds; 2] {
        let output = |x, y, width, height, primary| OutputBounds {
            x,
            y,
            width,
            height,
            primary,
        };
        [
            output(0, 0, 1920, 1080, true),
            output(1920, 200, 960, 540, false),
        ]
    }

    fn window(id: u64, x: i32, y: i32) -> (u64, Rectangle<i32, Logical>) {
        (id, Rectangle::new((x, y).into(), (360, 240).into()))
    }

    fn centre(r: Rectangle<i32, Logical>) -> (i32, i32) {
        (r.loc.x + r.size.w / 2, r.loc.y + r.size.h / 2)
    }

    #[test]
    fn each_monitor_spreads_its_own_windows_in_its_own_pixels() {
        // One window on each output, listed secondary first.
        let slots = selector_slots(
            &selector_outputs(),
            &[window(1, 2200, 300), window(2, 100, 100)],
        );
        let of = |id| *slots.iter().find(|s| s.1 == id).unwrap();
        assert_eq!((of(1).0, of(2).0), (1, 0));
        // Alone in its selector, a window sits in the middle of the
        // container: 100px all round on the secondary, 200px below on the
        // primary.
        let near = |a: (i32, i32), b: (i32, i32)| (a.0 - b.0).abs() <= 1 && (a.1 - b.1).abs() <= 1;
        assert!(near(centre(of(1).2), (480, 270)), "{slots:?}");
        assert!(near(centre(of(2).2), (960, 490)), "{slots:?}");
    }

    #[test]
    fn a_window_over_two_monitors_is_in_one_selector_only() {
        let outputs = selector_outputs();
        // 100px on the primary, 260px on the secondary.
        let slots = selector_slots(&outputs, &[window(1, 1820, 300)]);
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].0, 1);
        // 260px on the primary.
        let slots = selector_slots(&outputs, &[window(1, 1660, 300)]);
        assert_eq!(slots[0].0, 0);
    }

    #[test]
    fn a_monitor_without_windows_has_an_empty_selector() {
        let slots = selector_slots(&selector_outputs(), &[window(1, 2000, 300)]);
        assert!(slots.iter().all(|s| s.0 == 1), "{slots:?}");
        assert_eq!(slots.len(), 1);
        assert!(selector_slots(&selector_outputs(), &[]).is_empty());
        assert!(selector_slots(&[], &[window(1, 0, 0)]).is_empty());
    }

    #[test]
    fn the_pointer_is_on_the_one_output_that_contains_it() {
        // Side by side, the second one shorter, left of a gap.
        let outputs = [[-1024, 0, 1024, 768], [0, 0, 800, 600], [900, 0, 800, 600]];
        assert_eq!(pointer_output(&outputs, (-1024.0, 0.0)), Some(0));
        assert_eq!(pointer_output(&outputs, (400.5, 599.9)), Some(1));
        // The shared edge belongs to the output it starts, not to both.
        assert_eq!(pointer_output(&outputs, (-0.1, 10.0)), Some(0));
        assert_eq!(pointer_output(&outputs, (0.0, 10.0)), Some(1));
        // Below the shorter output, in the gap and past the last edge.
        for outside in [(400.0, 600.0), (850.0, 10.0), (1700.0, 10.0)] {
            assert_eq!(pointer_output(&outputs, outside), None, "{outside:?}");
        }
        assert_eq!(pointer_output(&[], (0.0, 0.0)), None);
    }

    #[test]
    fn save_to_disk_lockdown_refuses_only_the_portal() {
        use crate::capture_security::CaptureCaller;
        // Denied: the portal (GNOME's external caller) gets GNOME's error.
        let err = refuse_without_disk(CaptureCaller::Portal, || Some(true)).unwrap_err();
        assert!(
            err.to_string().contains("Saving to disk is disabled"),
            "{err}"
        );
        // Allowed, or unreadable (GNOME default): the portal passes.
        assert!(refuse_without_disk(CaptureCaller::Portal, || Some(false)).is_ok());
        assert!(refuse_without_disk(CaptureCaller::Portal, || None).is_ok());
        // The shell is GNOME Shell's in-process role: never refused here
        // (it keeps captures on the clipboard itself), never even reads.
        assert!(refuse_without_disk(CaptureCaller::Shell, || panic!("no read")).is_ok());
    }

    #[test]
    fn screenshot_ui_pictures_are_the_shells_alone_and_honour_save_to_disk_lockdown() {
        use crate::capture_security::CaptureCaller;
        // The shell: GNOME's in-process UI, never refused, never reads.
        assert!(admit_shell(CaptureCaller::Shell, || panic!("no read")).is_ok());
        // The portal under lockdown: GNOME's lockdown error comes first.
        let err = admit_shell(CaptureCaller::Portal, || Some(true)).unwrap_err();
        assert!(
            err.to_string().contains("Saving to disk is disabled"),
            "{err}"
        );
        // The portal otherwise: refused, it is not the screenshot UI.
        for lockdown in [Some(false), None] {
            let err = admit_shell(CaptureCaller::Portal, || lockdown).unwrap_err();
            assert!(matches!(err, zbus::fdo::Error::AccessDenied(_)), "{err}");
        }
    }

    #[test]
    fn screenshot_ui_pictures_go_only_to_their_private_runtime_directories() {
        let run = Path::new("/run/user/1000");
        for (name, other) in [(WINDOWS_DIR, OUTPUTS_DIR), (OUTPUTS_DIR, WINDOWS_DIR)] {
            let own = run.join(name);
            assert_eq!(runtime_subdirectory(&own, Some(run), name).unwrap(), own);
            for requested in [
                PathBuf::from("/home/u/Pictures"),
                run.to_owned(),
                own.join("sub"),
                own.join(".."),
                run.join("other/..").join(name),
                run.join(other),
                Path::new("/run/user/1001").join(name),
                PathBuf::from(name),
                PathBuf::new(),
            ] {
                assert!(
                    runtime_subdirectory(&requested, Some(run), name).is_err(),
                    "{} accepted",
                    requested.display()
                );
            }
            // No (or a relative) runtime directory: nowhere is allowed.
            assert!(runtime_subdirectory(&own, None, name).is_err());
            let relative = Path::new("run");
            assert!(runtime_subdirectory(&relative.join(name), Some(relative), name).is_err());
        }
    }

    #[test]
    fn screenshot_directories_are_private_and_never_symlinks() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(WINDOWS_DIR);
        private_directory(&dir).unwrap();
        let meta = std::fs::symlink_metadata(&dir).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        // Reused as is.
        private_directory(&dir).unwrap();
        // Opened to others: refused, not silently reused.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_directory(&dir).is_err());
        // A planted symlink to a private directory elsewhere: refused.
        let elsewhere = root.path().join("Pictures");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        assert!(private_directory(&link).is_err());
        // A plain file in its place: refused.
        let file = root.path().join("file");
        std::fs::write(&file, b"").unwrap();
        assert!(private_directory(&file).is_err());
    }

    #[test]
    fn screenshot_windows_over_the_bus_admits_only_the_shell_into_its_directory() {
        over_the_bus_only_the_shell_reaches("ScreenshotWindows", WINDOWS_DIR, OUTPUTS_DIR);
    }

    #[test]
    fn screenshot_outputs_over_the_bus_admits_only_the_shell_into_its_directory() {
        over_the_bus_only_the_shell_reaches("ScreenshotOutputs", OUTPUTS_DIR, WINDOWS_DIR);
    }

    struct Bus(std::process::Child);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A private session bus and its address; dropping it stops the bus.
    fn private_bus() -> (Bus, String) {
        use std::io::BufRead;
        use std::process::{Command, Stdio};
        let mut daemon = Bus(Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("private test bus starts"));
        let mut address = String::new();
        std::io::BufReader::new(daemon.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        (daemon, address.trim().to_owned())
    }

    /// The shell's screenshot UI for the test below: counts its openings
    /// and answers what the test queued, after an optional lock.
    struct FakeUi {
        opened: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        answer: (bool, String),
        lock_first: Option<crate::capture_security::Authority>,
    }

    #[zbus::interface(name = "org.tuna.Shell.ScreenshotUi")]
    impl FakeUi {
        fn interactive_screenshot(&self) -> (bool, String) {
            self.opened
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(authority) = &self.lock_first {
                authority.publish(true, std::iter::empty());
            }
            self.answer.clone()
        }
    }

    /// The shell's colour picker for the test below, likewise.
    struct FakePicker {
        opened: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        answer: (bool, f64, f64, f64),
        lock_first: Option<crate::capture_security::Authority>,
    }

    #[zbus::interface(name = "org.tuna.Shell.ScreenshotUi")]
    impl FakePicker {
        fn pick_color(&self) -> (bool, f64, f64, f64) {
            self.opened
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(authority) = &self.lock_first {
                authority.publish(true, std::iter::empty());
            }
            self.answer
        }
    }

    /// `PickColor` over a private bus: which callers reach the supervised
    /// shell's picker, and what each of its answers becomes.
    #[test]
    fn pick_color_opens_only_the_supervised_shells_picker_for_admitted_callers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tuna_shell_control::screenshot_ui::{PATH as UI_PATH, SHELL_NAME};

        let (_daemon, address) = private_bus();
        let builder = || {
            zbus::connection::Builder::address(address.as_str())
                .method_timeout(Duration::from_secs(5))
        };
        let authority = crate::capture_security::Authority::default();
        let (to_loop, _from_dbus) = calloop::channel::channel();
        let server = zbus::block_on(
            builder()
                .serve_at(
                    PATH,
                    Service {
                        authority: authority.clone(),
                        to_loop,
                    },
                )
                .build(),
        )
        .unwrap();
        let server_name = server.unique_name().unwrap().to_string();
        let caller = zbus::block_on(builder().build()).unwrap();
        let caller_name = caller.unique_name().unwrap().to_string();
        // The colour, or the error's D-Bus name.
        let call = || -> Result<(f64, f64, f64), String> {
            let reply = zbus::block_on(caller.call_method(
                Some(server_name.as_str()),
                PATH,
                Some(NAME),
                "PickColor",
                &(),
            ));
            match reply {
                Ok(reply) => {
                    let body = reply.body();
                    assert_eq!(body.signature().to_string(), "a{sv}");
                    let results: HashMap<String, zbus::OwnedVariant> = body.deserialize().unwrap();
                    assert_eq!(results.len(), 1);
                    let color = &results["color"];
                    assert_eq!(color.value_signature().to_string(), "(ddd)");
                    Ok(color.try_clone().unwrap().try_into().unwrap())
                }
                Err(zbus::Error::MethodError(name, _, _)) => Err(name.to_string()),
                Err(zbus::Error::FDO(error)) => Err(zbus::DBusError::name(&*error).to_string()),
                Err(other) => panic!("expected a D-Bus error, got {other:?}"),
            }
        };
        // What GDBus turns back into G_IO_ERROR_CANCELLED.
        let cancelled =
            Err("org.gtk.GDBus.UnmappedGError.Quark._g_2dio_2derror_2dquark.Code19".to_owned());
        let denied = Err("org.freedesktop.DBus.Error.AccessDenied".to_owned());
        let failed = Err("org.freedesktop.DBus.Error.Failed".to_owned());
        let blue = (0.0, 0.5, 1.0);
        let opened = std::sync::Arc::new(AtomicUsize::new(0));
        let shell = |answer, lock_first| {
            let conn = zbus::block_on(
                builder()
                    .serve_at(
                        UI_PATH,
                        FakePicker {
                            opened: opened.clone(),
                            answer,
                            lock_first,
                        },
                    )
                    .name(SHELL_NAME)
                    .build(),
            )
            .unwrap();
            let name = conn.unique_name().unwrap().to_string();
            (conn, name)
        };

        // No shell at all.
        authority.publish(false, [caller_name.as_str()]);
        assert_eq!(call(), failed);

        let (ui, ui_name) = shell((true, blue.0, blue.1, blue.2), None);
        // An unadmitted caller.
        authority.publish(false, [ui_name.as_str()]);
        assert_eq!(call(), denied);
        // An owner of the shell's name the shell never declared: not asked.
        authority.publish(false, [caller_name.as_str()]);
        assert_eq!(call(), failed);
        // Locked: refused, and no picker.
        authority.publish(true, [caller_name.as_str(), ui_name.as_str()]);
        assert_eq!(call(), failed);
        assert_eq!(opened.load(Ordering::SeqCst), 0);
        // Unlocked: the colour the user picked.
        authority.publish(false, [caller_name.as_str(), ui_name.as_str()]);
        assert_eq!(call(), Ok(blue));
        assert_eq!(opened.load(Ordering::SeqCst), 1);
        zbus::block_on(ui.close()).unwrap();

        for (answer, lock, expected) in [
            // The user pressed Escape.
            ((false, 0.0, 0.0, 0.0), false, &cancelled),
            // Locked before the picker answered: no colour is handed out.
            ((true, 0.0, 0.5, 1.0), true, &cancelled),
            // Not colours.
            ((true, 0.0, 0.5, 1.01), false, &failed),
            ((true, -0.01, 0.5, 1.0), false, &failed),
            ((true, 0.0, f64::NAN, 1.0), false, &failed),
            ((true, f64::INFINITY, 0.5, 1.0), false, &failed),
        ] {
            let (ui, ui_name) = shell(answer, lock.then(|| authority.clone()));
            authority.publish(false, [caller_name.as_str(), ui_name.as_str()]);
            assert_eq!(&call(), expected, "{answer:?}");
            zbus::block_on(ui.close()).unwrap();
        }
        assert_eq!(opened.load(Ordering::SeqCst), 7);
    }

    /// `InteractiveScreenshot` over a private bus: which callers reach the
    /// supervised shell's UI, and what they get back.
    #[test]
    fn interactive_screenshot_opens_only_the_supervised_shells_ui_for_admitted_callers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tuna_shell_control::screenshot_ui::{PATH as UI_PATH, SHELL_NAME};

        let (_daemon, address) = private_bus();
        let connect = || {
            zbus::block_on(
                zbus::connection::Builder::address(address.as_str())
                    .method_timeout(Duration::from_secs(5))
                    .build(),
            )
            .unwrap()
        };
        let authority = crate::capture_security::Authority::default();
        let (to_loop, _from_dbus) = calloop::channel::channel();
        let server = zbus::block_on(
            zbus::connection::Builder::address(address.as_str())
                .serve_at(
                    PATH,
                    Service {
                        authority: authority.clone(),
                        to_loop,
                    },
                )
                .build(),
        )
        .unwrap();
        let server_name = server.unique_name().unwrap().to_string();
        // This test's caller stands in for the installed portal: both are
        // admitted by the same `authenticate_caller`.
        let caller = connect();
        let caller_name = caller.unique_name().unwrap().to_string();
        let call = || {
            zbus::block_on(caller.call_method(
                Some(server_name.as_str()),
                PATH,
                Some(NAME),
                "InteractiveScreenshot",
                &(),
            ))
            .map(|reply| reply.body().deserialize::<(bool, String)>().unwrap())
        };
        let refused = (false, String::new());
        let uri = "file:///home/u/Pictures/Screenshots/a%20b.png".to_owned();
        let opened = std::sync::Arc::new(AtomicUsize::new(0));
        let shell = |answer: (bool, String), lock_first| {
            let conn = zbus::block_on(
                zbus::connection::Builder::address(address.as_str())
                    .serve_at(
                        UI_PATH,
                        FakeUi {
                            opened: opened.clone(),
                            answer,
                            lock_first,
                        },
                    )
                    .name(SHELL_NAME)
                    .build(),
            )
            .unwrap();
            let name = conn.unique_name().unwrap().to_string();
            (conn, name)
        };

        // No shell at all: GNOME's failure tuple.
        authority.publish(false, [caller_name.as_str()]);
        assert_eq!(call().unwrap(), refused);

        let (ui, ui_name) = shell((true, uri.clone()), None);
        // An unadmitted caller is denied and opens nothing.
        authority.publish(false, [ui_name.as_str()]);
        let denied = call().unwrap_err().to_string();
        assert!(denied.contains("AccessDenied"), "{denied}");
        // An owner of the shell's name the shell never declared: not asked.
        authority.publish(false, [caller_name.as_str()]);
        assert_eq!(call().unwrap(), refused);
        // Locked: the documented false result, and no UI.
        authority.publish(true, [caller_name.as_str(), ui_name.as_str()]);
        assert_eq!(call().unwrap(), refused);
        assert_eq!(opened.load(Ordering::SeqCst), 0);
        // Unlocked: the UI's own answer.
        authority.publish(false, [caller_name.as_str(), ui_name.as_str()]);
        assert_eq!(call().unwrap(), (true, uri.clone()));
        assert_eq!(opened.load(Ordering::SeqCst), 1);
        zbus::block_on(ui.close()).unwrap();

        // The user closed the UI.
        let (ui, ui_name) = shell(refused.clone(), None);
        authority.publish(false, [caller_name.as_str(), ui_name.as_str()]);
        assert_eq!(call().unwrap(), refused);
        zbus::block_on(ui.close()).unwrap();

        // Locked before the UI answered: its picture is not handed out.
        let (_ui, ui_name) = shell((true, uri), Some(authority.clone()));
        authority.publish(false, [caller_name.as_str(), ui_name.as_str()]);
        assert_eq!(call().unwrap(), refused);
        assert_eq!(opened.load(Ordering::SeqCst), 3);
    }

    /// The real `org.tuna.Screenshot` object on a private bus: `method`
    /// reaches the compositor loop only from the supervised shell, only
    /// while unlocked, and only into `$XDG_RUNTIME_DIR/name` (not even
    /// into `other`, the sibling method's directory).
    fn over_the_bus_only_the_shell_reaches(method: &str, name: &str, other: &str) {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        let (_daemon, address) = private_bus();
        let builder = || {
            zbus::connection::Builder::address(address.as_str())
                .method_timeout(Duration::from_secs(5))
        };
        let connect =
            |builder: zbus::connection::Builder<'_>| zbus::block_on(builder.build()).unwrap();

        let run = tempfile::tempdir().unwrap();
        let own = run.path().join(name);
        let authority = crate::capture_security::Authority::default();
        let (to_loop, from_dbus) = calloop::channel::channel();
        // Served from the start, as `start` does: an object server added
        // to a built connection (`object_server().at`) starts listening in
        // the background, so a call to the unique name could arrive before
        // it does and go unanswered (zbus's `Connection::object_server`).
        let server = connect(builder().serve_at(
            PATH,
            WindowsService {
                authority: authority.clone(),
                to_loop,
                runtime_dir: Some(run.path().to_owned()),
            },
        ));

        let reached = Arc::new(Mutex::new(Vec::<(&str, PathBuf)>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let event_loop_thread = std::thread::spawn({
            let (reached, stop) = (reached.clone(), stop.clone());
            move || {
                let mut event_loop: calloop::EventLoop<()> = calloop::EventLoop::try_new().unwrap();
                event_loop
                    .handle()
                    .insert_source(from_dbus, move |event, _, _| {
                        let shot = match event {
                            calloop::channel::Event::Msg(Request::Windows { directory, reply }) => {
                                let _ = reply.send(Vec::new());
                                ("ScreenshotWindows", directory)
                            }
                            calloop::channel::Event::Msg(Request::Outputs { directory, reply }) => {
                                let _ = reply.send(Vec::new());
                                ("ScreenshotOutputs", directory)
                            }
                            _ => return,
                        };
                        reached.lock().unwrap().push(shot);
                    })
                    .unwrap();
                while !stop.load(Ordering::SeqCst) {
                    event_loop
                        .dispatch(Some(Duration::from_millis(20)), &mut ())
                        .unwrap();
                }
            }
        });

        let caller = connect(builder());
        // The shell is the bus names its pinned control session declared
        // (ADR 0010); this test's caller connection stands in for it.
        let shell = caller.unique_name().unwrap().to_string();
        let server_name = server.unique_name().unwrap().to_string();
        let call = |directory: &Path| {
            zbus::block_on(caller.call_method(
                Some(server_name.as_str()),
                PATH,
                Some("org.tuna.Screenshot"),
                method,
                &(directory.to_string_lossy().as_ref(),),
            ))
        };
        let error_name = |result: zbus::Result<zbus::Message>| match result {
            Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
            Err(zbus::Error::FDO(error)) => zbus::DBusError::name(&*error).to_string(),
            other => panic!("expected an error, got {other:?}"),
        };

        // Not the shell (and no portal): denied.
        authority.publish(false, std::iter::empty());
        assert_eq!(
            error_name(call(&own)),
            "org.freedesktop.DBus.Error.AccessDenied"
        );
        // The shell, but anywhere else: refused, and nothing created there.
        authority.publish(false, [shell.as_str()]);
        let pictures = run.path().join("Pictures");
        for elsewhere in [
            pictures.clone(),
            run.path().to_owned(),
            own.join(".."),
            run.path().join(other),
        ] {
            assert_eq!(
                error_name(call(&elsewhere)),
                "org.freedesktop.DBus.Error.InvalidArgs",
                "{}",
                elsewhere.display()
            );
        }
        assert!(!pictures.exists());
        // The shell while locked: denied.
        authority.publish(true, [shell.as_str()]);
        assert_eq!(
            error_name(call(&own)),
            "org.freedesktop.DBus.Error.AccessDenied"
        );
        // The shell, unlocked, into its own directory: reaches the loop.
        authority.publish(false, [shell.as_str()]);
        call(&own).unwrap();

        stop.store(true, Ordering::SeqCst);
        event_loop_thread.join().unwrap();
        assert_eq!(*reached.lock().unwrap(), vec![(method, own)]);
    }

    #[test]
    fn noisy_picture_round_trips_losslessly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("noise.png");
        let (width, height) = (64u32, 48u32);
        let mut state = 0x2545_f491u32;
        let rgba: Vec<u8> = (0..width * height * 4)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect();
        save_png(&path, width, height, &rgba).unwrap();
        let mut reader =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap()))
                .read_info()
                .unwrap();
        let mut decoded = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut decoded).unwrap();
        assert_eq!(decoded, rgba);
    }

    #[test]
    fn background_save_reports_each_job() {
        let dir = tempfile::tempdir().unwrap();
        let job = |name: &str, parent: &Path| PngJob {
            path: parent.join(name),
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        };
        let blocker = dir.path().join("file");
        std::fs::write(&blocker, b"").unwrap();
        let items = vec![
            ("good", vec![job("a.png", dir.path())]),
            ("bad", vec![job("b.png", &blocker)]),
        ];
        let (sender, receiver) = mpsc::channel();
        save_in_background(items, move |saved| sender.send(saved).unwrap());
        let saved = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(saved, vec![("good", vec![true]), ("bad", vec![false])]);
        assert!(dir.path().join("a.png").exists());
    }

    #[test]
    fn a_picture_with_nowhere_to_go_is_known_before_the_flash() {
        let dir = tempfile::tempdir().unwrap();
        let job = |path: PathBuf| PngJob {
            path,
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };
        let good = job(dir.path().join("new/a.png"));
        assert!(good.create_file());
        assert!(!job(good.path.join("b.png")).create_file());
        assert!(good.save(), "the empty file is written over");
    }

    fn pending_reply(
        deadline_ms: u64,
    ) -> (
        PendingReply,
        mpsc::Sender<Option<PathBuf>>,
        mpsc::Receiver<Option<PathBuf>>,
    ) {
        let (reply, answer) = mpsc::channel();
        let (finish, saved) = mpsc::channel();
        let pending = PendingReply {
            deadline: Duration::from_millis(deadline_ms),
            reply,
            saved,
        };
        (pending, finish, answer)
    }

    #[test]
    fn reply_waits_for_the_flash_deadline_even_when_saved() {
        let (mut pending, finish, answer) = pending_reply(100);
        finish.send(Some(PathBuf::from("/a.png"))).unwrap();
        assert!(!pending.settle(Duration::from_millis(99), false));
        assert!(answer.try_recv().is_err());
        assert!(pending.settle(Duration::from_millis(100), false));
        assert_eq!(answer.try_recv().unwrap(), Some(PathBuf::from("/a.png")));
    }

    #[test]
    fn reply_waits_for_the_save_after_the_deadline() {
        let (mut pending, finish, answer) = pending_reply(100);
        assert!(!pending.settle(Duration::from_millis(500), false));
        assert!(answer.try_recv().is_err());
        finish.send(Some(PathBuf::from("/b.png"))).unwrap();
        assert!(pending.settle(Duration::from_millis(501), false));
        assert_eq!(answer.try_recv().unwrap(), Some(PathBuf::from("/b.png")));
    }

    #[test]
    fn ending_the_flash_early_still_waits_for_the_save() {
        let (mut pending, finish, answer) = pending_reply(1_000);
        assert!(!pending.settle(Duration::ZERO, true));
        finish.send(Some(PathBuf::from("/c.png"))).unwrap();
        assert!(pending.settle(Duration::ZERO, true));
        assert_eq!(answer.try_recv().unwrap(), Some(PathBuf::from("/c.png")));
    }

    #[test]
    fn a_worker_that_died_answers_none() {
        let (mut pending, finish, answer) = pending_reply(0);
        drop(finish);
        assert!(pending.settle(Duration::ZERO, false));
        assert_eq!(answer.try_recv().unwrap(), None);
    }

    #[test]
    fn a_failed_save_answers_none() {
        let (mut pending, finish, answer) = pending_reply(0);
        finish.send(None).unwrap();
        assert!(pending.settle(Duration::ZERO, false));
        assert_eq!(answer.try_recv().unwrap(), None);
    }

    #[test]
    fn a_caller_that_hung_up_does_not_stall_or_panic() {
        let (mut pending, finish, answer) = pending_reply(0);
        drop(answer);
        finish.send(Some(PathBuf::from("/d.png"))).unwrap();
        assert!(pending.settle(Duration::ZERO, false));
    }

    #[test]
    fn concurrent_replies_keep_their_own_picture_and_deadline_order() {
        let (late, finish_late, answer_late) = pending_reply(200);
        let (early, finish_early, answer_early) = pending_reply(100);
        let mut replies = vec![late, early];
        finish_late.send(Some(PathBuf::from("/late.png"))).unwrap();
        finish_early
            .send(Some(PathBuf::from("/early.png")))
            .unwrap();
        replies.retain_mut(|p| !p.settle(Duration::from_millis(150), false));
        assert_eq!(replies.len(), 1);
        assert_eq!(
            answer_early.try_recv().unwrap(),
            Some(PathBuf::from("/early.png"))
        );
        assert!(answer_late.try_recv().is_err());
        replies.retain_mut(|p| !p.settle(Duration::from_millis(250), false));
        assert!(replies.is_empty());
        assert_eq!(
            answer_late.try_recv().unwrap(),
            Some(PathBuf::from("/late.png"))
        );
    }

    #[test]
    fn background_save_answers_from_the_worker_with_the_saved_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("w.png");
        let job = PngJob {
            path: path.clone(),
            width: 1,
            height: 1,
            rgba: vec![9, 9, 9, 255],
        };
        let (sender, receiver) = mpsc::channel();
        save_in_background(vec![(path.clone(), vec![job])], move |saved| {
            let reported = saved
                .into_iter()
                .find_map(|(path, flags)| flags[0].then_some(path));
            sender.send(reported).unwrap();
        });
        let reported = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(reported, Some(path.clone()));
        assert!(path.exists());
    }

    #[test]
    fn png_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b.png");
        let rgba = [255u8, 0, 0, 255, 0, 255, 0, 255];
        save_png(&path, 2, 1, &rgba).unwrap();
        let decoder =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let metadata = reader.info();
        assert_eq!(
            metadata.gama_chunk,
            Some(png::ScaledFloat::from_scaled(45455))
        );
        assert_eq!(
            metadata.chrm_chunk,
            Some(png::SourceChromaticities::new(
                (0.3127, 0.3290),
                (0.6400, 0.3300),
                (0.3000, 0.6000),
                (0.1500, 0.0600),
            ))
        );
        assert_eq!(metadata.srgb, None, "gamma 2.2 is not piecewise sRGB");
        assert!(metadata.icc_profile.is_none(), "no physical output profile");
        assert!(
            metadata.coding_independent_code_points.is_none(),
            "no HDR claim"
        );
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (2, 1));
        assert_eq!(&buf[..8], &rgba);
    }
}
