//! Nested session runtime (001 T1, ADR 0001).
//!
//! Owns the Smithay winit/calloop session: backend creation, client
//! acceptance over a private socket, output setup, per-tick dispatch,
//! frame production, window management, input routing, shell supervision
//! (T5), and the control channel. The loop keeps the host environment
//! untouched.
//!
//! The loop shape follows upstream `examples/minimal.rs` at the pinned
//! revision (manual repaint each round, toplevels stacked at the origin);
//! damage-tracked repaints use the same [`native_repaint`](crate::native_repaint)
//! machinery as the native path, so an unchanged signature submits nothing.
//! Layer-shell is served from [`State`](crate::State) (see [`crate::layer`])
//! so the supervised panel attaches over this same display.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use calloop::{EventLoop, LoopHandle};
use smithay::{
    backend::{
        renderer::{
            element::{
                surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
                Kind,
            },
            gles::GlesRenderer,
            Bind, Color32F, Frame, Renderer,
        },
        winit::{self, WinitEvent},
    },
    desktop::utils::send_frames_surface_tree,
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::wayland_server::Display,
    utils::{Logical, Point, Rectangle, Transform},
    wayland::seat::WaylandFocus,
};
use tuna_shell_control::features::layout_window_moved::LayoutWindowMoved;
use tuna_shell_control::features::super_tap_launcher::SuperTapLauncher;

use crate::control::{ControlHub, PeerGate};
use crate::lock::{content_visible, SessionLock, UnlockDecision, DEFAULT_IDLE_TIMEOUT_MS};
use crate::occlusion::FrameCost;

/// Idle timeout for the session lock: `TUNA_IDLE_TIMEOUT_MS` overrides
/// the five-minute default. Testability seam for scripted lock capture
/// (and lock journey tests); production runs leave it unset.
fn idle_timeout_ms() -> u64 {
    std::env::var("TUNA_IDLE_TIMEOUT_MS")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .filter(|ms| *ms > 0)
        .unwrap_or(DEFAULT_IDLE_TIMEOUT_MS)
}
use crate::extension_broker::{ExtensionBroker, RECONNECT_SOCKET_ENV};
use crate::overlay::{overlay_key_for_keycode, Overlay, OverlayWindow};
use crate::overview_card::{BackdropElement, Tinted};
use crate::state::TokenStore;
use crate::supervise::{RecoveryAction, RestartPolicy, ShellDriver, ShellStatus};
use crate::wallpaper::Wallpaper;
use crate::windows::{
    translate_input, ManagerInput, TriggerAction, TriggerState, WindowManager, ESCAPE_KEYCODE,
};
use crate::xwayland::XWaylandSupervisor;

use crate::{ClientState, State};

mod aids;
pub(crate) mod auth;
mod color;
mod display;
mod input_capture;
mod motion;
mod native_keyboard_observer;
mod orientation;
mod osk;
mod touch;

/// Display-rate loop pacing: while anything moves, dispatch blocks at
/// most this long, so animations step near 60 Hz and the loop never
/// spins. The nested (winit) backend always runs at this pace.
const FRAME_BUDGET: Duration = Duration::from_millis(16);

/// Longest the native loop sleeps with nothing due (#503). When no event
/// source fired in that time either, the tick that follows is an idle
/// tick: it still serves what only a tick polls (a stalled client flush,
/// the hub's token reissue, the supervisors), but it neither rebuilds
/// nor draws the scene, which nothing can have changed. A
/// producer that changes what is drawn must therefore wake the loop (an
/// event source or [`crate::wake::Wake`]) or report its deadline to
/// `producer_wake`.
const IDLE_WAKE: Duration = Duration::from_millis(500);

/// How many times the quiet fallback doubles before the loop stops waking
/// on its own (#1542): idle ticks follow activity at 0.5, 1, 2 … 32 s,
/// giving a flush that met a full client socket a few more tries, and
/// then the loop sleeps until an event source or a producer's deadline
/// wakes it. GNOME Shell idles the same way, with no periodic wakeup.
const IDLE_BACKOFF_STEPS: u32 = 6;

/// The wait with no timeout at all (see [`IDLE_BACKOFF_STEPS`]).
const FOREVER: Duration = Duration::MAX;

/// The quiet fallback after `streak` consecutive idle ticks.
fn idle_fallback(streak: u32) -> Duration {
    if streak > IDLE_BACKOFF_STEPS {
        FOREVER
    } else {
        IDLE_WAKE * (1 << streak)
    }
}

/// The idle loop's fallback wake. Quiet (it backs off) only when no calloop
/// timer is armed and the runtime dir is watched; the wallpaper slideshow is
/// deliberately not an input, as its next step is a deadline (#1542).
fn quiet_fallback(loop_timers: usize, blank_watched: bool, streak: u32) -> Duration {
    if loop_timers == 0 && blank_watched {
        idle_fallback(streak)
    } else {
        IDLE_WAKE
    }
}

/// How long the loop may sleep, and what kind of sleep that is.
#[derive(Debug, Clone, Copy)]
struct NextWake {
    /// The longest sleep before the next tick.
    after: Duration,
    /// Nothing is due within `after`, which is the [`IDLE_WAKE`]
    /// fallback: a tick that no event source precedes is an idle tick.
    idle: bool,
    /// Nothing moves and no calloop timer is armed: a wake that finds
    /// only page flips ready before `after` ends is served by
    /// [`Runtime::dispatch_flips`] and [`Runtime::flip_tick`] (#503).
    flips: bool,
}

impl NextWake {
    /// Also wake `after` from now, if that is earlier: at that very time,
    /// not on the display rate's grid, as a commit timer under variable
    /// refresh rate asks (#2659).
    fn no_later_than(self, after: Option<Duration>) -> Self {
        match after {
            Some(after) if after <= self.after => Self {
                after,
                idle: false,
                ..self
            },
            _ => self,
        }
    }
}

/// The DRM device's events (#503), on a loop of their own that the main
/// loop holds as one descriptor. A full dispatch serves them as before.
/// A wait that finds only them ready serves them alone, as Mutter's frame
/// clock idles after a presentation that leaves nothing to draw:
/// whatever else arrives meanwhile stays pending for the full tick that
/// follows, as after an idle wait.
#[cfg(feature = "drm")]
struct FlipLoop {
    events: EventLoop<'static, Runtime>,
    /// The nested loop's descriptor in the main loop.
    token: calloop::RegistrationToken,
}

#[cfg(feature = "drm")]
impl FlipLoop {
    fn new(
        source: smithay::backend::drm::DrmDeviceNotifier,
        main: &LoopHandle<'static, Runtime>,
    ) -> Result<Self, RuntimeError> {
        use std::os::fd::AsFd;
        let events: EventLoop<'static, Runtime> =
            EventLoop::try_new().map_err(|e| RuntimeError::Loop(e.to_string()))?;
        events
            .handle()
            .insert_source(source, |event, metadata, rt: &mut Runtime| {
                let (flip, owed) = match &mut rt.backend {
                    Backend::Drm(drm) => (drm.on_drm_event(event, metadata), drm.take_frame_owed()),
                    Backend::Winit(_) => (None, false),
                };
                if owed {
                    rt.frame_owed = true;
                }
                match flip {
                    Some(flip) => rt.page_flipped(flip),
                    // An error or an unknown CRTC: let a full render look.
                    None => rt.flip_changed = true,
                }
            })
            .map_err(|e| RuntimeError::Loop(e.to_string()))?;
        let fd = events
            .as_fd()
            .try_clone_to_owned()
            .map_err(|e| RuntimeError::Loop(e.to_string()))?;
        let token = main
            .insert_source(
                calloop::generic::Generic::new(fd, calloop::Interest::READ, calloop::Mode::Level),
                |_, _, rt: &mut Runtime| {
                    rt.dispatch_flips();
                    Ok(calloop::PostAction::Continue)
                },
            )
            .map_err(|e| RuntimeError::Loop(e.to_string()))?;
        Ok(Self { events, token })
    }
}

/// Display-rate ticks continue this long after the last input event or
/// power-on (#503): an animation whose first steps draw nothing new still
/// advances. A queued frame alone does not extend it.
const ACTIVITY_LINGER: Duration = Duration::from_millis(500);

/// Wake the native loop for requests on already accepted Wayland clients.
/// The listening socket only signals new connections. The display owns the
/// client epoll set; a duplicate keeps calloop's source lifetime independent.
fn display_readiness_source(
    display: &Display<State>,
) -> std::io::Result<calloop::generic::Generic<std::os::fd::OwnedFd>> {
    use std::os::fd::AsFd;
    Ok(calloop::generic::Generic::new(
        display.as_fd().try_clone_to_owned()?,
        calloop::Interest::READ,
        calloop::Mode::Level,
    ))
}

#[cfg(test)]
mod display_readiness_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    #[test]
    fn modal_parent_fades_run_until_settled() {
        let mut dim = crate::modal_dim::ModalDim::default();
        let alive = std::collections::HashSet::from([1]);
        let policy = tuna_shell_control::motion::MotionPolicy::default();
        dim.step(&alive, &alive, Duration::ZERO, policy, true);
        // A running fade keeps next_wake at the frame pace; a settled one
        // lets the loop sleep.
        assert!(dim.running());
        dim.step(&alive, &alive, Duration::from_secs(1), policy, true);
        assert!(!dim.running());
    }

    #[test]
    fn accepted_wayland_requests_wake_the_loop_and_drained_clients_do_not_spin() {
        let mut compositor = crate::TestCompositor::new();
        let (server, mut client) = UnixStream::pair().unwrap();
        client.set_nonblocking(true).unwrap();
        compositor.add_client(server);
        let mut event_loop = EventLoop::<usize>::try_new().unwrap();
        event_loop
            .handle()
            .insert_source(
                display_readiness_source(&compositor.display).unwrap(),
                |_, _, wakes| {
                    *wakes += 1;
                    Ok(calloop::PostAction::Continue)
                },
            )
            .unwrap();
        let mut wakes = 0;
        event_loop.dispatch(Duration::ZERO, &mut wakes).unwrap();
        assert_eq!(wakes, 0, "idle accepted client must not wake the loop");
        for expected in 1..=2 {
            // Actual wl_display.sync on object 1, callback object 2. The
            // server deletes the callback after done, allowing ID reuse.
            let request: Vec<u8> = [1_u32, 12_u32 << 16, 2_u32]
                .into_iter()
                .flat_map(u32::to_ne_bytes)
                .collect();
            client.write_all(&request).unwrap();
            event_loop.dispatch(Duration::ZERO, &mut wakes).unwrap();
            assert_eq!(wakes, expected, "client request must wake without a timer");
            compositor
                .display
                .dispatch_clients(&mut compositor.state)
                .unwrap();
            event_loop.dispatch(Duration::ZERO, &mut wakes).unwrap();
            assert_eq!(wakes, expected, "draining requests must clear readiness");
            compositor.display.flush_clients().unwrap();
            let mut reply = [0_u8; 24];
            client.read_exact(&mut reply).unwrap();
            assert_eq!(u32::from_ne_bytes(reply[0..4].try_into().unwrap()), 2);
            assert_eq!(
                u32::from_ne_bytes(reply[4..8].try_into().unwrap()),
                12 << 16
            );
            assert_eq!(u32::from_ne_bytes(reply[12..16].try_into().unwrap()), 1);
            assert_eq!(
                u32::from_ne_bytes(reply[16..20].try_into().unwrap()),
                (12 << 16) | 1
            );
            assert_eq!(u32::from_ne_bytes(reply[20..24].try_into().unwrap()), 2);
        }
    }
}

/// Send the events a render queued (frame `done`, presentation feedback, fifo
/// releases) to the clients' sockets now rather than at the next dispatch.
fn flush_rendered_events(display: &mut Display<State>, state: &State) -> Result<(), RuntimeError> {
    crate::grid_trace::event(state, "flush_begin", format_args!("site=post_render"));
    let flushed = display.flush_clients();
    crate::grid_trace::event(
        state,
        "flush_end",
        format_args!("site=post_render ok={}", flushed.is_ok()),
    );
    flushed.map_err(|e| RuntimeError::Dispatch(e.to_string()))
}

#[cfg(test)]
mod rendered_event_tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn frame_done_reaches_the_client_without_another_dispatch() {
        let (mut compositor, mut wire, surface) = crate::grid_trace::tests::frame_client();
        let output = smithay::output::Output::new(
            "flush-test".into(),
            smithay::output::PhysicalProperties {
                size: (0, 0).into(),
                subpixel: smithay::output::Subpixel::Unknown,
                make: "test".into(),
                model: "test".into(),
            },
        );
        // The render path's sender: done is queued, not yet on the socket.
        send_frames_surface_tree(
            &surface,
            &output,
            Duration::ZERO,
            Some(Duration::ZERO),
            |_, _| Some(output.clone()),
        );
        let mut bytes = [0_u8; 4096];
        assert!(
            matches!(wire.read(&mut bytes), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "queued done must not reach the client before the render flush"
        );
        flush_rendered_events(&mut compositor.display, &compositor.state).unwrap();
        let count = wire.read(&mut bytes).unwrap();
        let words: Vec<u32> = bytes[..count]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_ne_bytes(*word))
            .collect();
        // wl_callback@5.done and @6.done (opcode 0, 12 bytes), each followed
        // by wl_display.delete_id; no client request was dispatched between.
        let mut done = Vec::new();
        let mut at = 0;
        while at + 1 < words.len() {
            let (object, header) = (words[at], words[at + 1]);
            let size = (header >> 16) as usize / 4;
            if header & 0xffff == 0 && object != 1 && size == 3 {
                done.push(object);
            }
            at += size.max(2);
        }
        assert_eq!(done, [5, 6]);
    }
}

/// Default nested output size (physical pixels).
const DEFAULT_WIDTH: i32 = 1280;
const DEFAULT_HEIGHT: i32 = 800;

/// Nested session configuration: socket identity plus output geometry.
#[derive(Debug, Clone)]
pub struct NestedSession {
    /// Wayland socket name (`--socket`). `None` binds the first free
    /// `wayland-N` under `XDG_RUNTIME_DIR`, as Mutter does
    /// (`wl_display_add_socket_auto`): `wayland-0` for a login session,
    /// `wayland-1` for a nested run inside one. The runtime then uses the
    /// bound name everywhere.
    pub socket_name: Option<String>,
    /// Output width in physical pixels.
    pub width: i32,
    /// Output height in physical pixels.
    pub height: i32,
    /// Output scale (#59): 1, or fractional like GNOME's 125, 150, 175
    /// and 200 percent. Layout works in logical pixels (physical size
    /// divided by this); clients render at it.
    pub scale: f64,
    /// Shell binary to supervise. `None` selects
    /// [`resolve_shell_bin`]: `TUNA_SHELL_BIN`, then the
    /// [`SHELL_BINARIES`] beside this binary, then on `PATH`.
    pub shell_bin: Option<std::path::PathBuf>,
    /// Opt in to X11 compatibility: records the first X11 need at
    /// launch so the supervisor may spawn the server on demand.
    /// `false` (default) keeps the session native-only; the flag is
    /// the v1 trigger until per-app launch requests exist.
    pub xwayland: bool,
    /// Display backend (#52): nested window or hardware session.
    pub backend: BackendChoice,
    /// Open the overview when the session starts, as GNOME Shell does at
    /// login. `tuna-session` (real logins) sets it; developer and proof
    /// runs start on the desktop.
    pub startup_overview: bool,
    /// A nested session owns the screen reader as a hardware session
    /// does: it serves `org.freedesktop.a11y.Manager` and runs Orca while
    /// `screen-reader-enabled` is set. Off by default because a nested
    /// session normally runs inside a desktop that already has its own
    /// reader and accessibility manager (`--screen-reader`).
    pub screen_reader: bool,
    /// Greeter mode (#1164): the login screen on GDM's daemon. The
    /// supervised client is `tuna-greeter` (see [`resolve_greeter_bin`])
    /// instead of the shell; there is no user session, so no lock screen,
    /// no overview, no shell gestures and no Tuna session target, as
    /// GNOME Shell's `gdm` session mode has none. Outputs, input and
    /// accessibility are the same as in a user session.
    pub greeter: bool,
    /// GNOME Initial Setup's session (#1430, #1442): the login screen's
    /// restrictions (set with `greeter`), and the supervised client is
    /// `tuna-greeter` in its initial-setup mode ([`GREETER_MODE_ENV`]):
    /// only the panel of GNOME's `initial-setup` session mode, with the
    /// accessibility menu, the keyboard indicator and quick settings.
    /// gnome-session starts gnome-initial-setup itself; the
    /// account-creating `gnome-initial-setup` user gets no shell, launcher
    /// or overview.
    pub initial_setup: bool,
}

/// Which display backend a session runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendChoice {
    /// Hardware when no host display exists (started by the display
    /// manager or from a TTY), nested otherwise.
    Auto,
    /// Nested window inside a host Wayland/X11 session.
    Winit,
    /// DRM/KMS hardware session (needs the `drm` feature).
    Drm,
}

impl BackendChoice {
    /// Parse a `--backend` value.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "auto" => Some(Self::Auto),
            "winit" | "nested" => Some(Self::Winit),
            "drm" | "kms" => Some(Self::Drm),
            _ => None,
        }
    }

    /// Resolve `Auto` against the environment: a host display means
    /// nested. Pure so the rule is testable without a display.
    pub fn resolve(self, has_host_display: bool) -> Self {
        match self {
            Self::Auto if has_host_display || !cfg!(feature = "drm") => Self::Winit,
            Self::Auto => Self::Drm,
            other => other,
        }
    }
}

/// Whether a host Wayland or X11 display is reachable from our env.
pub fn has_host_display() -> bool {
    ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
}

/// The live display backend.
enum Backend {
    Winit(Box<winit::WinitGraphicsBackend<GlesRenderer>>),
    #[cfg(feature = "drm")]
    Drm(Box<crate::drm::DrmBackend>),
}

impl NestedSession {
    /// Session with an explicit socket name and size.
    pub fn new(socket_name: String, width: i32, height: i32) -> Self {
        Self {
            socket_name: Some(socket_name),
            width,
            height,
            scale: 1.0,
            shell_bin: None,
            xwayland: false,
            backend: BackendChoice::Auto,
            startup_overview: false,
            screen_reader: false,
            greeter: false,
            initial_setup: false,
        }
    }

    /// Default session: the first free `wayland-N` socket, default size.
    pub fn first_free_socket() -> Self {
        Self {
            socket_name: None,
            ..Self::new(String::new(), DEFAULT_WIDTH, DEFAULT_HEIGHT)
        }
    }
}

/// Sibling binary next to `dir` when it exists as a file.
/// Shared by the session launcher and the shell resolver so both agree
/// on what "installed side by side" means.
pub fn sibling_binary(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    let candidate = dir.join(name);
    candidate.is_file().then_some(candidate)
}

/// Directory holding this process's binary, for sibling resolution.
pub fn current_exe_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_owned()))
}

/// `GL_RENDERER` of the compositor's own context.
pub(crate) fn gl_renderer_name(renderer: &mut GlesRenderer) -> Option<String> {
    use smithay::backend::renderer::gles::ffi;
    renderer
        .with_context(|gl| {
            // SAFETY: the renderer's context is current inside
            // `with_context`; GL_RENDERER is static, NUL-terminated GL
            // state, or null on error.
            unsafe {
                let name = gl.GetString(ffi::RENDERER);
                (!name.is_null()).then(|| {
                    std::ffi::CStr::from_ptr(name.cast())
                        .to_string_lossy()
                        .into_owned()
                })
            }
        })
        .ok()
        .flatten()
}

/// Whether a session runs X11 apps (#59): `TUNA_XWAYLAND=1` forces it,
/// `TUNA_XWAYLAND=0` turns it off, and otherwise it is on whenever an
/// `Xwayland` binary is on `PATH`, as GNOME 51 runs X11 apps
/// transparently. Builds without the `xwayland` feature never ask.
pub fn xwayland_wanted(
    env: Option<std::ffi::OsString>,
    path_var: Option<std::ffi::OsString>,
) -> bool {
    if !cfg!(feature = "xwayland") {
        return false;
    }
    match env.as_ref().and_then(|v| v.to_str()) {
        Some("1") => return true,
        Some("0") => return false,
        _ => {}
    }
    path_var
        .map(|p| std::env::split_paths(&p).any(|dir| sibling_binary(&dir, "Xwayland").is_some()))
        .unwrap_or(false)
}

#[cfg(test)]
mod xwayland_wanted_tests {
    use super::*;

    #[test]
    fn on_by_default_when_xwayland_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let path = Some(dir.path().as_os_str().to_owned());
        let enabled = cfg!(feature = "xwayland");
        assert!(!xwayland_wanted(None, path.clone()), "no Xwayland binary");
        assert_eq!(xwayland_wanted(Some("1".into()), path.clone()), enabled);
        std::fs::write(dir.path().join("Xwayland"), b"").unwrap();
        assert_eq!(xwayland_wanted(None, path.clone()), enabled);
        assert!(
            !xwayland_wanted(Some("0".into()), path.clone()),
            "opt-out wins"
        );
        assert_eq!(xwayland_wanted(Some("".into()), path), enabled);
    }
}

/// Scales GNOME offers, as a range: anything from 1 to 4.
pub fn clamp_scale(scale: f64) -> f64 {
    if scale.is_finite() {
        scale.clamp(1.0, 4.0)
    } else {
        1.0
    }
}

/// Logical size of a physical area at `scale` (rounded, never zero).
pub fn logical_size(width: i32, height: i32, scale: f64) -> (i32, i32) {
    (
        ((f64::from(width) / scale).round() as i32).max(1),
        ((f64::from(height) / scale).round() as i32).max(1),
    )
}

/// Where one output's pixels sit in the global logical space, and how
/// many physical pixels a logical pixel covers there.
#[derive(Debug, Clone, Copy)]
pub struct View {
    /// The output's top-left in the global logical space.
    pub offset: (i32, i32),
    /// Physical pixels per logical pixel.
    pub scale: f64,
}

impl View {
    /// A global logical point in this output's physical pixels.
    pub fn physical(&self, x: f64, y: f64) -> Point<i32, smithay::utils::Physical> {
        self.physical_f64(x, y).to_i32_round()
    }

    /// [`View::physical`], unrounded.
    pub fn physical_f64(&self, x: f64, y: f64) -> Point<f64, smithay::utils::Physical> {
        (
            (x - f64::from(self.offset.0)) * self.scale,
            (y - f64::from(self.offset.1)) * self.scale,
        )
            .into()
    }
}

/// Tells the shell whether it runs nested (`nested`) or as the hardware
/// session (`hardware`).
pub const SESSION_KIND_ENV: &str = "TUNA_SESSION_KIND";

/// The supervised shell binaries, the default first: Runa (ADR 0027), then
/// the deprecated GTK shell where Runa is not installed.
pub const SHELL_BINARIES: [&str; 2] = ["runa-tuna", "tuna-shell-gtk"];

/// Shell binary for a session: explicit config, then `TUNA_SHELL_BIN`,
/// then the [`SHELL_BINARIES`] sibling of this binary, then on `PATH`,
/// else `"tuna-shell-gtk"` for a spawn-time lookup.
pub fn resolve_shell_bin(configured: Option<&std::path::Path>) -> std::path::PathBuf {
    resolve_shell_bin_in(
        configured,
        std::env::var_os("TUNA_SHELL_BIN"),
        current_exe_dir(),
        std::env::var_os("PATH"),
    )
}

/// [`resolve_shell_bin`] with its inputs explicit, for tests.
pub fn resolve_shell_bin_in(
    configured: Option<&std::path::Path>,
    env_bin: Option<std::ffi::OsString>,
    exe_dir: Option<std::path::PathBuf>,
    path_var: Option<std::ffi::OsString>,
) -> std::path::PathBuf {
    resolve_bin_in(&SHELL_BINARIES, configured, env_bin, exe_dir, path_var)
}

/// The login screen's client in greeter mode (#1164).
pub const GREETER_BINARY: &str = "tuna-greeter";

/// Greeter binary for a greeter session: explicit config, then
/// `TUNA_GREETER_BIN`, then the sibling of this binary, then `PATH`, else
/// the bare name for a spawn-time lookup.
pub fn resolve_greeter_bin(configured: Option<&std::path::Path>) -> std::path::PathBuf {
    resolve_greeter_bin_in(
        configured,
        std::env::var_os("TUNA_GREETER_BIN"),
        current_exe_dir(),
        std::env::var_os("PATH"),
    )
}

/// [`resolve_greeter_bin`] with its inputs explicit, for tests.
pub fn resolve_greeter_bin_in(
    configured: Option<&std::path::Path>,
    env_bin: Option<std::ffi::OsString>,
    exe_dir: Option<std::path::PathBuf>,
    path_var: Option<std::ffi::OsString>,
) -> std::path::PathBuf {
    resolve_bin_in(&[GREETER_BINARY], configured, env_bin, exe_dir, path_var)
}

/// The variable that tells `tuna-greeter` which session it serves.
pub const GREETER_MODE_ENV: &str = "TUNA_GREETER_MODE";
/// [`GREETER_MODE_ENV`]'s value in GNOME Initial Setup's session.
pub const GREETER_MODE_INITIAL_SETUP: &str = "initial-setup";

/// The [`GREETER_MODE_ENV`] value the supervised greeter gets: the
/// initial-setup panel (gnome-initial-setup 51.1 `data/initial-setup.json`)
/// in `--initial-setup`, the login screen (no value) otherwise.
pub fn greeter_mode(initial_setup: bool) -> Option<&'static str> {
    initial_setup.then_some(GREETER_MODE_INITIAL_SETUP)
}

/// Whether the session ends when the supervised client's restart budget
/// runs out: a login screen without its greeter cannot log anyone in, so
/// GDM must restart it. In GNOME Initial Setup's session the client is
/// only the panel: gnome-initial-setup keeps running without it.
pub fn client_exhaustion_ends_session(greeter: bool, initial_setup: bool) -> bool {
    greeter && !initial_setup
}

/// Whether the compositor's "shell absent" overlay covers the session
/// while its supervised client is down. Not in GNOME Initial Setup's
/// session: the overlay would hide gnome-initial-setup, the session's
/// only application, behind a missing panel.
pub fn client_absence_covers_session(initial_setup: bool) -> bool {
    !initial_setup
}

/// Whether the overview may be open: a session without one (the login
/// screen, GNOME Initial Setup) keeps it closed whatever its supervised
/// client asks (`ToggleOverview`), as GNOME's `hasOverview: false` modes
/// have no overview to show.
pub fn overview_allowed(greeter: bool, requested: bool) -> bool {
    requested && session_has_overview(greeter)
}

/// Whether idle, suspend and logind's `Lock` lock the session. The login
/// screen never locks: GDM 51's greeter profile sets
/// `org.gnome.desktop.lockdown disable-lock-screen`
/// (`data/dconf/defaults/00-upstream-settings`), so GNOME Shell's
/// `screenShield.lock` refuses there, and the greeter has no lock surface
/// to show.
pub fn session_locks(greeter: bool) -> bool {
    !greeter
}

/// Whether the session has the overview and workspaces: GNOME Shell's
/// `gdm` mode has neither (`hasOverview`, `hasWorkspaces` false), so the
/// login screen takes no Super, hot corner or shell swipe.
pub fn session_has_overview(greeter: bool) -> bool {
    !greeter
}

/// Whether the overview opens at start (`--startup-overview`, as GNOME
/// greets a login): never on the login screen.
pub fn startup_overview(requested: bool, greeter: bool) -> bool {
    requested && session_has_overview(greeter)
}

/// Whether to send `READY=1` for `tuna-greeter.service` now: in greeter
/// mode, once, when the greeter's layer first maps (a restarted greeter
/// sends nothing more).
pub fn greeter_ready_due(greeter: bool, layer_mapped: bool, sent: bool) -> bool {
    greeter && layer_mapped && !sent
}

/// The first of `names` the inputs find, in [`resolve_shell_bin`]'s
/// order; the last name, bare, when none is installed.
fn resolve_bin_in(
    names: &[&str],
    configured: Option<&std::path::Path>,
    env_bin: Option<std::ffi::OsString>,
    exe_dir: Option<std::path::PathBuf>,
    path_var: Option<std::ffi::OsString>,
) -> std::path::PathBuf {
    if let Some(path) = configured {
        return path.to_owned();
    }
    if let Some(path) = env_bin.filter(|p| !p.is_empty()) {
        return std::path::PathBuf::from(path);
    }
    for name in names {
        if let Some(found) = exe_dir.as_deref().and_then(|dir| sibling_binary(dir, name)) {
            return found;
        }
    }
    let dirs: Vec<std::path::PathBuf> = path_var
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for name in names {
        if let Some(found) = dirs.iter().find_map(|dir| sibling_binary(dir, name)) {
            return found;
        }
    }
    std::path::PathBuf::from(names[names.len() - 1])
}

#[cfg(test)]
mod scene_slot_tests {
    use super::{scene_slots, SceneSlot::*};

    #[test]
    fn frame_bell_stays_under_higher_windows_and_only_in_its_slice() {
        let mut over = scene_slots(2, 0, false, &[0]);
        super::insert_bell_slot(&mut over, 1, 0);
        assert_eq!(over, [Snapshot(0), Element(0), Bell(0), Element(1)]);
        let mut under = scene_slots(2, 2, true, &[]);
        super::insert_bell_slot(&mut under, 1, 0);
        assert_eq!(under, [Element(2), Element(3)]);
    }

    #[test]
    fn snapshots_draw_in_front_of_the_elements_at_and_after_their_index() {
        // Five elements split at 2: snapshot 0 sits at index 1 (over half),
        // snapshot 1 at the boundary 2 (under half's end only), snapshots
        // 2 and 3 both at 4 (the later in front), snapshot 4 past the end.
        let at = [1, 2, 4, 4, 5];
        assert_eq!(
            scene_slots(2, 0, false, &at),
            vec![Element(0), Snapshot(0), Element(1)]
        );
        assert_eq!(
            scene_slots(3, 2, true, &at),
            vec![
                Snapshot(1),
                Element(2),
                Element(3),
                Snapshot(3),
                Snapshot(2),
                Element(4),
                Snapshot(4),
            ]
        );
        assert_eq!(scene_slots(0, 0, false, &[0]), vec![]);
        assert_eq!(scene_slots(0, 0, true, &[0]), vec![Snapshot(0)]);
    }
}

#[cfg(test)]
mod shell_bin_tests {
    use super::*;

    fn touch(dir: &std::path::Path, name: &str) {
        std::fs::write(dir.join(name), b"").unwrap();
    }

    #[test]
    fn shell_resolves_sibling_then_path_then_default_name() {
        let exe = tempfile::tempdir().unwrap();
        let path = tempfile::tempdir().unwrap();
        let exe_dir = Some(exe.path().to_owned());
        let path_var = Some(path.path().as_os_str().to_owned());
        let resolve = || resolve_shell_bin_in(None, None, exe_dir.clone(), path_var.clone());

        // Nothing installed: the default shell name, looked up at spawn.
        assert_eq!(resolve(), std::path::PathBuf::from("tuna-shell-gtk"));
        // Only on PATH.
        touch(path.path(), "tuna-shell-gtk");
        assert_eq!(resolve(), path.path().join("tuna-shell-gtk"));
        // Sibling of the compositor wins over PATH.
        touch(exe.path(), "tuna-shell-gtk");
        assert_eq!(resolve(), exe.path().join("tuna-shell-gtk"));
    }

    #[test]
    fn runa_is_the_default_and_the_gtk_shell_only_without_it() {
        let exe = tempfile::tempdir().unwrap();
        let path = tempfile::tempdir().unwrap();
        let exe_dir = Some(exe.path().to_owned());
        let path_var = Some(path.path().as_os_str().to_owned());
        let resolve = |env: Option<&str>| {
            resolve_shell_bin_in(None, env.map(Into::into), exe_dir.clone(), path_var.clone())
        };
        touch(path.path(), "tuna-shell-gtk");
        touch(path.path(), "runa-tuna");
        assert_eq!(resolve(None), path.path().join("runa-tuna"));
        // What is beside the compositor belongs to it, so it comes first.
        touch(exe.path(), "tuna-shell-gtk");
        assert_eq!(resolve(None), exe.path().join("tuna-shell-gtk"));
        touch(exe.path(), "runa-tuna");
        assert_eq!(resolve(None), exe.path().join("runa-tuna"));
        // The GTK shell can still be asked for.
        let asked = "/usr/bin/tuna-shell-gtk";
        assert_eq!(resolve(Some(asked)), std::path::PathBuf::from(asked));
    }

    #[test]
    fn explicit_choices_win() {
        let exe = tempfile::tempdir().unwrap();
        touch(exe.path(), "tuna-shell-gtk");
        let exe_dir = Some(exe.path().to_owned());
        assert_eq!(
            resolve_shell_bin_in(None, Some("/custom/shell".into()), exe_dir.clone(), None),
            std::path::PathBuf::from("/custom/shell")
        );
        assert_eq!(
            resolve_shell_bin_in(
                Some(std::path::Path::new("/x/shell")),
                None,
                exe_dir.clone(),
                None
            ),
            std::path::PathBuf::from("/x/shell")
        );
        // An empty TUNA_SHELL_BIN means unset.
        assert_eq!(
            resolve_shell_bin_in(None, Some("".into()), exe_dir, None),
            exe.path().join("tuna-shell-gtk")
        );
    }

    #[test]
    fn greeter_resolves_like_the_shell_under_its_own_name() {
        let exe = tempfile::tempdir().unwrap();
        let path = tempfile::tempdir().unwrap();
        let exe_dir = Some(exe.path().to_owned());
        let path_var = Some(path.path().as_os_str().to_owned());
        let resolve = |env: Option<&str>| {
            resolve_greeter_bin_in(None, env.map(Into::into), exe_dir.clone(), path_var.clone())
        };
        // A shell beside the compositor is never the greeter.
        touch(exe.path(), "tuna-shell-gtk");
        assert_eq!(resolve(None), std::path::PathBuf::from("tuna-greeter"));
        touch(path.path(), "tuna-greeter");
        assert_eq!(resolve(None), path.path().join("tuna-greeter"));
        touch(exe.path(), "tuna-greeter");
        assert_eq!(resolve(None), exe.path().join("tuna-greeter"));
        assert_eq!(resolve(Some("")), exe.path().join("tuna-greeter"));
        assert_eq!(
            resolve(Some("/x/greeter")),
            std::path::PathBuf::from("/x/greeter")
        );
    }

    #[test]
    fn the_login_screen_never_locks_and_has_no_overview() {
        // A user session locks on idle, suspend and logind's Lock, and
        // has the overview (Super, hot corner, swipes, startup overview).
        assert!(session_locks(false));
        assert!(session_has_overview(false));
        assert!(startup_overview(true, false));
        assert!(!startup_overview(false, false));
        // GNOME Shell's gdm mode under GDM's greeter profile: none of it.
        assert!(!session_locks(true));
        assert!(!session_has_overview(true));
        assert!(
            !startup_overview(true, true),
            "--startup-overview is ignored with --greeter"
        );
    }

    #[test]
    fn the_overview_blur_is_bounded_like_the_blur_style() {
        let blur = OverviewBlur::from_wire(15, 600);
        assert_eq!((blur.sigma, blur.brightness), (15.0, 0.6));
        let wild = OverviewBlur::from_wire(u32::MAX, u32::MAX);
        assert_eq!((wild.sigma, wild.brightness), (100.0, 1.0));
    }

    #[test]
    fn the_lock_blur_is_bounded_and_never_brighter_than_gnomes() {
        let blur = LockBlur::from_wire(15, 300);
        assert_eq!((blur.sigma, blur.brightness), (15.0, 0.3));
        // Blur my Shell's light pipeline (brightness 1), and anything wild.
        let light = LockBlur::from_wire(15, 1000);
        assert_eq!(light.brightness, tuna_wallpaper::LOCK_BRIGHTNESS);
        let wild = LockBlur::from_wire(u32::MAX, u32::MAX);
        assert_eq!(
            (wild.sigma, wild.brightness),
            (100.0, tuna_wallpaper::LOCK_BRIGHTNESS)
        );
        // The locked fallback colour is dimmed alike.
        assert_eq!(lock_brightness(None), tuna_wallpaper::LOCK_BRIGHTNESS);
        assert_eq!(lock_brightness(Some(blur)), 0.3);
    }

    #[test]
    fn initial_setup_supervises_the_greeter_as_a_panel_it_can_lose() {
        // #1442: GNOME's initial-setup mode keeps a panel; the greeter
        // draws it when told so, and the login screen gets no mode.
        assert_eq!(greeter_mode(true), Some("initial-setup"));
        assert_eq!(greeter_mode(false), None);
        assert_eq!(GREETER_MODE_ENV, "TUNA_GREETER_MODE");
        // Losing the login screen's greeter ends the session for GDM;
        // losing the setup panel leaves gnome-initial-setup running and
        // uncovered.
        assert!(client_exhaustion_ends_session(true, false));
        assert!(!client_exhaustion_ends_session(true, true));
        assert!(!client_exhaustion_ends_session(false, false));
        assert!(client_absence_covers_session(false));
        assert!(!client_absence_covers_session(true));
    }

    #[test]
    fn a_session_without_an_overview_refuses_to_open_one() {
        // A user session opens what its shell asks for.
        assert!(overview_allowed(false, true));
        assert!(!overview_allowed(false, false));
        // The login screen and GNOME Initial Setup (both `greeter`) keep
        // it closed even when their supervised client asks (#1442).
        assert!(!overview_allowed(true, true));
        assert!(!overview_allowed(true, false));
    }

    #[test]
    fn ready_is_sent_once_when_the_greeter_first_maps() {
        assert!(!greeter_ready_due(true, false, false), "nothing mapped yet");
        assert!(greeter_ready_due(true, true, false));
        assert!(
            !greeter_ready_due(true, true, true),
            "a restarted greeter's map sends nothing more"
        );
        assert!(
            !greeter_ready_due(true, false, true),
            "between greeter restarts"
        );
        assert!(
            !greeter_ready_due(false, true, false),
            "a user session is no notify unit"
        );
    }
}

/// Summary of one nested run, for diagnostics (no sensitive content).
#[derive(Debug, Clone, Copy, Default)]
pub struct RunStats {
    /// Frames produced.
    pub frames: u64,
    /// Wayland clients accepted.
    pub clients: u64,
    /// Shell restarts consumed (initial spawn excluded).
    pub shell_restarts: u32,
    /// Greeter mode only: the greeter's restart budget ran out, so the
    /// session ended for GDM to restart the login screen.
    pub greeter_exhausted: bool,
}

/// Ways the nested runtime can fail to start or run.
#[derive(Debug)]
pub enum RuntimeError {
    /// GLES/window backend creation failed (no host display or EGL).
    Backend(String),
    /// Control socket binding failed.
    Socket(String),
    /// calloop event-loop setup or dispatch failed.
    Loop(String),
    /// Client dispatch or frame production failed.
    Dispatch(String),
    /// A typed GLES context activation error reported EGL_CONTEXT_LOST.
    ContextLostDispatch(String),
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Backend(e) => write!(f, "nested backend unavailable: {e}"),
            Self::Socket(e) => write!(f, "nested socket failed: {e}"),
            Self::Loop(e) => write!(f, "event loop failed: {e}"),
            Self::Dispatch(e) => write!(f, "client dispatch failed: {e}"),
            Self::ContextLostDispatch(e) => write!(f, "client dispatch failed: {e}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

#[cfg(test)]
mod context_lost_error_tests {
    use super::{runtime_error_is_context_lost, runtime_gles_error};
    use smithay::backend::{
        egl::{EGLError, MakeCurrentError},
        renderer::gles::GlesError,
    };

    #[test]
    fn context_activation_error_wrapping_egl_context_lost_triggers_recovery() {
        let error =
            GlesError::ContextActivationError(MakeCurrentError::from(EGLError::ContextLost));
        assert_eq!(error.to_string(), "Failed to active egl context");

        assert!(runtime_error_is_context_lost(&runtime_gles_error(error)));
    }

    #[test]
    fn a_context_loss_below_a_dmabuf_binding_error_triggers_recovery() {
        let error = GlesError::BindBufferEGLError(smithay::backend::egl::Error::CreationFailed(
            EGLError::ContextLost,
        ));
        assert_eq!(
            error.to_string(),
            "Failed to convert between dmabuf and EGLImage"
        );

        assert!(runtime_error_is_context_lost(&runtime_gles_error(error)));
    }

    #[test]
    fn an_error_without_a_context_loss_is_not_classified_as_one() {
        for error in [
            GlesError::FramebufferBindingError,
            GlesError::ContextActivationError(MakeCurrentError::from(EGLError::BadAccess)),
        ] {
            assert!(!runtime_error_is_context_lost(&runtime_gles_error(error)));
        }
    }
}

fn runtime_error_is_context_lost(error: &RuntimeError) -> bool {
    matches!(error, RuntimeError::ContextLostDispatch(_))
        || matches!(error, RuntimeError::Dispatch(message) if error_message_is_context_lost(message))
}

fn error_message_is_context_lost(message: &str) -> bool {
    message.contains("ContextLost") || message.contains("power management event has occurred")
}

fn runtime_gles_error(error: smithay::backend::renderer::gles::GlesError) -> RuntimeError {
    let message = error.to_string();
    if crate::gpu_reset::error_is_context_lost(&error) {
        RuntimeError::ContextLostDispatch(message)
    } else {
        RuntimeError::Dispatch(message)
    }
}

fn runtime_swap_buffers_error(error: smithay::backend::SwapBuffersError) -> RuntimeError {
    let message = error.to_string();
    if matches!(error, smithay::backend::SwapBuffersError::ContextLost(_)) {
        RuntimeError::ContextLostDispatch(message)
    } else {
        RuntimeError::Dispatch(message)
    }
}

/// AT-SPI focus and caret for the magnifier (#349): the arrival number
/// last taken and where it landed, global logical. Extents convert
/// once, on arrival, as GNOME's handlers do.
#[derive(Debug, Default)]
struct AtspiPoints {
    focus: (u64, Option<(f64, f64)>),
    caret: (u64, Option<(f64, f64)>),
}

/// Live nested session: display, protocol state, backend, and outputs.
/// Output handles live in the state's inventory (entry zero is the
/// primary); the runtime reaches them through [`State`] accessors.
struct RemoteHeld {
    grant: std::sync::Arc<std::sync::atomic::AtomicBool>,
    keys: std::collections::HashSet<u32>,
    buttons: std::collections::HashSet<u32>,
    /// NotifyKeyboardKeysym presses: keysym to its key and the level
    /// modifier this grant pressed around it (evdev).
    keysyms: std::collections::HashMap<u32, (u32, Option<u32>)>,
    /// Touch contacts this grant holds, by compositor slot.
    touches: std::collections::HashSet<u32>,
    /// The grant has a virtual touchscreen: the seat advertises touch.
    touchscreen: bool,
}

/// A remote contact's compositor slot: a prefix no physical device
/// reports, then the session, then the caller's slot (17 bits: the
/// `NotifyTouch*` slots and the EIS ones above them), so two grants (or a
/// grant and the touchscreen) never share a contact.
fn remote_touch_slot(session_id: u64, slot: u32) -> u32 {
    0x4000_0000 | (((session_id & 0x1fff) as u32) << 17) | (slot & 0x1_ffff)
}

#[cfg(test)]
mod remote_touch_slot_tests {
    use super::remote_touch_slot;
    use crate::mutter::remote_desktop::{EIS_TOUCH_SLOTS, MAX_TOUCH_SLOT};

    #[test]
    fn eis_legacy_and_other_sessions_contacts_never_collide() {
        let slots = [
            remote_touch_slot(1, 0),
            remote_touch_slot(1, MAX_TOUCH_SLOT),
            remote_touch_slot(1, EIS_TOUCH_SLOTS),
            remote_touch_slot(2, 0),
            remote_touch_slot(2, EIS_TOUCH_SLOTS),
        ];
        let unique: std::collections::HashSet<_> = slots.iter().collect();
        assert_eq!(unique.len(), slots.len(), "{slots:x?}");
    }
}

enum UnlockEvent {
    Pending,
    Finished(bool),
}
struct UnlockWorker {
    attempt: crate::auth_owner::Attempt,
    worker: std::thread::JoinHandle<crate::pam_backend::Verification>,
    cancel: crate::pam_cancel::Cancellation,
    phase: Arc<std::sync::atomic::AtomicU8>,
    denied: bool,
}

pub struct Runtime {
    /// What layer surfaces last reserved on the primary output, so a
    /// fixed dock appearing, moving or going refits maximized and tiled
    /// windows.
    layer_reserved: (i32, i32, i32, i32),
    /// Where each output's GTK dash surface last was: a hidden Dash to
    /// Dock dock unmaps, and intellihide keeps watching that rectangle
    /// so the dock comes back once windows leave it.
    dock_rects: std::collections::BTreeMap<String, Rectangle<i32, Logical>>,
    /// Which windows the shell asked to blur behind as a whole.
    blur_policy: crate::background_effect::WindowBlurPolicy,
    /// The `refraction_lighting` feature the shell sent, until the next
    /// tick takes it.
    refraction_lighting_asked: std::rc::Rc<
        std::cell::Cell<
            Option<tuna_shell_control::features::refraction_lighting::RefractionLighting>,
        >,
    >,
    /// The `refraction_sampling` feature the shell sent, until the next
    /// tick takes it.
    refraction_sampling_asked: std::rc::Rc<
        std::cell::Cell<
            Option<tuna_shell_control::features::refraction_sampling::RefractionSampling>,
        >,
    >,
    /// The `refraction_shape` feature the shell sent, until the next tick
    /// takes it.
    refraction_shape_asked: std::rc::Rc<
        std::cell::Cell<Option<tuna_shell_control::features::refraction_shape::RefractionShape>>,
    >,
    /// The `static_blur` feature the shell sent, until the next tick
    /// applies it.
    static_blur_asked:
        std::rc::Rc<std::cell::Cell<Option<tuna_shell_control::features::static_blur::StaticBlur>>>,
    /// The `overview_window_blur` feature the shell sent, until the next
    /// tick applies it.
    overview_window_blur_asked: std::rc::Rc<
        std::cell::Cell<
            Option<tuna_shell_control::features::overview_window_blur::OverviewWindowBlur>,
        >,
    >,
    /// The `super_tap_action` feature the shell sent, until the next tick
    /// applies it.
    super_tap_asked: std::rc::Rc<
        std::cell::Cell<Option<tuna_shell_control::features::super_tap_action::SuperTapAction>>,
    >,
    /// The `lock_effects` feature the shell sent, until the next tick
    /// applies it.
    lock_effects_asked: std::rc::Rc<
        std::cell::Cell<Option<tuna_shell_control::features::lock_effects::LockEffects>>,
    >,
    /// The `strip_scroll` features the shell sent, until the next tick
    /// applies them in order.
    strip_scrolls: std::rc::Rc<
        std::cell::RefCell<Vec<tuna_shell_control::features::strip_scroll::StripScroll>>,
    >,
    /// The `floating_layer` features the shell sent, until the next tick
    /// acts on them.
    floating_layer_asked: std::rc::Rc<
        std::cell::RefCell<Vec<tuna_shell_control::features::floating_layer::FloatingLayer>>,
    >,
    /// The newest `secret_clipboard` feature the shell sent, until the next
    /// tick puts it on the clipboard.
    secret_asked: std::rc::Rc<
        std::cell::Cell<Option<tuna_shell_control::features::secret_clipboard::SecretClipboard>>,
    >,
    blur_sources: BlurSources,
    /// Blur my Shell's overview blur (`SetOverviewBlur`): the wallpaper
    /// blurred behind the overview, or `None` for GNOME's flat backdrop.
    overview_blur: Option<OverviewBlur>,
    /// Blur my Shell's lock-screen blur (`SetLockBlur`), or `None` for
    /// GNOME's own look.
    lock_blur: Option<LockBlur>,
    /// Dash to Dock's pressure threshold the shell asked for (0: off), and
    /// the barriers for backends without relative motion.
    dock_pressure_threshold: u32,
    dock_pressure: crate::dock_pressure::DockPressure,
    display: Display<State>,
    state: State,
    backend: Backend,
    manager: WindowManager,
    control: ControlHub,
    shell: ShellDriver,
    /// The opt-in extension broker; a shell restart leaves it alone.
    extension_broker: Option<ExtensionBroker>,
    /// The bound Wayland socket's name (`WAYLAND_DISPLAY`): `--socket`, or
    /// the first free `wayland-N`.
    socket_name: String,
    /// [`NestedSession::greeter`]: the login screen, not a user session.
    greeter: bool,
    /// [`NestedSession::initial_setup`]: the greeter is only a panel.
    initial_setup: bool,
    /// Greeter mode: `READY=1` went to systemd once the greeter mapped.
    greeter_ready_sent: bool,
    orca: crate::orca::Reader,
    a11y_keyboard: Option<crate::a11y_keyboard::Monitor>,
    /// The IBus bridge, when IBus is installed.
    ime: Option<crate::ime::ImeBridge>,
    overlay: Overlay,
    wallpaper: Wallpaper,
    /// Mipmapped copies of windows drawn below half size.
    mipmaps: crate::scaled_surface::Mipmaps,
    /// The compositor-drawn pointer and locate-pointer (#342).
    cursor: crate::cursor::Cursor,
    triggers: TriggerState,
    /// Compositor-owned session lock: flag plus idle accumulator fed
    /// from input timestamps. The hub mirror carries the flag to shell
    /// snapshots; the shell never owns it.
    lock: SessionLock,
    /// The parental session limit is reached: nothing unlocks the session
    /// (#1637). Only the shell's explicit `SetParentalLock` changes it, so
    /// it outlives a shell that disconnects or crashes.
    parental_locked: bool,
    blank: crate::lock::IdleBlank,
    /// GNOME's desktop-level transitions (lock curtain, hot-corner
    /// ripples, startup, monitor change), sampled once per frame.
    transitions: crate::transitions::Transitions,
    screenshot_flashes: crate::screenshot_flash::Flashes,
    /// Closing menus (`crate::menu_close`: the panel's, the on-screen
    /// keyboard's popups, the login screen's), drawn over the layer they
    /// hang off.
    menu_close: crate::menu_close::MenuClose,
    screenshot_replies: Vec<crate::screenshot::PendingReply>,
    /// Worker threads (idle watches, Orca, wallpaper, Night Light, IME,
    /// X11 icons, PAM, logind) ping the loop through this (#503).
    wake: crate::wake::Wake,
    /// The live `disable-lock-screen` key (#357), watched on its own GIO
    /// thread: a change wakes the loop, nothing polls it.
    lockdown_settings: crate::lockdown_settings::LockdownSettings,
    /// The keys that lock the session, watched the same way.
    lock_shortcut: crate::lock_shortcut::LockShortcut,
    /// GNOME's remembered Num Lock (#346): restore once, save changes.
    numlock: crate::numlock::NumlockMemory,
    /// On-demand XWayland server supervisor. Idle until the first X11
    /// need is recorded via [`Runtime::request_x11`]; the window-model
    /// join installs the real spawner, until then ticks are no-ops.
    xwayland: XWaylandSupervisor,
    /// Loop handle for event-source installation (XWayland spawn).
    /// Cloned from the owned event loop at launch; `'static`
    /// because the loop outlives the runtime in `run`.
    loop_handle: LoopHandle<'static, Runtime>,
    /// Calloop timers armed through [`Runtime::arm_timer`] and not fired
    /// yet, and the proof-only main-loop stall's. They are not descriptors,
    /// so the idle wait cannot see one fall due: while any is armed the loop
    /// keeps dispatching.
    loop_timers: usize,
    /// Consecutive idle ticks: ticks after a wait that nothing ended
    /// (see [`idle_fallback`]).
    idle_streak: u32,
    hold_report: crate::hold_report::HoldReport,
    input_since_tick: bool,
    host_event_since_tick: bool,
    input_sources: Vec<calloop::RegistrationToken>,
    input_alone: bool,
    full_tick_at: Option<Instant>,
    full_tick_owed: bool,
    /// The DRM device's page-flip events, on a loop of their own so that a
    /// wake that brought nothing else is served without a full tick
    /// ([`FlipLoop`]).
    #[cfg(feature = "drm")]
    flips: Option<FlipLoop>,
    /// What the last page-flip dispatch changed must be drawn: it applied
    /// commits a fifo barrier or commit timer held back, delivered an
    /// event other than a completed flip, or freed an output whose frame
    /// the last render had to defer.
    flip_changed: bool,
    /// The last render left an output without the frame it needed,
    /// because that output's previous flip was still pending.
    frame_owed: bool,
    /// Keep the first recovered frame lock-only if the reset happened
    /// while locked, even if an unlock arrives before that frame.
    recovery_frame_gate: crate::gpu_reset::RecoveryFrameGate,
    /// A hardware button release that would end a direct strip move or
    /// resize, held until the current dispatch finishes (see the input
    /// source in `launch`).
    #[cfg(feature = "drm")]
    strip_release_held: Option<ManagerInput>,
    /// The lid state the display configuration was last chosen for.
    #[cfg(feature = "drm")]
    lid_applied: bool,
    /// A lid check is queued for the end of the input dispatch.
    #[cfg(feature = "drm")]
    lid_check_queued: bool,
    /// Explicit-sync acquire points holding commits (#364).
    #[cfg(feature = "drm")]
    acquire_waits: crate::explicit_sync::AcquireWaits,
    /// XWayland server client awaiting its `Ready` event, after
    /// which the X11 window manager starts against it (xwayland
    /// feature only).
    #[cfg(feature = "xwayland")]
    pending_x11_client: Option<smithay::reexports::wayland_server::Client>,
    #[cfg(feature = "xwayland")]
    x11_sockets: Option<smithay::xwayland::XWaylandSockets>,
    #[cfg(feature = "xwayland")]
    x11_watchers: Vec<calloop::RegistrationToken>,
    #[cfg(feature = "xwayland")]
    x11_source: Option<calloop::RegistrationToken>,
    #[cfg(feature = "xwayland")]
    active_x11_client: Option<smithay::reexports::wayland_server::Client>,
    #[cfg(feature = "xwayland")]
    x11_failed: bool,

    /// Output scale (#59), see [`NestedSession::scale`].
    scale: f64,
    /// GNOME's input settings as last applied (#60).
    input_settings: tuna_shell_control::InputSettings,
    /// A hardware session rendering in software draws no animations, as
    /// GNOME Shell. Decided at launch; it outlives settings updates and
    /// GPU recovery, and `input_settings.motion` already follows it.
    inhibit_animations: bool,
    wellbeing_effects: crate::wellbeing_effects::Effects,
    /// GNOME's keyboard accessibility aids, ahead of everything else (#350).
    input_aids: aids::RuntimeAids,
    /// Pointer motion waiting for its output frame (Mutter's stage
    /// event queue); see [`crate::motion_coalesce`].
    motion_queue: crate::motion_coalesce::MotionCoalescer,
    /// Keys GNOME's on-screen keyboard holds down (#349).
    osk: osk::RuntimeOsk,
    touch: touch::RuntimeTouch,
    /// An Escape press cancelled a client drag; its repeats and release
    /// belong to that cancel, not to the overview or a client.
    dnd_escape_held: bool,
    /// A client's drag through the overview (#1189).
    dnd_overview: crate::dnd_overview::DndOverview,
    typed_ahead: crate::typed_ahead::TypedAhead,
    /// PipeWire, connected on the first screen cast (#61).
    pipewire: Option<crate::screencast::PipeWire>,
    /// Running screen casts.
    casts: Vec<crate::screencast::Cast>,
    /// The last capture frame went through the magnifier.
    capture_magnified: bool,
    /// Per-monitor, size-qualified HDR capture targets; `None` caches a
    /// failed readback qualification instead of retrying every frame.
    #[cfg(feature = "drm")]
    capture_hdr: std::collections::HashMap<
        String,
        (
            smithay::utils::Size<i32, smithay::utils::Physical>,
            Option<crate::screencast::HdrCapture>,
        ),
    >,
    /// Monitor list the Mutter D-Bus side serves.
    cast_outputs: crate::mutter::Outputs,
    /// The keymap EIS connections read (`publish_keymap`).
    remote_keymap: crate::mutter::Keymap,
    /// `CurrentKeymap`'s source (`publish_modifiers`).
    remote_current: std::sync::Arc<std::sync::Mutex<crate::mutter::remote_keymap::CurrentKeymap>>,
    /// The keymap generation last published (`publish_modifiers`).
    published_keymap: u64,
    /// The xkb state EIS connections report (`publish_modifiers`).
    remote_modifiers: crate::mutter::Modifiers,
    /// Orientation lock plus the latest accelerometer sample (#345).
    orientation: crate::orientation::OrientationPolicy,
    /// Flags shared with the Mutter D-Bus thread (managed property,
    /// sensor inhibition).
    orientation_share: std::sync::Arc<crate::orientation::OrientationShare>,
    /// DisplayConfig `PowerSaveMode` applied to the outputs (#355), and
    /// its copy for the Mutter D-Bus thread.
    power_save: crate::power_save::PowerSave,
    power_save_share: std::sync::Arc<crate::power_save::PowerSaveShare>,
    /// The last dummy page flip while powered off
    /// ([`FRAME_INTERVAL`](crate::power_save::FRAME_INTERVAL)).
    power_save_beat: Option<Instant>,
    /// The hidden windows the last power-save frame left to the hidden
    /// beat (#1122): their callbacks do not wake the power-save beat.
    power_save_throttled: Vec<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
    /// Night Light evaluation: settings, schedule, smear (#339).
    /// The controller also owns the live state shared with the D-Bus
    /// thread (active, temperature, "disabled until tomorrow").
    night_light: crate::night_light::NightLightController,
    /// colord devices, calibration sessions and the CRTC white point
    /// (P-DS-03), shared with the colord and D-Bus threads.
    color: std::sync::Arc<crate::color_manager::ColorShare>,
    /// The colord client thread (hardware sessions only).
    colord: Option<crate::color_manager::ColordClient>,
    /// `org.gnome.desktop.wm.preferences` focus keys (owned GIO reader).
    wm_preferences: crate::wm_preferences::Reader,
    /// Last reported reader status, so a change logs once.
    wm_preferences_status: Option<crate::night_light_settings::CacheStatus>,
    /// `org.tuna.shell.wm layout-mode` as last read or written: the layout
    /// follows the key only when the key itself changes (#1492).
    layout_setting: Option<crate::windows::LayoutMode>,
    /// The last keyboard switch's write: a read taken before it ran is
    /// stale ([`crate::wm_preferences::RawLayout::predates`]).
    layout_written: u64,
    /// `open-window-position` as last read, and the last Super+Shift+W
    /// write with when it was made (the write's grace window).
    position_setting: Option<crate::windows::OpenWindowPosition>,
    position_written: Option<(crate::windows::OpenWindowPosition, Instant)>,
    /// The same for `center-focused-column` and Super+Shift+C.
    centering_setting: Option<crate::windows::CenterFocusedColumn>,
    centering_written: Option<(crate::windows::CenterFocusedColumn, Instant)>,
    /// GNOME's per-device tablet and stylus settings (owned GIO reader).
    tablet_settings: crate::tablet_settings::Reader,
    tablet_settings_status: Option<crate::night_light_settings::CacheStatus>,
    /// `org.gnome.desktop.privacy` `privacy-screen` (owned GIO worker;
    /// hardware session only, #356).
    #[cfg(feature = "drm")]
    privacy_screen_settings: Option<crate::privacy_screen_settings::PrivacyScreenSettings>,
    /// What org.gnome.Mutter.DisplayConfig reports (#340), shared with
    /// the D-Bus thread, and the key it was last published at.
    display_share: std::sync::Arc<crate::display_config::DisplayShare>,
    display_published: Option<(i32, i32, u64)>,
    /// Mutter's current configuration, its history and the pending
    /// confirmation of a persistent change.
    display_configs: crate::display_config::ConfigManager,
    /// GNOME's switch-monitor choice in effect (`current_switch_config`):
    /// `None` once another configuration is.
    switch_config: Option<crate::display_config::SwitchConfig>,
    capture_authority: crate::capture_security::Authority,
    /// Owns `org.tuna.Shell.Identity` while the session lasts (#3174).
    _shell_identity: Option<zbus::Connection>,
    cast_grants: std::collections::HashMap<u64, std::sync::Arc<std::sync::atomic::AtomicBool>>,
    remote_held: std::collections::HashMap<u64, RemoteHeld>,
    /// org.gnome.Mutter.InputCapture's input diversion (#1040).
    input_capture: crate::mutter::input_capture::Router,
    /// The shell's Stop of a remote access grant, for the revocation scan
    /// (#1162 F2).
    remote_access_stops: std::sync::Arc<crate::mutter::RemoteAccessStops>,
    /// Keys the tablet action mappers' virtual keyboard holds (evdev).
    tablet_virtual_keys: std::collections::BTreeSet<u32>,
    /// The pad OSD labels the shell last received.
    pad_osd_labels_sent: Option<tuna_shell_control::PadOsdLabels>,
    /// Window list org.gnome.Shell.Introspect serves (window sharing).
    introspect: crate::introspect::Handle,
    /// `org.tuna.Shell.ClipboardHistory1` D-Bus service (#1651).
    clipboard_dbus: Option<crate::clipboard_dbus::Handle>,
    clipboard_grants: crate::clipboard_dbus::ClipboardGrants,
    /// `org.tuna.shell.strip scripting`: whether `org.tuna.Shell.Strip`
    /// answers scripts (#2014).
    strip_scripting: bool,
    pending_clipboard_paste: Option<PendingClipboardPaste>,
    /// The touchpad swipe the shell holds (#60, GNOME's
    /// `TouchpadSwipeGesture`) and the tracker it drives.
    shell_swipe: crate::touchpad_swipe::TouchpadSwipe,
    /// `org.tuna.shell.strip touchpad-swipe` is `niri` (the default):
    /// scroll mode's three-finger swipes follow niri.
    strip_swipe_niri: bool,
    /// `org.tuna.shell.strip strip-swipe-fingers`: the sideways swipe
    /// that scrolls the strip while `strip_swipe_niri`.
    strip_swipe_fingers: crate::touchpad_swipe::StripSwipeFingers,
    /// `org.tuna.shell.strip workspace-swipe-fingers`: the up or down
    /// swipe that switches workspaces while `strip_swipe_niri`.
    workspace_swipe_fingers: crate::touchpad_swipe::StripSwipeFingers,
    /// `org.tuna.shell.strip strip-swipe-sensitivity` and
    /// `strip-swipe-friction`, for the next strip swipe.
    strip_swipe_tuning: crate::strip_swipe::SwipeTuning,
    /// `org.tuna.shell.strip`'s animation keys as last applied.
    animation_keys: Option<crate::animation_settings::AnimationKeys>,
    /// `window-rules` as last applied, so each bad rule is logged once.
    window_rules: Vec<crate::window_rules::RawRule>,
    swipe_target: SwipeTarget,
    /// The overview's animations (#499): the open/close transition,
    /// the swipe driving it, and the settled scene's own motion.
    overview_motion: crate::overview::OverviewMotion,
    overview_progress_at: Duration,
    tile_animation: Option<(u64, crate::animation::EaseRect, Duration)>,
    /// What the user did in scroll mode since the last tick (#2015).
    layout_events: crate::layout_events::LayoutEvents,
    mosaic_events: crate::mosaic_events::MosaicEvents,
    /// Last strip-view spring step, for the per-frame time delta.
    strip_view_at: Duration,
    /// Time base for the animations above: real, or manual for proofs.
    animation_clock: crate::animation_clock::AnimationClock,
    /// Overview search is showing results: the workspace card and
    /// previews hide (GNOME). Reset whenever the overview closes.
    overview_search: bool,
    /// A scroll over the overview's scroll-mode workspace column, on its
    /// way to a step. Reset whenever the overview closes.
    overview_wheel: crate::overview::WheelSteps,
    /// The same for a sideways scroll, which pans the active card's row.
    overview_pan_wheel: crate::overview::WheelSteps,
    /// The overview shows the app grid: workspaces become thumbnails
    /// along the top (GNOME's app grid state). Reset on close.
    overview_app_grid: bool,
    /// A press on an overview preview: the window and where it was
    /// grabbed, and whether it has become a drag (GNOME DnD).
    overview_drag: Option<(u64, Point<f64, Logical>, bool)>,
    /// Windows the overview's preview close button asked to close, each
    /// with the windows there were then (windowPreview.js
    /// `_closeRequested`): a modal dialog of one that maps later is its
    /// close confirmation, and the overview leaves for it.
    overview_close_requests: Vec<(u64, std::collections::HashSet<u64>)>,
    /// The Alt+Tab switcher's window thumbnails (frames from the shell).
    switcher_thumbnails: Vec<tuna_shell_control::SwitcherThumbnail>,
    /// What each output's last drawn frame cost, by output name (#503).
    frame_costs: std::collections::BTreeMap<String, FrameCost>,
    /// Nested output's damage history across submitted frames. None
    /// means unknown: the next frame paints complete (first frame,
    /// resize, or any global drawing change), like the native path.
    winit_tracker: Option<smithay::backend::renderer::damage::OutputDamageTracker>,
    winit_beneath: crate::blur_beneath::BeneathDamage,
    /// Signature of the last presented nested frame; unchanged means
    /// no client, cursor, or effect moved, so the tick submits nothing.
    winit_signature: Option<crate::native_repaint::FrameSignature>,
    /// Buffer age of the nested window's next back buffer, read right
    /// after each swap. EGL defines it only while the window's surface is
    /// current; the commits uploaded before a frame (#1084) leave the
    /// context current without it, where Smithay's query fails and reads
    /// as 0, so every client commit (the panel clock's minute) repainted
    /// the whole output (#1154).
    winit_age: usize,
    /// When hidden windows last got their throttled frame callbacks
    /// ([`HIDDEN_FRAME_INTERVAL`](crate::occlusion::HIDDEN_FRAME_INTERVAL)).
    hidden_beat: Option<Instant>,
    /// `TUNA_SKIP_TIMING_FLIPS=1` (#1180): a frame owed only timing work
    /// skips its page flip; [`Self::timing_frame_beat`] dispatches instead.
    skip_timing_flips: bool,
    timing_beat: Option<Instant>,
    timing_waiting: bool,
    /// Hidden windows hold frame callbacks for the next beat (#503).
    hidden_waiting: bool,
    /// The last input event or power-on; see [`ACTIVITY_LINGER`].
    active_at: Instant,
    /// Whether an idle inhibitor was live at the last tick (#503).
    idle_inhibited: bool,
    /// `tuna-idle-blank` changed since it was last read.
    blank_stale: bool,
    /// The runtime dir is watched: `blank_stale` reports every change.
    /// Without the watch the file is read on every tick.
    blank_watched: bool,
    /// Backoff left before the shell supervisor restarts the shell.
    shell_retry_ms: Option<u64>,
    /// A proof harness drives this session through files polled every
    /// pass (animation clock, synthetic swipes): keep display-rate ticks.
    proof_polling: bool,
    /// Set by the Rust-only probe: the nested loop sleeps as long-idle
    /// hardware does.
    pace_as_hardware: bool,
    /// Reserved X11 display, advertised before XWayland starts (#219).
    /// Actual window-manager readiness is independently state.xwm.is_some().
    x11_display: Option<u32>,
    #[cfg(feature = "xwayland")]
    x11_icon_reader: crate::x11_icons::Reader,
    /// The X11 frames client (P-WM-10): GTK title bars for X11 windows,
    /// started once the X11 window manager is ready.
    #[cfg(feature = "xwayland")]
    x11_frames: crate::x11_frames::X11Frames,
    /// Real-time anchor of the last input event. Input stamps live on
    /// the backend event clock while idle is measured here, so each
    /// tick evaluates the lock in the input base as
    /// `last_stamp + anchor.elapsed()`.
    idle_since: Instant,
    /// Lock-screen password checks report back here.
    unlock_results: calloop::channel::Sender<(crate::auth_owner::Attempt, UnlockEvent)>,
    /// A password check is running.
    unlock_slot: crate::auth_owner::Slot,
    unlock_worker: Option<UnlockWorker>,
    unlock_quarantined: Option<crate::auth_owner::Attempt>,
    unlock_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// logind's sleep delay inhibitor, held until the lock shows (G3).
    #[cfg(feature = "drm")]
    sleep_delay: crate::sleep::Delay,
    /// The lock screen's password and fingerprint conversations (#366).
    auth: auth::Conversations,
    /// org.gnome.Mutter.IdleMonitor.
    idle_monitor: crate::idle_monitor::IdleMonitor,
    /// The login screen's `org.gnome.ScreenSaver` and idle shield
    /// (`--greeter` only).
    login_screen_saver: Option<crate::login_screen_saver::LoginScreenSaver>,
    /// org.gnome.SessionManager's inhibitors and session activity.
    session_manager: crate::session_manager::Share,
    /// Screen magnifier (#349): Settings file cache plus each
    /// output's zoom region, drawn live, in captures and casts, and
    /// on the lock screen (whose frame holds nothing but the lock UI).
    magnifier: crate::magnifier::MagnifierState,
    /// The magnified frame's offscreen scene and zoom textures.
    zoom_targets: crate::magnifier::ZoomTargets,
    /// AT-SPI focus and caret events for magnifier tracking.
    focus_caret: crate::focus_caret::FocusCaretTracker,
    /// The last AT-SPI events taken (arrival numbers) and where they
    /// mapped at arrival, global logical.
    atspi_points: AtspiPoints,
    exit: bool,
    stats: RunStats,
    /// Owned, bounded-latest publisher for opt-in `TUNA_COMPOSITOR_STATE`.
    /// Filesystem writes never run on the compositor thread.
    state_publisher: Option<crate::state_snapshot::Publisher>,
    /// Opt-in synthetic touchpad phases for the nested proof harness.
    proof_swipe_last: String,
    /// The `sequence` of the last phase consumed, published in the state
    /// file so the harness never replaces a phase the loop has not read.
    proof_swipe_sequence: Option<u64>,
    #[cfg(feature = "drm")]
    performance_trace: crate::performance_trace::Trace,
}

struct PendingClipboardPaste {
    caller_app_id: String,
    caller_pid: Option<u32>,
    exclude_window: Option<u64>,
    shift_app_ids: Vec<String>,
    deadline: Instant,
}

fn app_ids_match(a: &str, b: &str) -> bool {
    let a = a.strip_suffix(".desktop").unwrap_or(a);
    let b = b.strip_suffix(".desktop").unwrap_or(b);
    a.eq_ignore_ascii_case(b)
}

/// The focused window a clipboard `Paste` may type into: its id, its
/// app id, its verified sandbox app id and its client's pid.
type PasteTarget = (u64, Option<String>, Option<String>, Option<u32>);

fn window_belongs_to_caller(
    caller_app_id: &str,
    caller_pid: Option<u32>,
    win_app_id: Option<&str>,
    win_sandboxed_app_id: Option<&str>,
    win_pid: Option<u32>,
) -> bool {
    if caller_pid.is_some() && win_pid == caller_pid {
        return true;
    }
    if caller_app_id.is_empty() {
        return false;
    }
    win_sandboxed_app_id.is_some_and(|s| app_ids_match(s, caller_app_id))
        || win_app_id.is_some_and(|s| app_ids_match(s, caller_app_id))
}

fn matches_shift_app(
    shift_app_ids: &[String],
    win_app_id: Option<&str>,
    win_sandboxed_app_id: Option<&str>,
) -> bool {
    shift_app_ids.iter().any(|candidate| {
        win_app_id.is_some_and(|w| app_ids_match(w, candidate))
            || win_sandboxed_app_id.is_some_and(|w| app_ids_match(w, candidate))
    })
}

/// Control socket path for a session: alongside the Wayland socket in the
/// runtime dir, so one session owns both (`tuna-<name>.control`).
/// `None` when `XDG_RUNTIME_DIR` is unset: the privileged socket never
/// falls back to a shared temp dir (#30). [`ControlHub::bind`] further
/// refuses a runtime dir that is not private to this user.
pub fn control_socket_path(socket_name: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(format!("tuna-{socket_name}.control")))
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Before anything else tears down: the session-owned screen reader
        // must go while its session and AT-SPI buses still exist (#836).
        // Every exit path drops the runtime, including SIGTERM from logind's
        // session stop or the supervisor.
        self.orca.shutdown();
        // Likewise the IBus bridge's group and that of an ibus-daemon the
        // bridge started itself: left running the daemon keeps logind's
        // session scope, and the session, from ending (#1014).
        if let Some(ime) = &mut self.ime {
            ime.shutdown();
        }
        // Window sessions (P-SY-08): record every window still in one and
        // write the store before the clients lose their windows, as
        // Mutter does when its display closes at logout.
        let recorded = self.manager.save_window_sessions(&mut self.state);
        eprintln!("tuna-compositor: window sessions saved at exit: {recorded} open windows");
        self.manager.keep_last_windows(&self.state.outputs);
        if let Some(worker) = &self.unlock_worker {
            worker.cancel.cancel();
        }
        // Shutdown requests cancellation; it never certifies retirement.
        crate::pam_backend::Backend::shutdown_live();
        #[cfg(feature = "xwayland")]
        {
            // Event sources can retain loop handles after dispatch stops.
            // Release our owned sources explicitly so XWayland's display
            // lock/socket owner is dropped before the compositor exits.
            for token in self.x11_watchers.drain(..) {
                self.loop_handle.remove(token);
            }
            if let Some(token) = self.x11_source.take() {
                self.loop_handle.remove(token);
            }
            self.x11_sockets = None;
            self.state.drop_xwm(&self.loop_handle);
            self.pending_x11_client = None;
            self.active_x11_client = None;
        }
    }
}

/// `(reported_ok, ok)` for a joined unlock worker. `reported_ok` is what the
/// PAM worker itself returned: a cancelled or failed verification never
/// reports OK (the tick path used to claim OK for every finished attempt).
/// A denial (stale epoch, lost origin, cancel) leaves a real success visible
/// for the trace but never lets it unlock.
fn unlock_outcome(authenticated: bool, denied: bool) -> (bool, bool) {
    (authenticated, authenticated && !denied)
}

/// Resting overview layout on the primary output for `state`/`manager`
/// without borrowing all of `Runtime` (#499).
fn overview_base_for(
    state: &State,
    manager: &WindowManager,
    input_settings: &tuna_shell_control::InputSettings,
    overview_motion: &crate::overview::OverviewMotion,
    overview_app_grid: bool,
) -> crate::overview::OverviewLayout {
    let size = state.primary_size();
    let output = Rectangle::new((0, 0).into(), size);
    let model = manager.model();
    let windows = manager.overview_windows();
    let dynamic = model.fixed_workspace_count().is_none();
    let rtl = input_settings.right_to_left;
    let arrangement = crate::overview::Arrangement::of(manager.session_mode(), rtl);
    let top = crate::windows::WORK_AREA_TOP;
    let shown = model.workspaces();
    overview_motion.resting(
        model.active_workspace(),
        overview_app_grid,
        |workspace, app_grid| {
            if app_grid {
                // The app grid leaves room for one row of cards, so
                // scroll mode keeps GNOME's there.
                crate::overview::app_grid_layout_directed(
                    output, top, shown, workspace, &windows, dynamic, rtl,
                )
            } else {
                let mut scene = crate::overview::layout_directed(
                    output,
                    top,
                    shown,
                    workspace,
                    &windows,
                    dynamic,
                    arrangement,
                );
                overview_motion.pan_row(&mut scene, workspace);
                scene
            }
        },
    )
}

/// Whether the overview is open, settled, and showing the window picker so
/// preview chrome can be published to the shell (#499).
fn overview_preview_base_ready(
    control: &ControlHub,
    overview_motion: &crate::overview::OverviewMotion,
    overview_search: bool,
    overview_app_grid: bool,
) -> bool {
    control.overview_open()
        && overview_motion.progress() >= 1.0
        && !overview_search
        && !overview_app_grid
}

/// Whether a preview lies wholly inside its clip. The shell draws chrome and
/// hit targets from the published rectangle without the clip, so a row panned
/// past the card's edge publishes only the previews that stay on the card; the
/// compositor still hovers and activates a cut-off one through its clip.
fn preview_fits_clip(p: &crate::overview::Preview) -> bool {
    p.clip.is_none_or(|clip| clip.contains_rect(p.rect))
}

/// Publish overview preview geometry, hovered window, the opacity of a
/// preview held or fading after a drag (revert or snap-back), where a held
/// or snapping-back one is drawn and window-drag state
/// into `control` (#499).
fn publish_overview_previews_into(
    control: &mut ControlHub,
    overview_motion: &crate::overview::OverviewMotion,
    base: Option<crate::overview::OverviewLayout>,
    dragged: Option<(u64, Point<f64, Logical>)>,
    pointer: Point<f64, Logical>,
) {
    let glide = (base.as_ref()).and_then(|base| overview_motion.preview_glide(base));
    control.set_overview_preview_glide(glide);
    let (previews, hovered) = if let Some(mut scene) = base {
        match dragged {
            Some((id, _)) => scene.previews.retain(|p| p.id != id),
            // The preview the drawn scene hovers keeps its hover
            // while the pointer is on its close button, and while
            // its leave delay runs.
            None => overview_motion.grow_published(&mut scene, pointer),
        }
        let list: Vec<tuna_shell_control::PreviewInfo> = scene
            .previews
            .iter()
            .filter(|p| p.active)
            .filter(|p| preview_fits_clip(p))
            .map(|p| tuna_shell_control::PreviewInfo {
                window: p.id,
                x: p.rect.loc.x,
                y: p.rect.loc.y,
                width: p.rect.size.w,
                height: p.rect.size.h,
            })
            .collect();
        let hovered = scene
            .hovered
            .filter(|id| list.iter().any(|p| p.window == *id));
        (list, hovered)
    } else {
        (Vec::new(), None)
    };
    control.set_overview_previews(previews, hovered);
    control.set_overview_preview_opacity(
        overview_motion
            .preview_opacity()
            .filter(|_| control.overview_open()),
    );
    // The dash fades while a preview is dragged (GNOME's window-drag),
    // and, for a drop that changes nothing, until its 750 ms revert
    // ends: `_onWindowDragEnd` runs when that transition completes.
    control.set_overview_window_drag(
        control.overview_open() && overview_motion.window_drag(dragged.is_some()),
    );
}

/// Publish overview preview geometry, hovered window, and window-drag
/// state into `control` when the overview picker is settled and visible
/// (#499).
fn publish_overview_previews_when_ready(
    control: &mut ControlHub,
    overview_motion: &crate::overview::OverviewMotion,
    overview_search: bool,
    overview_app_grid: bool,
    build_base: impl FnOnce() -> crate::overview::OverviewLayout,
    dragged: Option<(u64, Point<f64, Logical>)>,
    pointer: Point<f64, Logical>,
) {
    let base =
        overview_preview_base_ready(control, overview_motion, overview_search, overview_app_grid)
            .then(build_base);
    publish_overview_previews_into(control, overview_motion, base, dragged, pointer);
}

/// Whether a held, reverting or snapping-back preview ended during the
/// just-completed render step, so `Runtime::tick` must publish compositor
/// state (#499).
fn fade_just_ended(was_fading: bool, overview_motion: &crate::overview::OverviewMotion) -> bool {
    was_fading && overview_motion.preview_opacity().is_none()
}

/// Which overview surfaces are showing: the search field and the app grid.
struct OverviewShown {
    search: bool,
    app_grid: bool,
}

/// Post-render revert republish shared between [`Runtime::tick`] and unit
/// tests: after a render step of a drag, revert or snap-back, recompute readiness and
/// republish overview previews, that preview's icon state and window-drag
/// state into `control`. Returns `true` when the fade ended, so the caller
/// publishes compositor state (#499).
fn republish_after_overview_revert_into(
    was_fading: bool,
    control: &mut ControlHub,
    overview_motion: &crate::overview::OverviewMotion,
    shown: OverviewShown,
    build_base: impl FnOnce() -> crate::overview::OverviewLayout,
    dragged: Option<(u64, Point<f64, Logical>)>,
    pointer: Point<f64, Logical>,
) -> bool {
    if !was_fading && overview_motion.preview_opacity().is_none() {
        return false;
    }
    publish_overview_previews_when_ready(
        control,
        overview_motion,
        shown.search,
        shown.app_grid,
        build_base,
        dragged,
        pointer,
    );
    fade_just_ended(was_fading, overview_motion)
}

/// A presented nested frame: its repaint region, cost, and cursor surface.
/// `None` means the tick submitted nothing (unchanged signature).
type PresentedFrame = Option<(
    Vec<smithay::utils::Rectangle<i32, smithay::utils::Physical>>,
    crate::occlusion::FrameCost,
    Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
)>;

impl Runtime {
    /// Build the session: display plus globals, output, backend window,
    /// and private socket. Does not run the loop (see [`run`]).
    pub fn launch(
        session: &NestedSession,
    ) -> Result<(Self, EventLoop<'static, Self>), RuntimeError> {
        // First: gsd-power, gsd-usb-protection and the portals ask for it
        // while the outputs come up (login_screen_saver.rs).
        let login_screen_saver = session
            .greeter
            .then(crate::login_screen_saver::LoginScreenSaver::start);
        let display: Display<State> =
            Display::new().map_err(|e| RuntimeError::Loop(e.to_string()))?;
        let dh = display.handle();
        let mut state = State::new(&dh);
        if let Some(path) = crate::xdg_session::default_store_path() {
            state.window_sessions_mut().attach_store(path);
        }
        let event_loop = EventLoop::try_new().map_err(|e| RuntimeError::Loop(e.to_string()))?;
        let choice = session.backend.resolve(has_host_display());
        #[cfg(feature = "drm")]
        let mut flips = None;
        let mut input_sources = Vec::new();
        let backend = match choice {
            #[cfg(feature = "drm")]
            BackendChoice::Drm => {
                let (drm, sources) = crate::drm::DrmBackend::new()
                    .map_err(|e| RuntimeError::Backend(e.to_string()))?;
                // One wl_output per logical monitor: mirror clones and
                // switched-off connectors have none (#340; Mutter also
                // advertises each mirror clone, a known difference).
                for out in drm.outputs.iter().filter(|o| o.is_leader()) {
                    let global = out.output.create_global::<State>(&dh);
                    let (lw, lh) = out.logical_size();
                    state.add_output(&out.name, Some(out.output.clone()), lw, lh);
                    state.set_output_location(&out.name, out.loc);
                    state.note_output_global(&out.name, global);
                }
                // One lease device global per DRM device, native backend
                // only (meta_wayland_drm_lease_manager_new).
                match drm.lease_device(&dh) {
                    Ok(device) => {
                        eprintln!(
                            "tuna-compositor: drm-lease: wp_drm_lease_device_v1 advertised ({} connector(s) for lease)",
                            device.connector_count()
                        );
                        state.protocols.drm_lease = Some(device);
                    }
                    Err(e) => eprintln!("tuna-compositor: drm-lease: no lease device: {e}"),
                }
                let handle = event_loop.handle();
                handle
                    .insert_source(sources.session, |event, _, rt: &mut Runtime| {
                        rt.on_session_event(event);
                    })
                    .map_err(|e| RuntimeError::Loop(e.to_string()))?;
                flips = Some(FlipLoop::new(sources.drm, &handle)?);
                // Connector hotplug and lessee changes (Mutter's
                // resources-changed and lease-changed) arrive as udev
                // changes of the device.
                if let Some(udev) = sources.udev {
                    handle
                        .insert_source(udev, |event, _, rt: &mut Runtime| {
                            let smithay::backend::udev::UdevEvent::Changed { device_id } = event
                            else {
                                return;
                            };
                            if let Backend::Drm(drm) = &mut rt.backend {
                                drm.on_device_changed(device_id);
                            }
                            if matches!(&rt.backend, Backend::Drm(drm) if drm.is_device(device_id))
                            {
                                rt.on_drm_hotplug();
                            }
                        })
                        .map_err(|e| RuntimeError::Loop(e.to_string()))?;
                }
                let input_source = handle
                    .insert_source(sources.input, |event, _, rt: &mut Runtime| {
                        // A VT switch revokes the evdev fds before libseat's
                        // PauseSession reaches us; libinput answers by
                        // releasing every held button and then removing the
                        // device, in one dispatch. That release must roll a
                        // direct strip move/resize back, never commit it, so
                        // a strip-owning release waits for the dispatch to
                        // end and a device removal meanwhile cancels the grab
                        // (marlin-vm 38732705939 committed a column move).
                        if rt.strip_release_held.is_some()
                            && matches!(
                                event,
                                crate::drm::input_event::SourceEvent::DeviceRemoved { .. }
                            )
                        {
                            rt.manager.cancel_strip_pointer(&mut rt.state);
                        }
                        let corners_active = !rt.is_locked()
                            && !rt.manager.pointer_constraint_owns_motion(&rt.state)
                            && !rt.overlay.visible
                            && crate::layer::exclusive_popup_keyboard_layer(&rt.state).is_none();
                        let corner_layout = rt.state.hot_corner_outputs();
                        rt.triggers.set_pressure_only(true);
                        let (inputs, from) = match &mut rt.backend {
                            Backend::Drm(drm) => {
                                drm.set_hot_corner_active(corners_active);
                                let from = drm.pointer();
                                (drm.translate(event, &corner_layout), from)
                            }
                            Backend::Winit(_) => (Vec::new(), (0.0, 0.0).into()),
                        };
                        // InputCapture (#1040) takes what an active
                        // session captures before anything else sees it.
                        let inputs = rt.route_input_capture(inputs, from);
                        for input in inputs {
                            let input = rt.unzoom_touch(input);
                            if let ManagerInput::Button {
                                button,
                                pressed: false,
                                ..
                            } = input
                            {
                                if rt.strip_release_held.is_none()
                                    && rt.manager.strip_grab_button() == Some(button)
                                {
                                    rt.strip_release_held = Some(input);
                                    rt.loop_handle.insert_idle(|rt| {
                                        if let Some(input) = rt.strip_release_held.take() {
                                            rt.on_backend_input(input);
                                        }
                                    });
                                    continue;
                                }
                            }
                            rt.on_backend_input(input);
                        }
                        // Tablets (P-IN-05) after the dispatch's other input,
                        // in their own order; their settings paths follow
                        // hotplug and tool changes.
                        let tablet_events = match &mut rt.backend {
                            Backend::Drm(drm) => {
                                rt.tablet_settings
                                    .want(drm.peripheral_settings_wanted(), Instant::now());
                                drm.take_tablet_events()
                            }
                            Backend::Winit(_) => Vec::new(),
                        };
                        for event in tablet_events {
                            rt.on_tablet_input(event);
                        }
                        rt.pad_osd_tick();
                        // The lid's display configuration, once the
                        // dispatch's switch events have all arrived.
                        if !rt.lid_check_queued
                            && matches!(&rt.backend, Backend::Drm(drm) if drm.lid_closed() != rt.lid_applied)
                        {
                            rt.lid_check_queued = true;
                            rt.loop_handle.insert_idle(|rt| {
                                rt.lid_check_queued = false;
                                rt.on_lid_maybe_changed();
                            });
                        }
                        // Lock keys pressed in this dispatch light their
                        // LEDs now, and a keyboard it added takes them.
                        rt.sync_keyboard_leds();
                        rt.publish_modifiers();
                        // Touch mode follows hotplug and the tablet-mode
                        // switch; Mutter's managed panel follows it.
                        rt.sync_orientation_seat();
                        // The manager has the final say (a locked pointer
                        // stays put), but only after queued motion reaches it.
                        // Until then DRM owns the accumulated position; using
                        // the stale manager position would lose relative moves
                        // delivered before the next frame.
                        // A pointer lock/confine, the lock screen or input
                        // capture hands motion back to the main loop (#1931).
                        rt.sync_drm_pointer();
                    })
                    .map_err(|e| RuntimeError::Loop(e.to_string()))?;
                input_sources.push(input_source);
                Some(Backend::Drm(Box::new(drm)))
            }
            _ => None,
        };
        let output = Output::new(
            "tuna-0".to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Tuna Desktop".to_owned(),
                model: "Nested".to_owned(),
            },
        );
        let mode = Mode {
            size: (session.width, session.height).into(),
            refresh: 60_000,
        };
        let scale = clamp_scale(session.scale);
        output.change_current_state(
            Some(mode),
            None,
            Some(if scale == 1.0 {
                Scale::Integer(1)
            } else {
                Scale::Fractional(scale)
            }),
            Some((0, 0).into()),
        );
        output.set_preferred(mode);
        state.set_preferred_scale(scale);
        // Hardware: fractional clients render at the primary output's
        // scale from monitors.xml (#59).
        #[cfg(feature = "drm")]
        if let Some(Backend::Drm(drm)) = &backend {
            if let Some(first) = drm.outputs.first() {
                state.set_preferred_scale(first.scale);
            }
        }
        if backend.is_none() {
            let global = output.create_global::<State>(&dh);
            let (lw, lh) = logical_size(session.width, session.height, scale);
            state.add_output("tuna-0", Some(output), lw, lh);
            state.note_output_global("tuna-0", global);
        }
        let mut manager = WindowManager::new(&mut state);
        if let Some(path) = crate::windows::mosaic_order::default_store_path() {
            manager.set_mosaic_order_store(path);
        }
        native_keyboard_observer::enable(&state);
        let tokens = std::rc::Rc::new(TokenStore::new());
        let backend = match backend {
            Some(backend) => backend,
            None => {
                let (backend, winit_loop) = winit::init::<GlesRenderer>()
                    // Smithay's Display omits the underlying Winit error.
                    // Retain it so missing runtime libraries/display errors
                    // can be distinguished from candidate render failures.
                    .map_err(|e| RuntimeError::Backend(format!("{e:?}")))?;
                let winit_source = event_loop
                    .handle()
                    .insert_source(winit_loop, |event, _, runtime: &mut Runtime| {
                        runtime.on_winit_event(event);
                    })
                    .map_err(|e| RuntimeError::Loop(e.to_string()))?;
                input_sources.push(winit_source);
                Backend::Winit(Box::new(backend))
            }
        };
        // The Wayland socket, once the backend is up: the first free
        // wayland-N unless --socket names one. Binding is what decides a
        // name is free, so the bound name is the one every consumer below
        // (bell, control socket, shell, IME, Orca, session environment) uses.
        let (listener, socket_name) = crate::client_listener::bind(session.socket_name.as_deref())
            .map_err(|e| RuntimeError::Socket(e.to_string()))?;
        println!("tuna-compositor: Wayland socket {socket_name}");
        state.protocols.bell.set_wayland_display(&socket_name);
        let control_path = control_socket_path(&socket_name)
            .ok_or_else(|| RuntimeError::Socket("XDG_RUNTIME_DIR is unset".to_owned()))?;
        let mut control = ControlHub::bind(control_path.clone(), tokens, crate::SEAT_NAME)
            .map_err(|e| RuntimeError::Socket(e.to_string()))?;
        let static_blur_asked = std::rc::Rc::new(std::cell::Cell::new(None));
        let asked = static_blur_asked.clone();
        control.on_feature(move |still, _locked| {
            asked.set(Some(still));
            tuna_shell_control::CommandStatus::Applied
        });
        let refraction_sampling_asked = std::rc::Rc::new(std::cell::Cell::new(None));
        let asked = refraction_sampling_asked.clone();
        control.on_feature(move |sampling, _locked| {
            asked.set(Some(sampling));
            tuna_shell_control::CommandStatus::Applied
        });
        let overview_window_blur_asked = std::rc::Rc::new(std::cell::Cell::new(None));
        let asked = overview_window_blur_asked.clone();
        control.on_feature(move |blur, _locked| {
            asked.set(Some(blur));
            tuna_shell_control::CommandStatus::Applied
        });
        let refraction_lighting_asked = std::rc::Rc::new(std::cell::Cell::new(None));
        let asked = refraction_lighting_asked.clone();
        control.on_feature(move |lighting, _locked| {
            asked.set(Some(lighting));
            tuna_shell_control::CommandStatus::Applied
        });
        let refraction_shape_asked = std::rc::Rc::new(std::cell::Cell::new(None));
        let asked = refraction_shape_asked.clone();
        control.on_feature(move |shape, _locked| {
            asked.set(Some(shape));
            tuna_shell_control::CommandStatus::Applied
        });
        let super_tap_asked = std::rc::Rc::new(std::cell::Cell::new(None));
        let asked = super_tap_asked.clone();
        control.on_feature(move |tap, _locked| {
            asked.set(Some(tap));
            tuna_shell_control::CommandStatus::Applied
        });
        let lock_effects_asked = std::rc::Rc::new(std::cell::Cell::new(None));
        let asked = lock_effects_asked.clone();
        control.on_feature(move |effects, _locked| {
            asked.set(Some(effects));
            tuna_shell_control::CommandStatus::Applied
        });
        let strip_scrolls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let asked = strip_scrolls.clone();
        control.on_feature(move |scroll, locked| {
            if locked {
                return tuna_shell_control::CommandStatus::Denied {
                    reason: "the session is locked".into(),
                };
            }
            asked.borrow_mut().push(scroll);
            tuna_shell_control::CommandStatus::Applied
        });
        let floating_layer_asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let asked = floating_layer_asked.clone();
        control.on_feature(move |toggle, locked| {
            if locked {
                return tuna_shell_control::CommandStatus::Denied {
                    reason: "the session is locked".into(),
                };
            }
            asked.borrow_mut().push(toggle);
            tuna_shell_control::CommandStatus::Applied
        });
        let secret_asked = std::rc::Rc::new(std::cell::Cell::new(None));
        let asked = secret_asked.clone();
        control.on_feature(move |secret, locked| {
            if locked {
                return tuna_shell_control::CommandStatus::Denied {
                    reason: "the session is locked".into(),
                };
            }
            asked.set(Some(secret));
            tuna_shell_control::CommandStatus::Applied
        });
        event_loop
            .handle()
            .insert_source(
                control
                    .readiness_source()
                    .map_err(|e| RuntimeError::Loop(e.to_string()))?,
                |_, fd, _: &mut Runtime| {
                    crate::control_readiness::drain(fd)?;
                    Ok(calloop::PostAction::Continue)
                },
            )
            .map_err(|e| RuntimeError::Loop(e.to_string()))?;
        let shell_policy = RestartPolicy::default();
        let mut shell = ShellDriver::new(
            shell_policy,
            if session.greeter {
                resolve_greeter_bin(session.shell_bin.as_deref())
            } else {
                resolve_shell_bin(session.shell_bin.as_deref())
            },
            socket_name.clone(),
            control_path,
        );
        // GNOME Initial Setup's session supervises the greeter as its
        // panel only (#1442).
        if let Some(mode) = greeter_mode(session.initial_setup) {
            shell.set_env(GREETER_MODE_ENV, mode);
        }
        // Opt-in (ADR 0014): extensions that outlive the shell.
        let extension_broker = ExtensionBroker::start(session.greeter, &socket_name);
        if let Some(broker) = &extension_broker {
            shell.set_env(RECONNECT_SOCKET_ENV, broker.socket());
        }
        let overlay = Overlay::new(shell_policy.max_attempts);

        {
            // Accepted clients also wake the nested backend, independently of
            // host window input. The scheduler separately accounts for active work.
            event_loop
                .handle()
                .insert_source(
                    display_readiness_source(&display)
                        .map_err(|e| RuntimeError::Loop(e.to_string()))?,
                    |_, _, _: &mut Runtime| Ok(calloop::PostAction::Continue),
                )
                .map_err(|e| RuntimeError::Loop(e.to_string()))?;
        }
        // A failed accept (descriptors exhausted by a client flood) rests
        // the socket instead of ending the session (#203).
        crate::client_listener::listen(
            &event_loop.handle(),
            listener,
            |stream, runtime: &mut Runtime| {
                let mut client_data = ClientState::native_connection(&stream);
                // Layer-shell is the supervised shell's alone (#1048).
                client_data.admit_supervised_shell(runtime.shell.child_pid());
                if runtime
                    .display
                    .handle()
                    .insert_client(stream, Arc::new(client_data))
                    .is_ok()
                {
                    runtime.stats.clients += 1;
                }
            },
        )
        .map_err(|e| RuntimeError::Socket(e.to_string()))?;

        // The shell offers power actions only on a hardware session: in
        // the nested preview, logind's session is the host's, so Log Out
        // must end only this compositor and Power Off must not exist.
        // An explicit TUNA_SESSION_KIND wins (proofs, debugging).
        if std::env::var_os(SESSION_KIND_ENV).is_none() {
            shell.set_env(
                SESSION_KIND_ENV,
                match backend {
                    Backend::Winit(_) => "nested",
                    #[cfg(feature = "drm")]
                    Backend::Drm(_) => "hardware",
                },
            );
        }

        // linux-dmabuf lists exactly what this renderer imports (#89),
        // with feedback naming the renderer's device as Mutter's does.
        // Explicit sync follows when that renderer's device has timeline
        // syncobjs, on whichever backend, as Mutter decides it (#364).
        let mut backend = backend;
        let mut state = state;
        {
            use smithay::backend::renderer::ImportDma;
            let (formats, main_device, import_check): (Vec<_>, _, _) = match &mut backend {
                Backend::Winit(winit) => {
                    let renderer = winit.renderer();
                    (
                        renderer.dmabuf_formats().into_iter().collect(),
                        crate::protocols::renderer_main_device(renderer),
                        crate::protocols::renderer_import_check(renderer),
                    )
                }
                #[cfg(feature = "drm")]
                Backend::Drm(drm) => (
                    drm.renderer().dmabuf_formats().into_iter().collect(),
                    crate::protocols::renderer_main_device(drm.renderer()),
                    crate::protocols::renderer_import_check(drm.renderer_mut()),
                ),
            };
            state.set_dmabuf_import_check(import_check);
            state.enable_dmabuf(formats, main_device);
            #[cfg(feature = "drm")]
            state.enable_explicit_sync(match &mut backend {
                Backend::Winit(winit) => crate::explicit_sync::probe(winit.renderer()),
                Backend::Drm(drm) => crate::explicit_sync::probe(drm.renderer()),
            });
            // Opt-in, and only where a client's buffer can be flipped async
            // (#2660).
            #[cfg(feature = "drm")]
            if let Backend::Drm(drm) = &backend {
                state.enable_tearing_control(crate::tearing_control::TearingSupport::from_env(
                    drm.async_page_flips(),
                ));
            }
        }
        // On software GL the shell draws with cairo. Telling it here saves
        // it a GL context of its own made only to read GL_RENDERER, which
        // would keep Mesa, LLVM and llvmpipe's threads in the shell for
        // good (#503). On a GPU nothing is set and GSK chooses as before.
        let inhibit_animations = {
            use tuna_shell_control::{gl, motion};
            let gl_renderer = match &mut backend {
                Backend::Winit(winit) => gl_renderer_name(winit.renderer()),
                #[cfg(feature = "drm")]
                Backend::Drm(drm) => gl_renderer_name(drm.renderer_mut()),
            };
            let chosen = std::env::var_os(gl::GSK_RENDERER_ENV).is_some();
            if let Some(gsk) = gl::shell_gsk_renderer(chosen, gl_renderer.as_deref()) {
                eprintln!(
                    "tuna-compositor: OpenGL is {}; the shell draws with {gsk}",
                    gl_renderer.as_deref().unwrap_or_default()
                );
                shell.set_env(gl::GSK_RENDERER_ENV, gsk);
            }
            // Always set, so an outer session's value never reaches this shell.
            let software_gl = gl_renderer.as_deref().is_some_and(gl::is_software_renderer);
            shell.set_env(gl::SOFTWARE_GL_ENV, if software_gl { "1" } else { "0" });
            // Nested sessions keep their host's animations.
            let software_hardware_session = match &backend {
                Backend::Winit(_) => false,
                #[cfg(feature = "drm")]
                Backend::Drm(_) => gl_renderer.as_deref().is_some_and(gl::is_software_renderer),
            };
            let force = std::env::var(motion::FORCE_ANIMATIONS_ENV).ok();
            let inhibit = motion::inhibits_animations(software_hardware_session, force.as_deref());
            if inhibit {
                eprintln!(
                    "tuna-compositor: software rendering: animations are off ({}=1 forces them)",
                    motion::FORCE_ANIMATIONS_ENV
                );
            }
            let force_blur = std::env::var(motion::FORCE_BLUR_ENV).ok();
            let no_blur = motion::inhibits_blur(software_hardware_session, force_blur.as_deref());
            if no_blur {
                eprintln!(
                    "tuna-compositor: software rendering: blur is off ({}=1 forces it)",
                    motion::FORCE_BLUR_ENV
                );
            }
            // Always set, so a value inherited from an outer session
            // never reaches this session's shell.
            shell.set_env(motion::INHIBIT_BLUR_ENV, if no_blur { "1" } else { "0" });
            shell.set_env(
                motion::INHIBIT_ANIMATIONS_ENV,
                if inhibit { "1" } else { "0" },
            );
            inhibit
        };

        // org.gnome.Mutter.ScreenCast and DisplayConfig (#61): screen
        // sharing through the stock GNOME portal.
        let cast_outputs: crate::mutter::Outputs = Default::default();
        let orientation_share: std::sync::Arc<crate::orientation::OrientationShare> =
            Default::default();
        let night_light_share: std::sync::Arc<crate::night_light::NightLightShare> =
            Default::default();
        let power_save_share: std::sync::Arc<crate::power_save::PowerSaveShare> =
            Default::default();
        let display_share: std::sync::Arc<crate::display_config::DisplayShare> = Default::default();
        let color_share: std::sync::Arc<crate::color_manager::ColorShare> = Default::default();
        // Mutter registers physical monitors with colord; nested outputs
        // are virtual monitors and get no colord device.
        let colord = match &backend {
            Backend::Winit(_) => None,
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => {
                color_share.set_gamma_sizes(drm.gamma_sizes());
                Some(crate::color_manager::ColordClient::start(
                    color_share.clone(),
                    drm.colord_monitors(),
                    crate::color_manager::Bus::System,
                    crate::color_manager::icc_directory(),
                ))
            }
        };
        // org.gnome.Shell.Introspect: the portal's window picker. The
        // login screen serves only what GNOME's gdm mode has.
        crate::login_services::report(session.greeter);
        let capture_authority = crate::capture_security::Authority::default();
        let introspect = crate::introspect::start(state.desktop_size(), capture_authority.clone());
        let input_capture = crate::mutter::input_capture::Router::default();
        let remote_access_stops: std::sync::Arc<crate::mutter::RemoteAccessStops> =
            Default::default();
        let remote_keyboard = crate::mutter::remote_desktop::Keyboard::default();
        event_loop
            .handle()
            .insert_source(
                crate::mutter::start(
                    cast_outputs.clone(),
                    introspect.windows.clone(),
                    capture_authority.clone(),
                    display.handle(),
                    orientation_share.clone(),
                    night_light_share.clone(),
                    power_save_share.clone(),
                    display_share.clone(),
                    color_share.clone(),
                    input_capture.sessions(),
                    session.greeter,
                    remote_access_stops.clone(),
                    remote_keyboard.clone(),
                ),
                |event, _, rt: &mut Runtime| {
                    if let calloop::channel::Event::Msg(request) = event {
                        rt.on_screencast_request(request);
                    }
                },
            )
            .map_err(|e| RuntimeError::Loop(e.to_string()))?;
        // org.gnome.Shell.Screenshot (#61): requests from the D-Bus
        // thread are answered between frames.
        event_loop
            .handle()
            .insert_source(
                crate::screenshot::start(capture_authority.clone()),
                |event, _, rt: &mut Runtime| {
                    use crate::screenshot::Request;
                    match event {
                        calloop::channel::Event::Msg(Request::Shot {
                            filename,
                            window,
                            flash,
                            reply,
                        }) => {
                            if flash
                                && rt.screenshot_replies.len()
                                    == crate::screenshot_flash::MAX_FLASHES
                            {
                                let _ = reply.send(None);
                                return;
                            }
                            let job = if window {
                                rt.render_window_shot(&filename)
                            } else {
                                rt.render_shot(&filename)
                            };
                            let deadline = (flash
                                && job.as_ref().is_some_and(|job| job.create_file()))
                            .then(|| rt.start_screenshot_flash(window))
                            .flatten();
                            let Some(job) = job else {
                                let _ = reply.send(None);
                                return;
                            };
                            let (saved_sender, saved) = std::sync::mpsc::channel();
                            let (reply_now, reply_at_deadline) = match deadline {
                                Some(_) => (None, Some(reply)),
                                None => (Some(reply), None),
                            };
                            let path = job.path.clone();
                            crate::screenshot::save_in_background(
                                vec![(path, vec![job])],
                                move |saved| {
                                    let path = saved
                                        .into_iter()
                                        .find_map(|(path, flags)| flags[0].then_some(path));
                                    if let Some(path) = &path {
                                        eprintln!(
                                            "tuna-compositor: screenshot saved to {}",
                                            path.display()
                                        );
                                    }
                                    match reply_now {
                                        Some(reply) => {
                                            let _ = reply.send(path);
                                        }
                                        None => {
                                            let _ = saved_sender.send(path);
                                        }
                                    }
                                },
                            );
                            if let (Some(deadline), Some(reply)) = (deadline, reply_at_deadline) {
                                rt.screenshot_replies.push(crate::screenshot::PendingReply {
                                    deadline,
                                    reply,
                                    saved,
                                });
                            }
                        }
                        calloop::channel::Event::Msg(Request::Windows { directory, reply }) => {
                            let (shots, jobs): (Vec<_>, Vec<_>) =
                                rt.render_selector_windows(&directory).into_iter().unzip();
                            let items = shots
                                .into_iter()
                                .zip(jobs.into_iter().map(|job| vec![job]))
                                .collect();
                            crate::screenshot::save_in_background(items, move |saved| {
                                let shots = saved
                                    .into_iter()
                                    .filter_map(|(shot, flags)| flags[0].then_some(shot))
                                    .collect();
                                let _ = reply.send(shots);
                            });
                        }
                        calloop::channel::Event::Msg(Request::Outputs { directory, reply }) => {
                            let items = rt.render_outputs(&directory);
                            crate::screenshot::save_in_background(items, move |saved| {
                                let shots = saved
                                    .into_iter()
                                    .filter_map(|(mut shot, flags)| {
                                        if shot.pointer_path.is_some() && !flags[1] {
                                            shot.pointer_path = None;
                                        }
                                        flags[0].then_some(shot)
                                    })
                                    .collect();
                                let _ = reply.send(shots);
                            });
                        }
                        calloop::channel::Event::Msg(Request::Flash { area, reply }) => {
                            let valid = !rt.is_locked()
                                && rt.state.outputs.iter().any(|out| {
                                    let [x, y, width, height] = area;
                                    width > 0
                                        && height > 0
                                        && x >= out.loc.0
                                        && y >= out.loc.1
                                        && i64::from(x) + i64::from(width)
                                            <= i64::from(out.loc.0) + i64::from(out.size.w)
                                        && i64::from(y) + i64::from(height)
                                            <= i64::from(out.loc.1) + i64::from(out.size.h)
                                });
                            if valid {
                                let _ = rt.start_flash_area(area);
                            }
                            let _ = reply.send(valid);
                        }
                        calloop::channel::Event::Closed => {}
                    }
                },
            )
            .map_err(|e| RuntimeError::Loop(e.to_string()))?;

        // Lock-screen password checks finish here, between frames.
        let (unlock_results, unlock_source) =
            calloop::channel::channel::<(crate::auth_owner::Attempt, UnlockEvent)>();
        event_loop
            .handle()
            .insert_source(unlock_source, |event, _, rt: &mut Runtime| {
                if let calloop::channel::Event::Msg((attempt, event)) = event {
                    match event {
                        UnlockEvent::Pending => rt.deny_pending_unlock(attempt),
                        // Grant only after tick consumes control EOF/gate changes.
                        UnlockEvent::Finished(false) => rt.deny_pending_unlock(attempt),
                        UnlockEvent::Finished(true) => {}
                    }
                }
            })
            .map_err(|e| RuntimeError::Loop(e.to_string()))?;
        // Worker threads ping the loop when they have something for the
        // tick (#503); the ping only wakes it.
        let (wake, wake_source) =
            crate::wake::Wake::new().map_err(|e| RuntimeError::Loop(e.to_string()))?;
        event_loop
            .handle()
            .insert_source(wake_source, |_, _, _: &mut Runtime| {})
            .map_err(|e| RuntimeError::Loop(e.to_string()))?;

        // The session that owns the screen reader serves GNOME's
        // KeyboardMonitor for it: every hardware session, and a nested one
        // only when asked (`--screen-reader`).
        #[cfg(feature = "drm")]
        let hardware = matches!(backend, Backend::Drm(_));
        #[cfg(not(feature = "drm"))]
        let hardware = false;
        let a11y_keyboard =
            (hardware || session.screen_reader).then(crate::a11y_keyboard::Monitor::start);
        // Taken before any client is spawned, and held for the session
        // (#3174). Nested compositors and the login screen never take it.
        let shell_identity =
            crate::shell_identity_dbus::start(capture_authority.clone(), hardware, session.greeter);
        // org.gnome.desktop.privacy privacy-screen, on its own GIO thread
        // as mutter's meta-settings.c reads it in-process (#356); only
        // the hardware session has privacy screens.
        #[cfg(feature = "drm")]
        let privacy_screen_settings =
            hardware.then(|| crate::privacy_screen_settings::PrivacyScreenSettings::start(&wake));
        let clipboard_dbus =
            if crate::login_services::Service::ClipboardHistory.runs(session.greeter) {
                let (handle, source) = crate::clipboard_dbus::start();
                event_loop
                    .handle()
                    .insert_source(source, |event, _, rt: &mut Runtime| {
                        if let calloop::channel::Event::Msg(request) = event {
                            rt.on_clipboard_dbus_request(request);
                        }
                    })
                    .map_err(|e| RuntimeError::Loop(e.to_string()))?;
                Some(handle)
            } else {
                None
            };

        if crate::login_services::Service::Strip.runs(session.greeter) {
            event_loop
                .handle()
                .insert_source(crate::strip_dbus::start(), |event, _, rt: &mut Runtime| {
                    if let calloop::channel::Event::Msg(method) = event {
                        rt.on_strip_dbus_request(method);
                    }
                })
                .map_err(|e| RuntimeError::Loop(e.to_string()))?;
        }

        let loop_handle = event_loop.handle();
        let state_path = std::env::var_os("TUNA_COMPOSITOR_STATE")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute());
        let state_dir = state_path
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(std::path::Path::to_path_buf);
        let state_publisher = state_path
            .map(crate::state_snapshot::Publisher::start)
            .transpose()
            .map_err(|error| RuntimeError::Loop(format!("state snapshot publisher: {error}")))?;
        let mut runtime = Runtime {
            layer_reserved: (0, 0, 0, 0),
            dock_rects: Default::default(),
            blur_policy: Default::default(),
            static_blur_asked,
            super_tap_asked,
            overview_window_blur_asked,
            refraction_sampling_asked,
            refraction_lighting_asked,
            refraction_shape_asked,
            lock_effects_asked,
            strip_scrolls,
            floating_layer_asked,
            secret_asked,
            blur_sources: BlurSources::default(),
            overview_blur: None,
            lock_blur: None,
            dock_pressure_threshold: 0,
            dock_pressure: Default::default(),
            display,
            state,
            backend,
            manager,
            control,
            shell,
            extension_broker,
            socket_name: socket_name.clone(),
            greeter: session.greeter,
            initial_setup: session.initial_setup,
            greeter_ready_sent: false,
            ime: crate::login_services::Service::IbusBridge
                .runs(session.greeter)
                .then(|| crate::ime::ImeBridge::configured(&socket_name))
                .flatten(),
            overlay,
            wallpaper: Wallpaper::new(),
            mipmaps: Default::default(),
            cursor: crate::cursor::Cursor::new(),
            triggers: TriggerState::default(),
            lock: SessionLock::new(idle_timeout_ms()),
            parental_locked: false,
            blank: crate::lock::IdleBlank::default(),
            transitions: crate::transitions::Transitions::new(Duration::ZERO),
            screenshot_flashes: Default::default(),
            menu_close: Default::default(),
            screenshot_replies: Vec::new(),
            // GNOME's focus policy keys, read on their own GIO thread as
            // Mutter reads them in-process (prefs.c); changes wake the loop.
            wm_preferences: crate::wm_preferences::Reader::new(&wake),
            wm_preferences_status: None,
            layout_setting: None,
            layout_written: 0,
            position_setting: None,
            position_written: None,
            centering_setting: None,
            centering_written: None,
            // Tablet and stylus settings, read on their own GIO thread as
            // Mutter's meta-input-settings.c reads them in-process.
            tablet_settings: crate::tablet_settings::Reader::new(&wake),
            tablet_settings_status: None,
            #[cfg(feature = "drm")]
            privacy_screen_settings,
            numlock: {
                let wake = wake.clone();
                crate::numlock::NumlockMemory::start(crate::numlock::CliStore, move || {
                    wake.signal()
                })
            },
            lockdown_settings: crate::lockdown_settings::LockdownSettings::start(&wake),
            lock_shortcut: match session_locks(session.greeter) {
                true => crate::lock_shortcut::LockShortcut::start(&wake),
                false => crate::lock_shortcut::LockShortcut::idle(),
            },
            wake,
            xwayland: XWaylandSupervisor::new(),
            loop_handle,
            loop_timers: 0,
            idle_streak: 0,
            hold_report: Default::default(),
            input_since_tick: false,
            host_event_since_tick: false,
            input_sources,
            input_alone: false,
            full_tick_at: None,
            full_tick_owed: false,
            #[cfg(feature = "drm")]
            flips,
            flip_changed: false,
            frame_owed: false,
            recovery_frame_gate: Default::default(),
            #[cfg(feature = "drm")]
            strip_release_held: None,
            #[cfg(feature = "drm")]
            lid_applied: false,
            #[cfg(feature = "drm")]
            lid_check_queued: false,
            #[cfg(feature = "drm")]
            acquire_waits: Default::default(),
            #[cfg(feature = "xwayland")]
            pending_x11_client: None,
            #[cfg(feature = "xwayland")]
            x11_sockets: None,
            #[cfg(feature = "xwayland")]
            x11_watchers: Vec::new(),
            #[cfg(feature = "xwayland")]
            x11_source: None,
            #[cfg(feature = "xwayland")]
            active_x11_client: None,
            #[cfg(feature = "xwayland")]
            x11_failed: false,
            x11_display: None,
            #[cfg(feature = "xwayland")]
            x11_icon_reader: crate::x11_icons::Reader::new(),
            #[cfg(feature = "xwayland")]
            x11_frames: crate::x11_frames::X11Frames::new(),
            overview_search: false,
            overview_wheel: crate::overview::WheelSteps::default(),
            overview_pan_wheel: crate::overview::WheelSteps::default(),
            overview_app_grid: false,
            overview_drag: None,
            overview_close_requests: Vec::new(),
            switcher_thumbnails: Vec::new(),
            frame_costs: std::collections::BTreeMap::new(),
            winit_tracker: None,
            winit_beneath: Default::default(),
            winit_signature: None,
            winit_age: 0,
            hidden_beat: None,
            skip_timing_flips: crate::native_repaint::skip_timing_flips_enabled(),
            timing_beat: None,
            timing_waiting: false,
            hidden_waiting: false,
            active_at: Instant::now(),
            idle_inhibited: false,
            blank_stale: true,
            blank_watched: false,
            shell_retry_ms: None,
            proof_polling: false,
            pace_as_hardware: false,
            shell_swipe: Default::default(),
            strip_swipe_niri: true,
            strip_swipe_fingers: Default::default(),
            workspace_swipe_fingers: Default::default(),
            strip_swipe_tuning: Default::default(),
            animation_keys: None,
            window_rules: Vec::new(),
            swipe_target: SwipeTarget::None,
            overview_motion: Default::default(),
            overview_progress_at: Duration::ZERO,
            tile_animation: None,
            layout_events: Default::default(),
            mosaic_events: Default::default(),
            strip_view_at: Duration::ZERO,
            animation_clock: crate::animation_clock::AnimationClock::real(),
            scale: clamp_scale(session.scale),
            input_settings: Default::default(),
            inhibit_animations,
            wellbeing_effects: Default::default(),
            input_aids: aids::RuntimeAids::default(),
            motion_queue: crate::motion_coalesce::MotionCoalescer::new(),
            osk: osk::RuntimeOsk::default(),
            touch: touch::RuntimeTouch::default(),
            dnd_escape_held: false,
            dnd_overview: Default::default(),
            typed_ahead: Default::default(),
            orca: crate::orca::Reader::new(&socket_name, a11y_keyboard.clone()),
            a11y_keyboard,
            pipewire: None,
            casts: Vec::new(),
            capture_magnified: false,
            #[cfg(feature = "drm")]
            capture_hdr: Default::default(),
            cast_outputs,
            remote_keymap: remote_keyboard.keymap,
            remote_modifiers: remote_keyboard.modifiers,
            remote_current: remote_keyboard.current,
            published_keymap: 0,
            orientation: Default::default(),
            orientation_share,
            power_save: Default::default(),
            power_save_share,
            power_save_beat: None,
            power_save_throttled: Vec::new(),
            night_light: crate::night_light::NightLightController::new(night_light_share.clone()),
            color: color_share.clone(),
            colord,
            display_share,
            display_published: None,
            display_configs: Default::default(),
            switch_config: None,
            capture_authority,
            _shell_identity: shell_identity,
            cast_grants: Default::default(),
            remote_held: Default::default(),
            input_capture,
            remote_access_stops,
            tablet_virtual_keys: Default::default(),
            pad_osd_labels_sent: None,
            introspect,
            clipboard_dbus,
            clipboard_grants: Default::default(),
            strip_scripting: false,
            pending_clipboard_paste: None,
            idle_since: Instant::now(),
            unlock_results,
            unlock_slot: crate::auth_owner::Slot::default(),
            unlock_worker: None,
            unlock_quarantined: None,
            unlock_generation: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            #[cfg(feature = "drm")]
            sleep_delay: crate::sleep::Delay::default(),
            auth: auth::Conversations::default(),
            idle_monitor: crate::idle_monitor::start(),
            login_screen_saver,
            // gnome-session owns the name at the login screen.
            session_manager: if crate::login_services::Service::SessionManager.runs(session.greeter)
            {
                crate::session_manager::start(&socket_name, hardware)
            } else {
                crate::session_manager::Share::default()
            },
            magnifier: crate::magnifier::MagnifierState::new(),
            zoom_targets: crate::magnifier::ZoomTargets::default(),
            focus_caret: crate::focus_caret::FocusCaretTracker::default(),
            atspi_points: AtspiPoints::default(),
            exit: false,
            stats: RunStats::default(),
            state_publisher,
            proof_swipe_last: String::new(),
            proof_swipe_sequence: None,
            #[cfg(feature = "drm")]
            performance_trace: crate::performance_trace::Trace::from_env(),
        };
        // RemoteDesktop's lock state reads these before any EIS connection.
        runtime.publish_keymap();
        runtime.publish_modifiers();
        runtime.animation_clock =
            crate::animation_clock::AnimationClock::from_env(runtime.state_publisher.is_some());
        runtime.wallpaper.set_wake(&runtime.wake);
        // A finished clipboard copy reaches the history at once (#1556).
        runtime.state.clipboard_manager.set_wake(&runtime.wake);
        // Night Light (#339): D-Bus preview/clear/temp-disable
        // records ping the already-registered wake above; its no-op
        // callback plus the unconditional tick/render below serve
        // them, so no second wake source or thread is needed.
        night_light_share.set_wake(&runtime.wake);
        night_light_share.start_reader(&runtime.wake);
        // GeoClue feeds `night-light-last-coordinates` like gsd 51 (#1204).
        crate::night_light_geoclue::start();
        color_share.set_wake(&runtime.wake);
        runtime.orca.set_wake(&runtime.wake);
        runtime.idle_monitor.set_wake(&runtime.wake);
        if let Some(saver) = &runtime.login_screen_saver {
            saver.set_wake(&runtime.wake);
        }
        runtime.session_manager.set_wake(&runtime.wake);
        if let Some(ime) = &runtime.ime {
            ime.set_wake(&runtime.wake);
        }
        #[cfg(feature = "xwayland")]
        runtime.x11_icon_reader.set_wake(&runtime.wake);
        let started = runtime.animation_clock.now();
        runtime.overview_progress_at = started;
        runtime.strip_view_at = started;
        runtime.proof_polling = runtime.state_publisher.is_some()
            && [crate::animation_clock::CLOCK_ENV, "TUNA_PROOF_SWIPE_INPUT"]
                .iter()
                .any(|key| std::env::var_os(key).is_some());
        #[cfg(feature = "drm")]
        if let (Backend::Drm(_), Some(path)) = (
            &runtime.backend,
            crate::drm::main_loop_stall::file_from_env(),
        ) {
            crate::drm::main_loop_stall::register(&event_loop.handle(), path)
                .map_err(RuntimeError::Loop)?;
            // It stays armed, so the loop never waits on descriptors alone.
            runtime.loop_timers += 1;
        }
        // The shell's idle-blank settings and wallpaper drop live in the
        // runtime dir: any change there wakes the loop, and either file
        // is read again only when one of them changed. A state document
        // the tick itself rewrites there would wake the loop on its own
        // writes, so then the dir is not watched and both files are read
        // on every tick.
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|dir| state_dir.as_deref() != Some(std::path::Path::new(dir)))
        {
            let watched = crate::wake::file_watch(std::path::Path::new(&dir))
                .map_err(|e| e.to_string())
                .and_then(|watch| {
                    event_loop
                        .handle()
                        .insert_source(watch, |_, fd, rt: &mut Runtime| {
                            let blank = std::ffi::OsStr::new(crate::wake::IDLE_BLANK_FILE);
                            let paper = std::ffi::OsStr::new(crate::wallpaper::WALLPAPER_FILE);
                            // One answer for both: either changes rarely,
                            // and reading the other again is one open.
                            if crate::wake::changed(&*fd, &[blank, paper]) {
                                rt.blank_stale = true;
                                rt.wallpaper.drop_changed();
                            }
                            Ok(calloop::PostAction::Continue)
                        })
                        .map_err(|e| e.to_string())
                });
            match watched {
                Ok(_) => {
                    runtime.blank_watched = true;
                    runtime.wallpaper.watch_drop();
                }
                Err(error) => {
                    eprintln!("tuna-compositor: runtime dir watch unavailable: {error}")
                }
            }
        }
        // Reserve and advertise sockets, but spawn only when a real X11
        // client connects. Native clients do not start a compatibility process.
        #[cfg(feature = "xwayland")]
        if session.xwayland {
            if let Err(error) = runtime.prepare_x11(None) {
                eprintln!(
                    "tuna-compositor: xwayland: socket preparation failed: {error}; native session continues"
                );
            }
        }
        // GNOME Shell greets a login with the overview. Mark the shell for
        // the matching one-shot `runStartupAnimation`; a session that starts
        // on the desktop must not replay it on the first manual overview.
        // Dash to Dock's disable-overview-on-startup starts on the desktop.
        let starts_in_overview = startup_overview(session.startup_overview, session.greeter)
            && !crate::dock_startup::DockStartup::read().skips_overview();
        runtime.shell.set_env(
            tuna_shell_control::STARTUP_OVERVIEW_ENV,
            if starts_in_overview {
                tuna_shell_control::STARTUP_OVERVIEW_ENV_VALUE
            } else {
                "0"
            },
        );
        if starts_in_overview {
            runtime.control.set_overview(true);
            runtime.overview_motion.snap(true);
        }
        // The defaults in force until a shell sends settings follow it too.
        if inhibit_animations {
            let motion = runtime.input_settings.motion.effective(true);
            runtime.input_settings.motion = motion;
            runtime.apply_motion(motion);
        }
        Ok((runtime, event_loop))
    }

    /// Handle one backend event. While the recovery overlay is visible
    /// it keeps focus and input (GNOME shield shape): every event goes
    /// to the overlay and windows hear nothing.
    fn on_winit_event(&mut self, event: WinitEvent) {
        match event {
            WinitEvent::Resized { size, .. } => {
                let mode = Mode {
                    size,
                    refresh: 60_000,
                };
                if let Some(output) = self.state.primary_output() {
                    output.change_current_state(Some(mode), None, None, None);
                }
                let (lw, lh) = logical_size(size.w, size.h, self.scale);
                self.state.set_output_size(lw, lh);
                // A new size invalidates buffer-age history: the next
                // frame paints complete.
                self.winit_tracker = None;
                self.winit_signature = None;
                self.host_event_since_tick = true;
            }
            WinitEvent::CloseRequested => self.exit = true,
            WinitEvent::Input(event) => {
                // Pointer positions land in logical pixels.
                let area = match &self.backend {
                    Backend::Winit(backend) => {
                        let size = backend.window_size();
                        logical_size(size.w, size.h, self.scale).into()
                    }
                    #[cfg(feature = "drm")]
                    Backend::Drm(_) => return,
                };
                for input in translate_input(event, area) {
                    if matches!(input, ManagerInput::TouchDown { .. }) {
                        // winit cannot list devices: a touch proves one.
                        self.manager.set_touch_capability(&mut self.state, true);
                    }
                    let input = self.unzoom_touch(input);
                    self.on_backend_input(input);
                }
            }
            WinitEvent::Redraw | WinitEvent::Focus(_) => self.host_event_since_tick = true,
        }
    }

    /// A touch point lands on what the screen magnifier shows under the
    /// finger (#349). Pointer devices stay in unmagnified coordinates, as
    /// in GNOME: their sprite is drawn where the position maps, so clicks
    /// already hit what it shows.
    fn unzoom_touch(&self, input: ManagerInput) -> ManagerInput {
        if !self.magnifier.config().active() {
            return input;
        }
        let unzoom = |magnifier: &crate::magnifier::MagnifierState, pos: Point<f64, Logical>| {
            let (x, y) = magnifier.unzoom((pos.x, pos.y));
            Point::from((x, y))
        };
        match input {
            ManagerInput::TouchDown { slot, pos, time } => ManagerInput::TouchDown {
                slot,
                pos: unzoom(&self.magnifier, pos),
                time,
            },
            ManagerInput::TouchMotion { slot, pos, time } => ManagerInput::TouchMotion {
                slot,
                pos: unzoom(&self.magnifier, pos),
                time,
            },
            other => other,
        }
    }

    /// Current time in the input-timestamp base: the newest input stamp
    /// plus real time elapsed since it arrived. The backend event clock
    /// and the system clock share no base, so the stamp anchors the
    /// base and only the gap is measured here.
    fn lock_now_ms(&self) -> u64 {
        self.lock.last_input_ms().saturating_add(
            self.idle_since
                .elapsed()
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX),
        )
    }

    fn blank_alpha(&self) -> f32 {
        // The login screen's black is its shield's (no shell, no policy).
        if let Some(saver) = &self.login_screen_saver {
            return saver.alpha(Instant::now());
        }
        if self.lock.blank_suppressed() {
            return 0.0;
        }
        self.blank.alpha(self.lock.idle_ms(self.lock_now_ms()))
    }

    /// Input the shield sees (`_onUserBecameActive`): the login screen's,
    /// and a manual lock's short lightbox, which lights off without
    /// taking the event.
    fn shield_activity(&mut self) {
        if let Some(saver) = &self.login_screen_saver {
            saver.user_active();
        }
        self.transitions.user_active();
    }

    /// GNOME's ripples out of the hot corner of the monitor under `pos`
    /// (`layout.js` `HotCorner._toggleOverview`).
    fn ripple_hot_corner(&mut self, pos: Point<f64, Logical>) {
        let outputs = self.state.hot_corner_outputs();
        let rtl = self.input_settings.right_to_left;
        if let Some((corner, mirrored)) = crate::transitions::hot_corner(&outputs, pos, rtl) {
            self.transitions.ripple(corner, mirrored);
        }
    }

    /// Transition counters for the proofs, the wallpaper's included.
    fn transitions_diagnostics(&self) -> serde_json::Value {
        let mut doc = self.transitions.diagnostics();
        let fade = self.wallpaper.fade_stats();
        doc["wallpaper_crossfade"] = serde_json::json!({
            "started": fade.started,
            "animated_frames": fade.animated_frames,
            "active": fade.active,
            "value": fade.value,
        });
        doc
    }

    /// Whether the session is locked (hub flag: what the snapshots say).
    fn is_locked(&self) -> bool {
        self.control.is_locked()
    }

    /// Apply the compositor-thread half of a coalesced logind update.
    /// The monitor invalidates auth epochs before waking this thread.
    fn on_sleep_update(&mut self, lock: bool, wake: bool) {
        // Administrative lockdown (#357): sleep locks as little as idling
        // does where the lock screen is disabled.
        let lock_allowed = self.control.lock_screen_allowed();
        if lock && lock_allowed {
            self.engage_lock();
        }
        if wake {
            // GNOME's shield wakes the screen on resume (`_prepareForSleep`).
            if let Some(saver) = &self.login_screen_saver {
                saver.wake_up_screen();
            }
            self.transitions.wake_up_screen();
            // Lock is compositor-owned even if the supervised shell died.
            if lock_allowed {
                self.engage_lock();
            }
            #[cfg(feature = "drm")]
            {
                let leased = self.leased_crtcs();
                if let Backend::Drm(drm) = &mut self.backend {
                    drm.resume_from_sleep(&leased);
                }
                // Monitors (and their HDR signalling) may have changed
                // while suspended.
                self.on_drm_hotplug();
            }
        }
    }

    /// Surface trees on screen, each where it sits: what a frame draws,
    /// less the windows nothing on screen shows (#503).
    fn shown_surfaces(
        &self,
    ) -> Vec<(
        smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        Point<i32, Logical>,
    )> {
        let clones_shown = self.overview_motion.progress() > 0.0
            || !self.switcher_thumbnails.is_empty()
            || !self.casts.is_empty();
        let shown_ids = shown_ids(
            &self.manager,
            &self.frame_costs,
            clones_shown,
            self.is_locked(),
        );
        let hidden = hidden_surfaces(&self.manager, &shown_ids);
        let mut shown =
            crate::frame_timing::drawn_roots(&self.state, &self.manager, self.is_locked());
        shown.retain(|(surface, _)| !hidden.contains(surface));
        shown
    }

    /// logind's sleep delay (see [`crate::sleep`]): held while the session
    /// owns its VT and may lock, and given up during a sleep once it is
    /// locked and every lit output scans out a locked frame.
    #[cfg(feature = "drm")]
    fn sync_sleep_delay(&mut self, monitor: &crate::sleep::Monitor) {
        let (active, shown) = match &self.backend {
            Backend::Drm(drm) => (drm.active, self.is_locked() && drm.shows_locked()),
            Backend::Winit(_) => (false, false),
        };
        let allowed = self.control.lock_screen_allowed();
        self.sleep_delay.sync(monitor, active, allowed, shown);
    }

    #[cfg(feature = "drm")]
    fn on_session_event(&mut self, event: smithay::backend::session::Event) {
        let activated = matches!(event, smithay::backend::session::Event::ActivateSession);
        if matches!(event, smithay::backend::session::Event::PauseSession) {
            self.manager.cancel_strip_pointer(&mut self.state);
        }
        if let Backend::Drm(drm) = &mut self.backend {
            drm.on_session_event(event);
        }
        if let Some(lease) = self.state.protocols.drm_lease.as_mut() {
            if activated {
                lease.resume();
            } else {
                lease.pause();
            }
        }
        // Monitors may have come or gone while another VT
        // owned the device.
        if activated {
            self.on_drm_hotplug();
        }
    }

    /// Engage the lock: flag (idle machine plus hub mirror for
    /// snapshots), overview dismissed, and the exclusive lock surface
    /// up with an empty list — no window titles while locked.
    fn engage_lock(&mut self) {
        // The login screen never locks ([`session_locks`]): idle, suspend
        // and logind's Lock leave it as it is.
        if !session_locks(self.greeter) {
            self.lock.unlock(self.lock_now_ms());
            return;
        }
        // Motion that came before the lock is the session's, not the shield's.
        self.flush_motion();
        // Track lifecycle separately: idle check_timeout has already locked its flag.
        self.unlock_slot.note_lock(&self.unlock_generation);
        #[cfg(feature = "drm")]
        self.performance_trace.cancel();
        self.reset_input_aid_ownership();
        self.reset_touch_ownership();
        // Nothing the session's keyboard held stays down under the lock.
        self.release_osk_keys();
        if let Some(monitor) = &self.a11y_keyboard {
            monitor.set_locked(true);
        }
        self.lock.lock();
        self.manager.set_session_locked();
        // Pre-lock presses never report repeats or releases across the
        // lock boundary.
        self.manager.invalidate_held_accelerators();
        self.control.cancel_pending_accelerators();
        self.cursor.on_lock();
        self.state.forget_session_cursors();
        self.control.set_locked(true);
        // A remote layout never reaches the lock screen.
        self.manager.release_remote_keymap(&mut self.state, None);
        self.publish_modifiers();
        let mut remote_ids: Vec<_> = self.remote_held.keys().copied().collect();
        remote_ids.extend(self.state.remote_clipboard.sessions());
        for id in remote_ids {
            self.stop_remote_input(id);
        }
        // Input capture never survives the lock (#1040).
        self.input_capture.revoke_all();
        self.capture_authority
            .publish(true, self.control.shell_bus_names());
        self.state.set_shortcut_inhibition_locked(true);
        // A three-finger swipe under way is the unlocked session's: end
        // it cancelled, so its overview or workspace slide never resumes
        // (GNOME's trackers interrupt outside their allowed action modes,
        // swipeTracker.js `_updateTouchpadGesture`/`_endTouchpadGesture`).
        self.interrupt_shell_swipe(self.state.input_time_ms());
        self.control.set_overview(false);
        // GNOME's lock closes its own shell menus and their grabs: a
        // shell menu left open behind the lock kept the lock screen's
        // keys. An application's popup grab outlives the lock.
        self.state.dismiss_shell_popup_grab_for_lock();
        // A client drag ends cancelled: its icon would draw above the
        // lock, as nothing else may.
        self.state.cancel_client_dnd(self.state.input_time_ms());
        // The shield covers GNOME's switcher popup and its window clones;
        // no window image may draw over the lock.
        self.switcher_thumbnails.clear();
        self.overlay.show(Vec::new());
        #[cfg(feature = "drm")]
        self.sync_drm_pointer();
    }

    /// Attempt unlock through PAM: verify `password` for `user` against
    /// the `tuna-lock` service and clear the lock on success (see
    /// [`crate::unlock`]). No PAM backend or an unreachable helper fails
    /// closed — the session stays locked and silent; auth is never
    /// invented. Returns whether the session is unlocked afterwards.
    pub fn try_unlock(&mut self, user: &str, password: &str) -> bool {
        use crate::pam_backend::{Initial, Verification};
        if !self.is_locked() {
            return true;
        }
        self.unlock_slot.note_lock(&self.unlock_generation);
        let epoch = self
            .unlock_generation
            .load(std::sync::atomic::Ordering::Acquire);
        let Some(attempt) = self.unlock_slot.begin(None, epoch) else {
            return false;
        };
        let cancel = crate::pam_cancel::Cancellation::default();
        let ticket = crate::pam_backend::Backend::live()
            .ok_or(Verification::RejectedBeforeSpawn)
            .and_then(|backend| {
                backend.begin(
                    crate::pam::service(),
                    user.to_owned(),
                    tuna_shell_control::Secret(password.to_owned()),
                    cancel.clone(),
                )
            });
        match ticket {
            Ok(mut ticket) => match ticket.initial() {
                Initial::Finished(result) => {
                    if !result.may_retire() {
                        self.unlock_quarantined = Some(attempt);
                        return false;
                    }
                    self.unlock_slot.retire(attempt)
                        && result.authenticated()
                        && self.apply_verified_unlock(attempt.epoch)
                }
                Initial::Pending => {
                    // The public caller gets denial now; no later result can grant it.
                    self.start_unlock_worker(attempt, cancel, true, move |_| {
                        ticket.wait_retired(|| {})
                    });
                    false
                }
            },
            Err(result) => {
                if result.may_retire() {
                    self.unlock_slot.retire(attempt);
                } else {
                    self.unlock_quarantined = Some(attempt);
                }
                false
            }
        }
    }

    fn start_unlock_worker(
        &mut self,
        attempt: crate::auth_owner::Attempt,
        cancel: crate::pam_cancel::Cancellation,
        denied: bool,
        verify: impl FnOnce(Box<dyn FnMut() + Send>) -> crate::pam_backend::Verification
            + Send
            + 'static,
    ) {
        let reply = self.unlock_results.clone();
        let wake = self.wake.clone();
        let phase = Arc::new(std::sync::atomic::AtomicU8::new(u8::from(denied)));
        let worker_phase = phase.clone();
        let pending_reply = reply.clone();
        let pending_phase = phase.clone();
        let worker = std::thread::Builder::new()
            .name("tuna-unlock".into())
            .spawn(move || {
                let _completion = wake.phase_completion(worker_phase.clone());
                let result = verify(Box::new(move || {
                    pending_phase.store(1, std::sync::atomic::Ordering::Release);
                    let _ = pending_reply.send((attempt, UnlockEvent::Pending));
                }));
                worker_phase.store(2, std::sync::atomic::Ordering::Release);
                let _ = reply.send((attempt, UnlockEvent::Finished(result.authenticated())));
                result
            });
        match worker {
            Ok(worker) => {
                self.unlock_worker = Some(UnlockWorker {
                    attempt,
                    worker,
                    cancel,
                    phase,
                    denied,
                })
            }
            Err(_) => {
                cancel.cancel();
                // A public pending ticket may already own a helper: no fabricated reap.
                if denied {
                    self.unlock_quarantined = Some(attempt);
                } else {
                    self.unlock_slot.retire(attempt);
                }
                if let Some(origin) = attempt.origin {
                    self.control.finish_unlock(origin, false);
                }
            }
        }
    }

    fn deny_pending_unlock(&mut self, attempt: crate::auth_owner::Attempt) {
        if !self.unlock_slot.matches(attempt) {
            return;
        }
        let Some(worker) = self
            .unlock_worker
            .as_mut()
            .filter(|worker| worker.attempt == attempt)
        else {
            return;
        };
        worker.cancel.cancel();
        if worker.denied {
            return;
        }
        worker.denied = true;
        if let Some(origin) = attempt.origin {
            self.control.finish_unlock(origin, false);
        }
    }

    fn cancel_invalid_unlock(&mut self) {
        let Some(worker) = self.unlock_worker.as_ref() else {
            return;
        };
        let attempt = worker.attempt;
        if !self.unlock_slot.matches(attempt) {
            return;
        }
        let epoch = self
            .unlock_generation
            .load(std::sync::atomic::Ordering::Acquire);
        let origin_lost = attempt
            .origin
            .is_some_and(|origin| !self.control.origin_pending_live(origin));
        if epoch != attempt.epoch || origin_lost || !self.is_locked() {
            // Retain this exact worker and slot until actual helper retirement.
            self.deny_pending_unlock(attempt);
        }
    }

    /// Release the lock for a verified user, consuming `epoch`. The one grant
    /// of every authentication path. A reached parental limit refuses it
    /// before the epoch is spent.
    fn apply_verified_unlock(&mut self, epoch: u64) -> bool {
        match self.unlock_decision() {
            UnlockDecision::NotLocked => return false,
            UnlockDecision::ParentalLimit => {
                eprintln!("tuna-compositor: verified unlock refused: parental time limit reached");
                return false;
            }
            UnlockDecision::Release => {}
        }
        if !self.unlock_slot.grant(&self.unlock_generation, epoch) {
            return false;
        }
        self.release_lock();
        true
    }

    fn unlock_decision(&self) -> UnlockDecision {
        crate::lock::unlock_decision(self.is_locked(), self.parental_locked)
    }

    fn release_lock(&mut self) {
        self.flush_motion();
        self.reset_input_aid_ownership();
        self.reset_touch_ownership();
        if let Some(monitor) = &self.a11y_keyboard {
            monitor.set_locked(false);
        }
        self.lock.unlock(self.lock_now_ms());
        self.control.set_locked(false);
        self.state.set_shortcut_inhibition_locked(false);
        // This is the sole authoritative locked -> unlocked transition.
        // The lock held the keyboard (`hold_lock_focus`): quarantine
        // lock-origin holds, then hand it back to the session's owner
        // without raising, as GNOME's unlock returns focus to the
        // focused window. The lock dismissed the shell's popup grabs
        // (`dismiss_shell_popup_grab_for_lock`); an application's grab
        // outlived it and is returned to. A second
        // `restore_keyboard_owner` here would raise that window and take
        // the keyboard from a grabbing popup.
        self.manager.unlock_input(&mut self.state);
        self.overlay.hide();
        #[cfg(feature = "drm")]
        self.sync_drm_pointer();
    }

    /// The user's lock shortcut: locks in this pass, without the shell, as
    /// its `Lock` command would have.
    fn lock_for_shortcut(&mut self) {
        if self.is_locked() {
            return;
        }
        if !self.control.lock_screen_allowed() {
            eprintln!("tuna-compositor: lock shortcut refused by administrator policy");
            return;
        }
        self.engage_lock();
        // `screenShield.js` `lock(true)`, as for the shell's command.
        if self.is_locked() {
            self.transitions.lock_manually();
        }
    }

    /// logind's `Lock` signal (`loginctl lock-session`): `screenShield.js`
    /// connects it to `lock()`, which the disable-lock-screen lockdown
    /// refuses.
    #[cfg(feature = "drm")]
    fn lock_for_logind(&mut self) {
        if self.is_locked() {
            return;
        }
        if self.control.lock_screen_allowed() {
            self.engage_lock();
        } else {
            eprintln!("tuna-compositor: logind lock refused by administrator policy");
        }
    }

    /// logind's `Unlock` signal (`loginctl unlock-session`): `screenShield.js`
    /// connects it to `deactivate()`, which ends the lock without a password.
    /// logind only emits it for the session's owner or a polkit-authorized
    /// caller. A password check or conversation in flight is denied, never
    /// applied. While the parental limit is reached the signal does nothing.
    #[cfg(feature = "drm")]
    fn unlock_for_logind(&mut self) {
        match self.unlock_decision() {
            UnlockDecision::NotLocked => return,
            UnlockDecision::ParentalLimit => {
                eprintln!("tuna-compositor: logind unlock refused: parental time limit reached");
                return;
            }
            UnlockDecision::Release => {}
        }
        self.unlock_slot.release_by_session(&self.unlock_generation);
        self.release_lock();
        self.cancel_invalid_unlock();
        self.cancel_all_conversations();
    }

    /// Actual helper retirement is required in addition to the joined wrapper.
    /// A poisoned owner denies permanently; it cannot release this slot.
    fn finish_unlock(&mut self, attempt: crate::auth_owner::Attempt) {
        if !self.unlock_slot.matches(attempt) {
            return;
        }
        let Some(worker) = self.unlock_worker.as_ref() else {
            return;
        };
        if worker.attempt != attempt || !worker.worker.is_finished() {
            return;
        }
        self.cancel_invalid_unlock();
        let worker = self.unlock_worker.take().expect("matched owned worker");
        let denied = worker.denied;
        let cancel_requested = worker.cancel.is_canceled();
        let joined = worker.worker.join();
        let joined_ok = joined.is_ok();
        let result = joined.unwrap_or(crate::pam_backend::Verification::Unretired);
        let backend_accepted = result.authenticated();
        let (reported_ok, ok) = unlock_outcome(backend_accepted, denied);
        let live = attempt
            .origin
            .is_some_and(|origin| self.control.origin_pending_live(origin));
        if !result.may_retire() {
            self.unlock_quarantined = Some(attempt);
            if std::env::var_os("TUNA_LOCK_TRACE").is_some() {
                eprintln!(
                    "tuna-compositor: lock authentication unretired {}",
                    serde_json::json!({
                        "pid":std::process::id(), "joined_ok":joined_ok,
                        "attempt_serial":attempt.serial,"attempt_epoch":attempt.epoch,
                        "current_epoch":self.unlock_generation.load(std::sync::atomic::Ordering::Acquire),
                        "origin_live":live,"locked_after":self.is_locked()
                    })
                );
            }
            if !denied {
                if let Some(origin) = attempt.origin {
                    self.control.finish_unlock(origin, false);
                }
            }
            return;
        }
        let completion_live =
            self.unlock_slot
                .completion_live(attempt, &self.unlock_generation, live);
        if !self.unlock_slot.retire_pam_method(
            attempt,
            crate::auth_owner::MethodKind::Password,
            result,
        ) {
            return;
        }
        let applied = ok && completion_live && self.apply_verified_unlock(attempt.epoch);
        if std::env::var_os("TUNA_LOCK_TRACE").is_some() {
            eprintln!(
                "tuna-compositor: lock authentication retired {}",
                serde_json::json!({
                    "pid": std::process::id(), "joined_ok": joined_ok,
                    "backend_accepted": backend_accepted, "reported_ok": reported_ok,
                    "applied": applied, "attempt_serial": attempt.serial,
                    "attempt_epoch": attempt.epoch,
                    "current_epoch": self.unlock_generation.load(std::sync::atomic::Ordering::Acquire),
                    "origin": attempt.origin.map(|origin| serde_json::json!({
                        "connection": origin.connection, "request": origin.request })),
                    "origin_live": live, "locked_after": self.is_locked()
                })
            );
        }
        if std::env::var_os("TUNA_LOCK_TRACE").is_some() {
            eprintln!(
                "tuna-compositor: lock authentication owned retirement {}",
                serde_json::json!({
                    "pid":std::process::id(), "joined_ok":joined_ok,
                    "retired":matches!(result, crate::pam_backend::Verification::Retired { .. }),
                    "authenticated":result.authenticated(), "denied":denied,
                    "cancel_requested":cancel_requested,"reported_ok":reported_ok,"applied":applied,
                    "attempt_serial":attempt.serial,"attempt_epoch":attempt.epoch,
                    "current_epoch":self.unlock_generation.load(std::sync::atomic::Ordering::Acquire),
                    "origin":attempt.origin.map(|origin| serde_json::json!({
                        "connection":origin.connection,"request":origin.request })),
                    "locked_after":self.is_locked()
                })
            );
        }
        if !denied {
            if let Some(origin) = attempt.origin {
                self.control.finish_unlock(origin, applied);
            }
        }
    }

    /// Route one backend input event, after [`Self::on_manager_input`]
    /// coalesced motion: consumed by the lock surface while
    /// locked (credential entry submits through [`try_unlock`](Self::try_unlock);
    /// windows hear nothing), else to the recovery overlay while it is visible,
    /// else through the overview triggers to the window manager.
    /// Trigger events still reach clients (tap toggles without
    /// breaking Super-combos); only Escape-closes is consumed, so a
    /// closing keypress never double-acts on client UI.
    fn dispatch_manager_input(&mut self, input: ManagerInput) {
        self.client_dnd_sync();
        let drag_motion = self.is_active_dnd_motion(&input);
        self.route_manager_input(input);
        // The release or the Escape that ended a drag was routed above.
        self.client_dnd_sync();
        if drag_motion {
            self.client_dnd_motion();
        }
    }

    /// gnome-shell!4353's `ZoomScrollController`: a scroll with the
    /// compositor modifier and Shift held (more may be held) zooms the
    /// magnifier while `org.tuna.shell.magnifier scroll-zoom` is on.
    /// Wheel values are value120 (a detent is one step); smooth ones are
    /// pixels, ten to Clutter's scroll unit.
    fn magnifier_scroll_zoom(&mut self, input: &ManagerInput) -> bool {
        use tuna_shell_control::{MOD_LOGO, MOD_SHIFT};
        let ManagerInput::Axis {
            vertical, source, ..
        } = *input
        else {
            return false;
        };
        // Vertical only (`ScrollControllerFlags.SCROLL_VERTICAL`).
        if vertical == 0.0
            || self.manager.modifier_bits() & (MOD_LOGO | MOD_SHIFT) != MOD_LOGO | MOD_SHIFT
        {
            return false;
        }
        let (dy, discrete) = match source {
            crate::windows::ScrollSource::Wheel => (vertical / 120.0, true),
            _ => (vertical / crate::windows::WHEEL_STEP_PX, false),
        };
        if self.magnifier.scroll_zoom(dy, discrete).is_none() {
            return false;
        }
        self.active_at = Instant::now();
        true
    }

    fn route_manager_input(&mut self, input: ManagerInput) {
        self.touch.note_pointer_visibility(&input);
        // Ahead of every early return: also input an accessibility client
        // consumes, and input to the lock screen.
        self.power_save_input(crate::power_save::input_wakes(&input));
        if let Some(monitor) = &self.a11y_keyboard {
            monitor.set_locked(self.is_locked());
            if self
                .manager
                .accessibility_input(&mut self.state, monitor, &input)
            {
                // Activity still wakes/feeds idle; consumed keys never enter
                // real seat XKB, WM shortcuts, overview or focused clients.
                self.lock.note_input(input_time(&input));
                self.idle_since = Instant::now();
                self.idle_monitor.activity();
                self.shield_activity();
                self.state.protocols.idle_notifier.activity(Instant::now());
                self.active_at = Instant::now();
                return;
            }
        }
        // A Super+L release can arrive after the lock takes ownership, or
        // before its surface maps. Consumed input must still clear modifier
        // holds, otherwise an ordinary post-unlock click becomes Super+drag.
        self.manager.note_modifiers(&input);
        // CI-only count markers locate missing pointer delivery without
        // recording button codes, key values or credential input.
        if !self.is_locked()
            && matches!(input, ManagerInput::Button { .. })
            && std::env::var_os("TUNA_POINTER_TRACE").is_some()
        {
            eprintln!("tuna-compositor: pointer trace: backend button received");
        }
        // Every timestamped event feeds the idle accumulator first,
        // including events consumed below: activity is activity.
        let waking_blank = self.blank_alpha() > 0.0;
        self.lock.note_input(input_time(&input));
        self.idle_since = Instant::now();
        self.idle_monitor.activity();
        self.shield_activity();
        self.state.protocols.idle_notifier.activity(Instant::now());
        self.active_at = Instant::now();
        if self.is_locked() {
            self.cursor.locate.reset_keys();
            if matches!(
                input,
                ManagerInput::Key { .. } | ManagerInput::Button { .. }
            ) {
                self.auth.note_user_input();
            }
        } else {
            // GNOME's locate-pointer: a lone Ctrl tap; the key still
            // reaches the client (#342).
            let now = self.animation_clock.now();
            let matches_key = if let ManagerInput::Key { keycode, .. } = &input {
                self.state.seat.get_keyboard().is_some_and(|keyboard| {
                    keyboard.with_xkb_state(&mut self.state, |context| {
                        let Ok(xkb) = context.xkb().lock() else {
                            return false;
                        };
                        let code = keycode.saturating_add(8).into();
                        let (raw, _) = crate::windows::key_syms(&xkb, code);
                        self.cursor.locate.matches_keysym(raw)
                    })
                })
            } else {
                false
            };
            self.cursor
                .locate
                .feed_matched(&input, matches_key, self.manager.pointer_pos(), now);
            // Shake to find the pointer (#1647), off the frame path: not
            // while a button is held (smithay's implicit grab) or another
            // grab owns the pointer, nor while a client locks or confines
            // it, nor while input is captured to another machine.
            if let ManagerInput::Motion { pos, .. } = &input {
                if self.cursor.shake.enabled() {
                    let suppressed = self
                        .state
                        .seat
                        .get_pointer()
                        .is_some_and(|pointer| pointer.is_grabbed())
                        || self.manager.pointer_constraint_owns_motion(&self.state)
                        || self.input_capture.is_capturing();
                    self.cursor
                        .shake
                        .motion(*pos, now, suppressed, self.input_settings.motion);
                }
            }
        }
        // Trusted AT already received the genuine event above. Session
        // shortcuts, grabs and clients must not see a lock-origin hold.
        if !self.is_locked()
            && self
                .manager
                .discard_quarantined_key_input(&mut self.state, &input)
        {
            return;
        }
        // GNOME Shell's stage gestures see every touch first (capture
        // phase); one that recognizes owns the fingers until they lift.
        if self.touch_gesture_input(&input) {
            return;
        }
        if self.is_locked() {
            // Locking ends the session's action mode mid-swipe: GNOME's
            // trackers interrupt back to where they began
            // (swipeTracker.js:487-491, 587-591).
            self.interrupt_shell_swipe(input_time(&input) as u32);
            // The lock takes the keyboard: a held Escape's release
            // never comes back to the drag cancel below.
            self.dnd_escape_held = false;
            // Only the lock screen hears input; with none up (shell
            // gone), nothing does.
            let surface = self.state.lock_input_surface();
            if let Some(surface) = surface {
                self.manager.lock_input(&mut self.state, &surface, input);
            } else {
                self.manager.discard_key_input(&mut self.state, &input);
            }
            // Media keys still work on the lock screen, as in GNOME.
            for (action, time, mode) in self.manager.take_accelerators_fired() {
                self.control.queue_accelerator(action, time, mode);
            }
            for (action, time, mode) in self.manager.take_accelerators_released() {
                self.control
                    .queue_accelerator_deactivated(action, time, mode);
            }
            return;
        }
        // The login screen's lightbox takes pointer and touch input, but
        // a key still reaches the focused login dialog: in gnome-shell
        // the dialog's modal grab keeps the key focus under the shield.
        if waking_blank && !(self.greeter && matches!(input, ManagerInput::Key { .. })) {
            self.manager.discard_key_input(&mut self.state, &input);
            // Activity cancels the idle shield; the wake event belongs to
            // that shield, not the previously focused application.
            return;
        }
        // Mutter's drag grab: Escape cancels a client drag-and-drop and
        // is consumed, so the Escape does not also close the overview
        // (the cancel does, see `client_dnd_sync`) and the release can
        // no longer drop (a Wayland drag owns the pointer, not the keys).
        if let ManagerInput::Key {
            keycode: ESCAPE_KEYCODE,
            pressed,
            ..
        } = &input
        {
            if self.dnd_escape_held {
                // Repeats and the matching release belong to the cancelled drag.
                self.dnd_escape_held = *pressed;
                self.manager.discard_key_input(&mut self.state, &input);
                return;
            }
            if *pressed
                && self.state.client_dnd_active()
                && self.state.cancel_client_dnd(input_time(&input) as u32)
            {
                self.dnd_escape_held = true;
                self.manager.discard_key_input(&mut self.state, &input);
                return;
            }
        }
        // Ahead of GNOME (#1727, gnome-shell!4353): with the magnifier on
        // and its scroll-zoom key set, Super+Shift+scroll zooms and never
        // reaches the client.
        if self.magnifier_scroll_zoom(&input) {
            return;
        }
        // Swipes of three or more fingers are the shell's (GNOME 51):
        // consumed here. Other swipes reach the client.
        // The login screen has no workspaces or overview to swipe to.
        if session_has_overview(self.greeter) && self.shell_swipe_input(&input) {
            self.publish_workspace_progress();
            return;
        }
        if !self.overlay.visible {
            // Compositor-drawn overview previews take touch as Shell
            // actors do.
            if self.touch_overview_input(&input) {
                return;
            }
            // An open menu (an xdg popup holding the grab) takes Escape
            // first, as GNOME's menus do: it closes the menu and the
            // overview stays. So does a running search: the shell's
            // search takes it and clears (searchController.js `reset`),
            // and the next Escape closes the overview (#1516). The welcome
            // dialog a login opens over the overview (#2530) and an open
            // app folder take it too.
            if let ManagerInput::Key {
                keycode: ESCAPE_KEYCODE,
                pressed: true,
                ..
            } = input
            {
                if self.control.overview_open()
                    && !self.state.popup_grab_active()
                    && !self.overview_search
                    && !self.state.welcome_dialog_open()
                    && !self.state.app_folder_has_keyboard()
                {
                    self.control.set_overview(false);
                    return;
                }
            }
            if self.control.overview_open() {
                if let ManagerInput::Button { pressed: true, .. } = input {
                    if self.overview_press() {
                        return;
                    }
                }
            } else {
                self.overview_drag = None;
            }
            if self.overview_drag.is_some() {
                match input {
                    ManagerInput::Button { pressed: false, .. } => {
                        // The press never reached a client: neither
                        // does its release.
                        self.overview_release();
                        return;
                    }
                    ManagerInput::Motion { pos, .. } => {
                        if let Some((_, start, dragging)) = &mut self.overview_drag {
                            let (dx, dy) = (pos.x - start.x, pos.y - start.y);
                            if !*dragging && dx.hypot(dy) > crate::overview::DRAG_THRESHOLD {
                                *dragging = true;
                                self.overview_motion.drag_begin(self.input_settings.motion);
                            }
                        }
                    }
                    _ => {}
                }
            }
            // Super's tap belongs to a window inhibiting shortcuts
            // (keyboard-shortcuts-inhibit, #89).
            let inhibited =
                matches!(input, ManagerInput::Key { .. }) && self.state.shortcuts_inhibited();
            let popup = crate::layer::exclusive_popup_keyboard_layer(&self.state).is_some();
            // The login screen has no overview (`gdm` mode's hasOverview
            // is false): Super and the hot corner do nothing.
            let action = if inhibited || popup || !session_has_overview(self.greeter) {
                self.triggers.cancel();
                TriggerAction::None
            } else {
                self.state.overview_trigger_action(
                    &mut self.triggers,
                    &input,
                    self.control.overview_open(),
                    self.manager.pointer_pos(),
                )
            };
            match action {
                TriggerAction::None => {}
                TriggerAction::Toggle => {
                    if let ManagerInput::CornerPressure { pos, .. } = input {
                        if !self.control.overview_open() && self.manager.fullscreen_at(pos) {
                            return;
                        }
                    }
                    self.control.set_overview(!self.control.overview_open());
                    if let ManagerInput::CornerPressure { pos, .. } = input {
                        self.ripple_hot_corner(pos);
                    }
                    #[cfg(feature = "drm")]
                    if matches!(self.backend, Backend::Drm(_)) {
                        self.performance_trace.input(
                            Duration::from(self.state.presentation_now()),
                            self.control.overview_open(),
                        );
                    }
                }
                TriggerAction::Launcher => {
                    if !self.is_locked() {
                        let _ = self.control.send_feature(&SuperTapLauncher {});
                    }
                }
                TriggerAction::Open => {
                    // GNOME's corner cannot open over a fullscreen monitor.
                    // Super and Activities remain deliberate toggles; only
                    // the motion-driven corner uses this guard.
                    let pos = match input {
                        ManagerInput::Motion { pos, .. }
                        | ManagerInput::TouchMotion { pos, .. } => Some(pos),
                        _ => None,
                    };
                    let blocked = pos.is_some_and(|pos| self.manager.fullscreen_at(pos));
                    if !blocked {
                        self.control.set_overview(true);
                        if let Some(pos) = pos {
                            self.ripple_hot_corner(pos);
                        }
                    }
                }
            }
            if self.overview_wheel_input(&input) {
                return;
            }
            if self.types_ahead(&input) {
                return;
            }
            self.manager.on_input(&mut self.state, input);
            for backward in self.manager.take_input_source_switches() {
                self.switch_input_source_with_aid_reset(backward);
            }
            // Alt-Tab drive: forward whatever the manager queued into
            // the hub broadcast; the next hub poll delivers it to the
            // shell, which owns MRU order and rendering.
            for action in self.manager.take_switcher_queue() {
                // A closing switcher's window images fade out with its
                // popup (switcherPopup.js fadeAndDestroy): the shell keeps
                // sending their frames at the fading opacity and clears
                // them once the fade ends; the control hub clears them if
                // that shell goes away first, and the lock clears them.
                self.control.queue_switcher(action);
            }
            for (action, time, mode) in self.manager.take_accelerators_fired() {
                self.control.queue_accelerator(action, time, mode);
            }
            for (action, time, mode) in self.manager.take_accelerators_released() {
                self.control
                    .queue_accelerator_deactivated(action, time, mode);
            }
            if self.manager.take_lock_pressed() {
                self.lock_for_shortcut();
            }
            for (index, count) in self.manager.take_workspace_popups() {
                self.control
                    .queue_message(tuna_shell_control::Message::WorkspacePopup { index, count });
            }
            return;
        }
        // The overlay takes the keys, but not the one that locks: without a
        // shell the session would stay open behind whoever pressed it.
        if self.manager.lock_key_pressed(&mut self.state, &input) {
            self.manager.discard_key_input(&mut self.state, &input);
            self.lock_for_shortcut();
            return;
        }
        self.manager.discard_key_input(&mut self.state, &input);
        let ManagerInput::Key {
            keycode,
            pressed: true,
            ..
        } = input
        else {
            return;
        };
        let Some(key) = overlay_key_for_keycode(keycode) else {
            return;
        };
        match self.overlay.apply_key(key) {
            None => {}
            Some(RecoveryAction::ListWindows) => self.refresh_overlay(),
            Some(RecoveryAction::RelaunchShell) => {
                self.overlay.record_restart();
                self.shell.reset_budget();
            }
            Some(RecoveryAction::ShowOverlay) => self.overlay.hide(),
        }
    }

    /// Windows currently mapped, as overlay list entries served from
    /// compositor state (no shell IPC needed).
    fn overlay_windows(&self) -> Vec<OverlayWindow> {
        self.manager
            .model()
            .snapshot()
            .windows
            .iter()
            .map(|window| OverlayWindow {
                id: window.id,
                title: window.title.clone(),
            })
            .collect()
    }

    /// Show the recovery overlay with a fresh window list, or refresh
    /// the visible list in place (selection survives when its id does).
    fn refresh_overlay(&mut self) {
        if self.overlay.visible {
            let titles: Vec<(u64, String)> = self
                .overlay_windows()
                .iter()
                .map(|window| (window.id, window.title.clone()))
                .collect();
            self.overlay.refresh_from_snapshot(&titles);
        } else {
            self.overlay.show(self.overlay_windows());
        }
    }

    /// Dispatch clients, reconcile windows, supervise the shell, produce
    /// one frame, and report whether to continue. The shell step never
    /// blocks the tick: absence shows the overlay, exhaustion stays
    /// calm, and every outcome is logged redacted (codes/counts only).
    /// Record the first X11 need: the supervisor leaves `Idle` and the
    /// next tick may spawn the compatibility server once its spawner
    /// is installed. Session opt-in calls this at launch; until then
    /// native sessions never request.
    pub fn request_x11(&mut self) {
        self.xwayland.request();
    }

    /// Advertise the reserved display to apps, independently of XWM readiness.
    pub fn set_x11_display(&mut self, display: u32) {
        self.x11_display = Some(display);
        self.control
            .set_environment(vec![("DISPLAY".to_owned(), format!(":{display}"))]);
    }

    #[cfg(feature = "xwayland")]
    fn prepare_x11(&mut self, display: Option<u32>) -> Result<(), Box<dyn std::error::Error>> {
        let sockets = smithay::xwayland::XWaylandSockets::prepare(display, true)?;
        let number = sockets.display_number();
        let handles = sockets
            .listen_fds()
            .map(|fd| fd.try_clone_to_owned())
            .collect::<Result<Vec<_>, _>>()?;
        let mut watchers = Vec::new();
        for owned in handles {
            match self.loop_handle.insert_source(
                calloop::generic::Generic::new(
                    owned,
                    calloop::Interest::READ,
                    calloop::Mode::Level,
                ),
                |_, _, runtime| {
                    runtime.request_x11();
                    Ok(calloop::PostAction::Disable)
                },
            ) {
                Ok(token) => watchers.push(token),
                Err(error) => {
                    for token in watchers {
                        self.loop_handle.remove(token);
                    }
                    return Err(Box::new(error));
                }
            }
        }
        self.x11_watchers = watchers;
        self.x11_sockets = Some(sockets);
        self.set_x11_display(number);
        Ok(())
    }

    /// Loop handle for event-source installation (XWayland spawn).
    pub fn loop_handle(&self) -> LoopHandle<'static, Runtime> {
        self.loop_handle.clone()
    }

    /// Put the listener of every security context committed since the
    /// last call on the loop (wp_security_context_v1, #1046): a client
    /// it accepts joins the display inside that context, so no
    /// privileged global admits it. The listener goes once its creator
    /// closes the context's close fd. A connection that cannot be accepted
    /// (no descriptor left) rests the listener instead of ending the loop
    /// (#1071, `security_listener`).
    fn admit_security_contexts(&mut self) {
        use crate::security_listener::{Accept, RestingListener, REST};
        for (source, context) in self.state.take_security_contexts() {
            let inserted = self.loop_handle.insert_source(
                RestingListener::new(source),
                move |accept, _, runtime: &mut Runtime| match accept {
                    Accept::Client(stream) => {
                        let data = ClientState::security_context(&stream, context.clone());
                        if runtime
                            .display
                            .handle()
                            .insert_client(stream, Arc::new(data))
                            .is_ok()
                        {
                            runtime.stats.clients += 1;
                        }
                    }
                    // Said once per run of failures, not at every retry.
                    Accept::Failed {
                        error,
                        repeated: false,
                    } => eprintln!(
                        "tuna-compositor: cannot accept a client on a security context \
                         listener ({error}); it rests {} ms and retries",
                        REST.as_millis()
                    ),
                    Accept::Failed { repeated: true, .. } => {}
                },
            );
            if let Err(error) = inserted {
                eprintln!(
                    "tuna-compositor: security context listener not added: {}",
                    error.error
                );
            }
        }
    }

    /// Mutable protocol state, for the X11 handler impls.
    pub fn state_mut(&mut self) -> &mut State {
        &mut self.state
    }

    /// Take the XWayland server client awaiting its `Ready` event.
    /// (xwayland feature only.)
    #[cfg(feature = "xwayland")]
    pub fn take_pending_x11_client(
        &mut self,
    ) -> Option<smithay::reexports::wayland_server::Client> {
        self.pending_x11_client.take()
    }

    #[cfg(feature = "xwayland")]
    pub(crate) fn x11_startup_failed(&mut self) {
        self.x11_failed = true;
    }

    /// Handle one XWayland server event (spawned source callback).
    /// (xwayland feature only.)
    #[cfg(feature = "xwayland")]
    pub fn on_xwayland_event(&mut self, event: smithay::xwayland::XWaylandEvent) {
        // Known before the window manager starts and any window maps.
        self.manager.set_xwayland_pid(
            self.active_x11_client
                .as_ref()
                .and_then(|client| client.get_data::<smithay::xwayland::XWaylandClientData>())
                .and_then(|data| data.process_id()),
        );
        crate::xwayland::on_xwayland_event(self, event);
    }

    /// The seat's lock LEDs on every physical keyboard (Caps, Num and
    /// Scroll Lock), applied when they changed.
    fn sync_keyboard_leds(&mut self) {
        #[cfg(feature = "drm")]
        if let Backend::Drm(drm) = &mut self.backend {
            drm.sync_keyboard_leds(self.manager.keyboard_led_state());
        }
    }

    /// Live libinput device configuration (#343): empty off hardware,
    /// where there is no libinput context.
    fn input_device_states(&self) -> Vec<serde_json::Value> {
        #[cfg(feature = "drm")]
        if let Backend::Drm(drm) = &self.backend {
            return drm.input_device_states();
        }
        Vec::new()
    }

    /// Queue one coherent compositor-side state snapshot (`TUNA_COMPOSITOR_STATE`,
    /// journeys only; #65). The owned writer atomically publishes the latest body
    /// without making rendering wait on disk. App ids and ids, never titles.
    fn publish_state(&mut self) {
        if self.state_publisher.is_none() {
            return;
        }
        let mut keyboard = self.manager.keyboard_summary(&mut self.state);
        if let Some(keyboard) = keyboard.as_object_mut() {
            let saving = self.numlock.saving(self.manager.keyboard_num_lock());
            keyboard.insert("numlock_saving".into(), saving.into());
        }
        let Some(publisher) = self.state_publisher.as_ref() else {
            return;
        };
        let model = self.manager.model();
        let snapshot = model.snapshot();
        let app_of = |id: u64| {
            snapshot
                .windows
                .iter()
                .find(|w| w.id == id)
                .and_then(|w| w.app_id.clone())
        };
        let overview_open = self.control.overview_open();
        // Previews only once the transition settles: harnesses click
        // where they say.
        let progress = self.overview_motion.progress();
        let scene = (overview_open && progress >= 1.0).then(|| self.overview_layout());
        // Record the drawn transition separately from settled click targets.
        let transition_scene = (progress > 0.0).then(|| self.overview_layout());
        let workspace_cards: Vec<serde_json::Value> = transition_scene
            .iter()
            .flat_map(|l| l.cards.iter())
            .map(|c| {
                serde_json::json!({
                    "workspace": c.workspace, "active": c.active, "alpha": c.alpha,
                    "rect": [c.rect.loc.x, c.rect.loc.y, c.rect.size.w, c.rect.size.h],
                })
            })
            .collect();
        // GNOME's workspace thumbnails strip (three or more workspaces).
        let thumbnails: Vec<serde_json::Value> = transition_scene
            .iter()
            .flat_map(|l| l.thumbnails.iter())
            // A leaving one is no click target, and its number is stale.
            .filter(|t| !t.leaving)
            .map(|t| {
                serde_json::json!({
                    "workspace": t.workspace,
                    "active": t.active,
                    "alpha": t.alpha,
                    "rect": [t.rect.loc.x, t.rect.loc.y, t.rect.size.w, t.rect.size.h],
                })
            })
            .collect();
        let previews: Vec<serde_json::Value> = if let Some(scene) = &scene {
            scene
                .previews
                .iter()
                .filter(|p| p.active)
                .map(|p| {
                    serde_json::json!({
                        "id": p.id,
                        "app_id": app_of(p.id),
                        "rect": [p.rect.loc.x, p.rect.loc.y, p.rect.size.w, p.rect.size.h],
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        // The active workspace's window clones as drawn this frame, also
        // mid-transition, bottom to top (#1512: a held swipe keeps them
        // in window stacking order).
        let transition_previews: Vec<serde_json::Value> = transition_scene
            .iter()
            .flat_map(|l| l.previews.iter())
            .filter(|p| p.active)
            .map(|p| {
                serde_json::json!({
                    "id": p.id,
                    "rect": [p.rect.loc.x, p.rect.loc.y, p.rect.size.w, p.rect.size.h],
                })
            })
            .collect();
        let preview_close = {
            let (shown, hovered) = self.control.overview_previews();
            hovered
                .and_then(|id| shown.iter().find(|p| p.window == id))
                .map(|p| p.close_button())
                .map(|(x, y, w, h)| [x, y, w, h])
        };
        let focused = model.focused();
        #[cfg(feature = "xwayland")]
        let x11_ready = self.state.xwm.is_some();
        #[cfg(not(feature = "xwayland"))]
        let x11_ready = false;
        let overview_blur_json = self
            .overview_blur
            .map(|blur| serde_json::json!({ "sigma": blur.sigma, "brightness": blur.brightness }));
        let lock_blur_json = self
            .lock_blur
            .map(|blur| serde_json::json!({ "sigma": blur.sigma, "brightness": blur.brightness }));
        let lock_effects = self.wallpaper.lock_effects();
        let lock_effects_json = (!lock_effects.is_neutral()).then(|| {
            serde_json::json!({
                "color_rgba_milli": lock_effects.color_rgba_milli,
                "blend_mode": lock_effects.blend_mode,
                "noise_milli": lock_effects.noise_milli,
                "saturation_milli": lock_effects.saturation_milli,
            })
        });
        let focused_border = self
            .manager
            .strip_selected()
            .map(|id| self.manager.strip_border_look(&self.state, id));
        // Launcher placement rule (#1686): configured app ids, sorted.
        let mut launcher_app_ids: Vec<&str> = self
            .manager
            .launcher_app_ids()
            .iter()
            .map(String::as_str)
            .collect();
        launcher_app_ids.sort_unstable();
        let mut doc = serde_json::json!({
            "rendered_frames": self.stats.frames,
            "x11_display": self.x11_display.map(|d| format!(":{d}")),
            "capture_streams": self.casts.len(),
            "remote_input_sessions": self.remote_held.len(),
            // Held-state proof needs only a count, including during lock.
            // Never emit key identities that could expose credential input.
            "seat_pressed_key_count": self.state.pressed_key_count(),
            "x11_ready": x11_ready,
            "bell_rings": self.state.bell_rings(),
            "bell_policy": self.state.protocols.bell.policy(),
            "idle_timeout_ms": self.lock.timeout_ms(),
            "idle_blank_alpha": self.blank_alpha(),
            "power_save_mode": self.power_save.mode(),
            "overview_search": self.overview_search,
            "overview_app_grid": self.overview_app_grid,
            "keyboard": keyboard,
            "background_paint": if self.is_locked() { None } else { self.wallpaper.paint_state() },
            "overview_open": overview_open,
            "animations_enabled": self.input_settings.motion.animations_enabled(),
            "mouse_left_handed": self.input_settings.mouse_left_handed,
            "hot_corners": self.input_settings.hot_corners,
            "touchpad_left_handed": self.input_settings.touchpad_left_handed,
            // GNOME's per-class pointer settings as the shell sent them
            // (#343): the GSettings-to-compositor boundary nested proofs
            // assert; hardware sessions also report applied libinput
            // state per device in `input_devices`.
            "pointer_device_settings": {
                "mouse_accel_profile": self.input_settings.mouse_accel_profile,
                "touchpad": self.input_settings.touchpad,
                "mouse": self.input_settings.mouse,
                "trackball": self.input_settings.trackball,
                "pointing_stick": self.input_settings.pointing_stick,
                "custom_accel": self.input_settings.custom_accel,
                "disable_while_typing_timeout_ms": self.input_settings.disable_while_typing_timeout_ms,
            },
            "locked": self.is_locked(),
            "parental_locked": self.parental_locked,
            // Administrative lockdown backstop (#357): the live
            // `disable-lock-screen` decision `Lock` and idle obey.
            "lock_screen_allowed": self.control.lock_screen_allowed(),
            "active_workspace": model.active_workspace(),
            "focused": focused,
            "focused_app_id": focused.and_then(app_of),
            "focused_rect": focused
                .and_then(|id| self.manager.geometry(id))
                .map(|g| [g.loc.x, g.loc.y, g.size.w, g.size.h]),
            // Floating ("gnome") or niri's strip ("scroll"), and how far
            // the strip's view has scrolled.
            "session_mode": match self.manager.session_mode() {
                crate::windows::SessionMode::Scroll => "scroll",
                crate::windows::SessionMode::Gnome => "gnome",
            },
            "strip_offset": self.manager.strip_offset(),
            // Each strip's output, workspace, offset and columns (ADR 0019).
            "strips": self.manager.strips_summary(),
            // What the top bar's position bar is told (#2010).
            "strip_view_position": self.manager.strip_view_position(&self.state),
            // Tabbed columns (`Super+W`): whether the focused column shows
            // tabs, and the windows hidden behind its active tab.
            "focused_column_tabbed": self.manager.focused_column_tabbed(),
            // Super+Ctrl+Shift+F: the focused column's client is told it is
            // fullscreen.
            "focused_windowed_fullscreen": self
                .manager
                .model()
                .focused()
                .is_some_and(|id| self.manager.is_windowed_fullscreen(id)),
            // Super+Ctrl+V: whether the focused window is in scroll mode's
            // floating layer.
            "focused_strip_floating": self
                .manager
                .model()
                .focused()
                .is_some_and(|id| self.manager.floats_over_strip(id)),
            "tab_hidden": self.manager.tab_hidden_ids(),
            "tab_indicators": self
                .manager
                .tab_indicators()
                .into_iter()
                .map(|tab| {
                    serde_json::json!({
                        "window": tab.id,
                        "rect": [tab.rect.loc.x, tab.rect.loc.y, tab.rect.size.w, tab.rect.size.h],
                        "active": tab.active,
                    })
                })
                .collect::<Vec<_>>(),
            // The off-screen column's window shown small at the edge the
            // pointer is on.
            "edge_preview": self.manager.edge_preview(&self.state).map(|preview| {
                let r = preview.rect;
                serde_json::json!({
                    "window": preview.id,
                    "rect": [r.loc.x, r.loc.y, r.size.w, r.size.h],
                })
            }),
            "strip_swipe": self.manager.strip_swiping(),
            "strip_swipe_fingers": self.strip_swipe_fingers.count(),
            "workspace_swipe_fingers": self.workspace_swipe_fingers.count(),
            "strip_swipe_sensitivity": self.strip_swipe_tuning.sensitivity,
            "strip_swipe_friction": self.strip_swipe_tuning.friction,
            // The `org.tuna.shell.strip.keybindings` keys not at their
            // defaults, each with its accelerators (#2002).
            "strip_keybindings_changed": self.manager.changed_strip_keybindings(),
            // How the focused column is marked (#1497), and where
            // PaperWM's selection frames this frame (the window rectangle;
            // the selection reaches `selection_style.size` past it and its
            // border).
            "focus_indicator": match self.manager.focus_indicator() {
                crate::windows::FocusIndicator::PaperWm => "paperwm",
                crate::windows::FocusIndicator::Ring => "ring",
                crate::windows::FocusIndicator::None => "none",
            },
            // The selection's keys (#2027): `radius` is -1 when it follows
            // the window's corners.
            "selection_style": {
                "size": self.manager.selection_style().size,
                "radius": self.manager.selection_style().radius,
            },
            // The ring's width and its colour now (#2027), drawn only when
            // it is the indicator.
            "focus_ring": {
                "width": self.manager.focus_ring().width,
                "color": self
                    .manager
                    .focus_ring_color(&self.state, self.wallpaper.accent())
                    .map(rgb_json),
            },
            // The gradient drawn instead of that colour, if one is set.
            "focus_ring_gradient": self
                .manager
                .focus_ring_gradient(&self.state)
                .map(gradient_json),
            // The width of every strip window's border, and the focused
            // one's colour and gradient now (#2027).
            "strip_border": {
                "width": self.manager.strip_border().width,
                "color": focused_border.map(|(color, _)| rgb_json(color)),
                "gradient": focused_border
                    .and_then(|(_, gradient)| gradient)
                    .map(gradient_json),
            },
            "high_contrast": self.manager.high_contrast(),
            "selection_rect": self
                .manager
                .selection_rect()
                .map(|g| [g.loc.x, g.loc.y, g.size.w, g.size.h]),
            // Every focus mark drawn: the focused workspace's, and each
            // other workspace's while a switch slides them into view.
            "focus_marks": self
                .manager
                .focus_marks()
                .iter()
                .map(|mark| {
                    let g = mark.rect;
                    serde_json::json!({
                        "workspace": mark.workspace,
                        "window": mark.window,
                        "rect": [g.loc.x, g.loc.y, g.size.w, g.size.h],
                        "alpha": mark.alpha,
                        "focused": mark.focused,
                    })
                })
                .collect::<Vec<_>>(),
            // Where the strip is drawn this frame: trails the target
            // on niri's view-movement spring, equal once settled.
            "strip_view": self.manager.strip_view(),
            // GNOME's size-change transitions (#496): in flight, and the
            // last few with every drawn frame, for the proofs.
            "size_changes": self.manager.size_changes().to_json(),
            "minimized": snapshot
                .windows
                .iter()
                .map(|w| w.id)
                .filter(|id| self.manager.is_minimized(*id))
                .collect::<Vec<_>>(),
            // Mosaic (experiment): on, arranging, and its last layout.
            "mosaic": self.manager.mosaic_summary(),
            // Launcher placement rule (#1686): configured app ids and live launchers.
            "launcher_app_ids": launcher_app_ids,
            "launchers": snapshot
                .windows
                .iter()
                .filter(|w| self.manager.is_launcher(w.id))
                .filter_map(|w| {
                    let g = self.manager.geometry(w.id)?;
                    Some(serde_json::json!({
                        "id": w.id,
                        "app_id": w.app_id,
                        "focused": w.focused,
                        "rect": [g.loc.x, g.loc.y, g.size.w, g.size.h],
                        "layout": format!("{:?}", self.manager.window_layout(w.id)?),
                    }))
                })
                .collect::<Vec<_>>(),
            "above": snapshot
                .windows
                .iter()
                .map(|w| w.id)
                .filter(|id| self.manager.is_above(*id))
                .collect::<Vec<_>>(),
            "windows": self.manager.overview_windows().iter().map(|w| {
                // An X11 window's frame (P-WM-10); all three null for a
                // native window.
                let x11_frame = self.manager.x11_frame_state(w.id);
                let surface = self.manager.surface_input_state(w.id);
                serde_json::json!({
                    // Mutter's `demands-attention` and `urgent` flags.
                    "demands_attention": self.manager.demands_attention(w.id),
                    "urgent": self.manager.is_urgent(w.id),
                    // The window's surface, shadow included (null while
                    // it has no buffer: an X11 window whose frame just
                    // came or went), and the bounding box of its input
                    // region (null: none set, the whole surface takes
                    // input).
                    "surface_rect": surface.map(|(rect, _)| rect),
                    "input_rect": surface.and_then(|(_, input)| input),
                    "id": w.id,
                    "app_id": app_of(w.id),
                    "title": model.window(w.id).map(|w| w.title.clone()),
                    "introspect_eligible": self.manager.is_introspect_eligible(w.id),
                    "x11_window_id": self.manager.x11_window_id(w.id),
                    // `_NET_WM_ICON_GEOMETRY`, the X11 client's minimize target.
                    "client_icon_geometry": self.manager.client_icon_geometry(w.id)
                        .map(|r| [r.loc.x, r.loc.y, r.size.w, r.size.h]),
                    // Whether a frames-client frame holds the window.
                    "x11_framed": x11_frame.map(|(framed, _, _)| framed),
                    // Its visible borders: left, right, top, bottom.
                    "x11_frame_extents": x11_frame.map(|(_, extents, _)| extents),
                    // The X11 window carrying the surface: `rect` grown
                    // by the invisible borders (shadow, resize handles).
                    "x11_buffer_rect": x11_frame.map(|(_, _, buffer)| buffer),
                    "parent_window_id": self.manager.transient_parent(w.id),
                    "application_window_id": self.manager.application_window(w.id),
                    "icon": model.window(w.id).and_then(|w| w.icon.clone()),
                    "workspace": w.workspace,
                    "layout": self.manager.window_layout(w.id).map(|layout| format!("{layout:?}")),
                    // Shown on every workspace; `workspace` is then the
                    // active one.
                    "on_all_workspaces": model.window(w.id)
                        .is_some_and(|w| w.on_all_workspaces),
                    "rect": [w.geometry.loc.x, w.geometry.loc.y, w.geometry.size.w, w.geometry.size.h],
                    // The committed buffer, client shadows included (GNOME's buffer rect).
                    "buffer_rect": self.manager.surface_of(w.id).and_then(|s| {
                        let size = crate::windows::buffer_size(&s)?;
                        let origin = crate::popup::surface_origin(&s, w.geometry.loc);
                        Some([origin.x, origin.y, size.w, size.h])
                    }),
                    // Its mapped xdg popups (GTK 4 popovers, menus), bottom to
                    // top: each window geometry and committed buffer, in the
                    // global space. A popover's widgets report extents in the
                    // popover's own surface, not the window's.
                    "popups": self.manager.surface_of(w.id).map(|s| {
                        let origin = crate::popup::surface_origin(&s, w.geometry.loc);
                        crate::popup::reported_popups(&s, origin, true).iter().map(|p| {
                            let size = crate::windows::buffer_size(&p.surface);
                            serde_json::json!({
                                "rect": [p.rect.loc.x, p.rect.loc.y, p.rect.size.w, p.rect.size.h],
                                "buffer_rect": size.map(|size| [p.origin.x, p.origin.y, size.w, size.h]),
                            })
                        }).collect::<Vec<_>>()
                    }).unwrap_or_default(),
                    // Its mapped subsurfaces, global: GTK 4 draws some popovers
                    // (Connections' address popover) in one, not an xdg popup.
                    "subsurfaces": self.manager.surface_of(w.id).map(|s| {
                        let origin = crate::popup::surface_origin(&s, w.geometry.loc);
                        crate::popup::placed_subsurfaces(&s, origin).iter()
                            .map(|r| [r.loc.x, r.loc.y, r.size.w, r.size.h])
                            .collect::<Vec<_>>()
                    }).unwrap_or_default(),
                    // The committed ext-background-effect blur region,
                    // surface-local, as the client sent it (null: none).
                    // Blurred behind as a whole at the shell's request
                    // (Blur my Shell's applications).
                    "blur_behind": self.blur_policy.blurs(app_of(w.id).as_deref()),
                    "blur_style": {
                        "radius": self.state.protocols.background_effects.style().radius,
                        "brightness": self.state.protocols.background_effects.style().brightness,
                    },
                    "blur_region": self.manager.surface_of(w.id)
                        .and_then(|s| crate::background_effect::blur_region(&s))
                        .map(|rects| rects.iter()
                            .map(|r| [r.loc.x, r.loc.y, r.size.w, r.size.h])
                            .collect::<Vec<_>>()),
                })
            }).collect::<Vec<_>>(),
            "previews": previews,
            "transition_previews": transition_previews,
            // What the shell's preview chrome was last told: the hovered
            // preview, whose caption and close button it shows, and that
            // close button's rect (#1530).
            "preview_hovered": self.control.overview_previews().1,
            // The previews the shell was told to draw chrome and hit
            // targets for: a row panned past the card's edge leaves the
            // cut-off ones out (#4159).
            "preview_published": self.control.overview_previews().0.iter()
                .map(|p| serde_json::json!([p.window, p.x, p.y, p.width, p.height]))
                .collect::<Vec<_>>(),
            "preview_close": preview_close,
            // A scroll-mode row of previews wider than its card: how far it
            // is panned and the preview that is in the middle, the selected
            // one (#4159).
            "overview_row": scene.as_ref().and_then(|s| s.row.as_ref()).map(|row| serde_json::json!({
                "selected": row.selected, "offset": row.offset, "max": row.max, "ids": row.ids,
            })),
            "thumbnails": thumbnails,
            "workspace_placeholder": scene.as_ref().and_then(|s| s.placeholder).map(|(at, r)| serde_json::json!({
                "workspace": at, "rect": [r.loc.x, r.loc.y, r.size.w, r.size.h],
            })),
            "overview_progress": progress,
            // Blur my Shell's overview backdrop (`SetOverviewBlur`), or
            // null for GNOME's flat grey.
            "overview_blur": overview_blur_json,
            // Blur my Shell's `blur-on-overview` (`overview_window_blur`).
            "overview_window_blur": self.state.protocols.background_effects.overview_windows(),
            // Blur my Shell's lock background (`SetLockBlur`), or null for
            // GNOME's own.
            "lock_blur": lock_blur_json,
            // Its lockscreen effects (`lock_effects`), or null for none.
            "lock_effects": lock_effects_json,
            "resize_popup": self.control.resize_popup().map(|popup| serde_json::json!({
                "rect": [popup.x, popup.y, popup.width, popup.height],
                "columns": popup.columns,
                "rows": popup.rows,
            })),
            // GNOME's controls state: 0 desktop, 1 window picker, 2 app grid.
            "overview_state": self.overview_motion.controls_state(self.overview_app_grid),
            "workspace_cards": workspace_cards,

            // The Alt+Tab switcher's window thumbnails being drawn.
            "switcher_thumbnails": self.switcher_thumbnails.len(),
            // ... and how opaque each window image is drawn (#501).
            "switcher_thumbnail_alphas": switcher_previews(&self.manager, &self.switcher_thumbnails)
                .iter()
                .map(|p| p.alpha)
                .collect::<Vec<_>>(),
            // GNOME's tile preview while a dragged window is over a
            // snap edge or a Mosaic slot: the window and the area it
            // would fill.
            "tile_preview": self.manager.tile_preview(&self.state).map(|(id, r)| {
                serde_json::json!({
                    "window": id,
                    "rect": [r.loc.x, r.loc.y, r.size.w, r.size.h],
                })
            }),
            "layers": crate::layer::layer_layout(&self.state)
                .iter()
                .filter_map(|(surface, (x, y), _)| {
                    let record = self
                        .state
                        .panel_surfaces
                        .iter()
                        .find(|r| r.surface == *surface)?;
                    let size = crate::layer::placed_size(&self.state, surface)?;
                    Some(serde_json::json!({
                        "namespace": record.namespace,
                        "rect": [x, y, size.w, size.h],
                        // The committed ext-background-effect blur region,
                        // surface-local (null: none), as for windows.
                        "blur_region": crate::background_effect::blur_region(surface)
                            .map(|rects| rects.iter()
                                .map(|r| [r.loc.x, r.loc.y, r.size.w, r.size.h])
                                .collect::<Vec<_>>()),
                        // Whether the last frame drew that blur "static"
                        // (the wallpaper, blurred once) or "live".
                        "blur_source": crate::background_effect::blur_region(surface)
                            .and_then(|_| self.blur_sources.of(surface)),
                        // Its mapped xdg popups (the date menu, menus,
                        // popovers), bottom to top, in the global space,
                        // each with its own committed blur region.
                        "popups": crate::popup::reported_popups(surface, (*x, *y).into(), false)
                            .iter()
                            .map(|p| serde_json::json!({
                                "rect": [p.rect.loc.x, p.rect.loc.y, p.rect.size.w, p.rect.size.h],
                                // Where its surface origin lands: its
                                // blur region is local to that.
                                "origin": [p.origin.x, p.origin.y],
                                "blur_region": crate::background_effect::blur_region(&p.surface)
                                    .map(|rects| rects.iter()
                                        .map(|r| [r.loc.x, r.loc.y, r.size.w, r.size.h])
                                        .collect::<Vec<_>>()),
                            }))
                            .collect::<Vec<_>>(),
                    }))
                })
                .collect::<Vec<_>>(),
        });
        // Keep this nested object outside the large json! expansion so
        // additions cannot exceed serde_json's default macro recursion bound.
        // One clock/sample also makes the diagnostic tuple internally coherent.
        let wellbeing_now = self.animation_clock.now();
        let wellbeing_sample = self.wellbeing_effects.sample(wellbeing_now);
        // The minimap shown while Super is held (#2010).
        doc["strip_minimap"] = serde_json::json!(self.manager.strip_minimap(&self.state));
        doc["wellbeing_effects"] = serde_json::json!({
            "desaturation": wellbeing_sample.desaturation,
            "brightness": wellbeing_sample.brightness,
            "animating": self.wellbeing_effects.animating(wellbeing_now),
        });
        // Hide from Screen Sharing (#1725): a marked window's dialogs too.
        let mut capture_excluded = Vec::from_iter(self.manager.capture_excluded());
        capture_excluded.sort_unstable();
        doc["capture_excluded"] = serde_json::json!(capture_excluded);
        let color_filter = self.wellbeing_effects.filter();
        doc["color_filter"] = serde_json::json!({
            "filter": color_filter.nick(),
            "matrix": crate::color_filter::matrix(color_filter),
        });
        // Where the switcher's window images go: each frame the shell laid
        // out (the window switcher's 128px boxes, altTab.js
        // WINDOW_PREVIEW_SIZE), and the window fitted into it.
        doc["switcher_thumbnail_frames"] = serde_json::json!(self
            .switcher_thumbnails
            .iter()
            .map(|t| [t.x, t.y, t.width, t.height])
            .collect::<Vec<_>>());
        doc["switcher_thumbnail_windows"] =
            serde_json::json!(switcher_previews(&self.manager, &self.switcher_thumbnails)
                .iter()
                .map(|p| [p.rect.loc.x, p.rect.loc.y, p.rect.size.w, p.rect.size.h])
                .collect::<Vec<_>>());
        // The window switcher's app icon surfaces drawn over those images.
        doc["switcher_icon_layers"] =
            serde_json::json!(switcher_icon_layers(&self.state, &self.switcher_thumbnails).len());
        // Overdraw per output for the last drawn frame (#503).
        doc["workspaces"] = serde_json::json!(model.workspaces());
        // GNOME's Multitasking preferences as the compositor applies them
        // (P-WM-08), so nested proofs wait for delivery, not a sleep.
        let policy = &self.input_settings.workspace_policy;
        doc["multitasking"] = serde_json::json!({
            "dynamic_workspaces": policy.dynamic,
            "num_workspaces": policy.fixed_count,
            "workspaces_only_on_primary": policy.only_on_primary,
            "edge_tiling": policy.edge_tiling,
            "corner_tiling": policy.corner_tiling,
            "capture_exclusion": policy.capture_exclusion,
            "center_new_windows": self.input_settings.center_new_windows,
            "auto_maximize": self.input_settings.auto_maximize,
            "overlay_key": self.input_settings.overlay_key,
            "overlay_keycodes": self.triggers.overlay_keycodes(),
            "super_tap_action": format!("{:?}", self.triggers.tap_action()).to_lowercase(),
        });
        // Bottom-to-top stacking and GNOME's live focus policy (P-WM-09).
        doc["stacking"] = serde_json::json!(self.manager.stacking_order());
        // Override-redirect X11 windows (menus, tooltips), bottom to top:
        // drawn, never in `windows` or `stacking` (P-SY-04). `rect` is
        // where the X server has the window, `owner` the window it shows
        // with, `shown` whether it is on screen now.
        #[cfg(feature = "xwayland")]
        let x11_unmanaged = self
            .manager
            .x11_unmanaged_state()
            .into_iter()
            .map(|(xid, rect, owner, shown, kind)| {
                serde_json::json!({
                    "x11_window_id": xid,
                    "rect": [rect.loc.x, rect.loc.y, rect.size.w, rect.size.h],
                    "owner": owner,
                    "shown": shown,
                    "type": kind,
                })
            })
            .collect::<Vec<_>>();
        #[cfg(not(feature = "xwayland"))]
        let x11_unmanaged = Vec::<serde_json::Value>::new();
        doc["x11_unmanaged"] = x11_unmanaged.into();
        let focus_policy = self.manager.focus_policy();
        doc["focus_policy"] = serde_json::json!({
            "focus_mode": focus_policy.mode.as_str(),
            "focus_new_windows": focus_policy.focus_new_windows.as_str(),
            "auto_raise": focus_policy.auto_raise,
            "auto_raise_delay_ms": focus_policy.auto_raise_delay.as_millis() as u64,
            "raise_on_click": focus_policy.raise_on_click,
            "modifier": focus_policy.modifier,
            "resize_with_right_button": focus_policy.resize_with_right_button,
            "focus_change_on_pointer_rest": focus_policy.focus_change_on_pointer_rest,
        });
        doc["window_lifecycle"] = self.manager.window_lifecycle().to_json();
        // Published dash icons; minimize uses one only while the dash shows.
        doc["dash_icon_targets"] = self.manager.icon_geometries_json();
        doc["menu_close"] = self.menu_close.to_json();
        doc["modal_dim"] = self.manager.modal_dim().to_json();
        doc["frame_cost"] = self
            .frame_costs
            .iter()
            .map(|(name, cost)| (name.clone(), cost.to_json()))
            .collect::<serde_json::Map<_, _>>()
            .into();
        // The outputs whose lock surface the compositor draws while
        // locked; the others show only the lock background.
        doc["lock_outputs"] = self.state.lock_surface_outputs().into();
        // Windows whose frame callbacks run at the hidden rate, or not at
        // all once suspended.
        let clones_shown = self.overview_motion.progress() > 0.0
            || !self.switcher_thumbnails.is_empty()
            || !self.casts.is_empty();
        let shown = shown_ids(
            &self.manager,
            &self.frame_costs,
            clones_shown,
            self.is_locked(),
        );
        doc["throttled_windows"] = serde_json::json!(snapshot
            .windows
            .iter()
            .map(|w| w.id)
            .filter(|id| !shown.contains(id))
            .collect::<Vec<_>>());
        // Windows in Mutter's suspend state (xdg_toplevel `suspended`).
        doc["suspended_windows"] = serde_json::json!(self.manager.suspended_windows());
        doc["wallpaper_diagnostics"] = if self.is_locked() {
            serde_json::Value::Null
        } else {
            self.wallpaper.diagnostics()
        };
        // GNOME's workspace switch: the drawn strip while it moves, and
        // the last finished switches with their timing.
        doc["workspace_slide"] = self
            .manager
            .workspace_slide()
            .snapshot(self.animation_clock.now());
        // Each output's own slide distance along the motion's axis: its
        // width plus the spacing, or its height plus a tenth, when
        // workspaces are on every output; 0 for secondary outputs when
        // workspaces are only on the primary.
        if let Some(flight) = doc["workspace_slide"]["in_flight"].as_object_mut() {
            let sizes = self.state.output_logical_sizes();
            let primary = self.state.primary_output_name();
            let per_output = per_output_slide_distances(
                &sizes,
                self.manager.workspace_slide().axis(),
                primary.as_deref(),
                self.input_settings.workspace_policy.only_on_primary,
            );
            flight.insert("per_output".into(), per_output.into());
            // How far each window drawn this frame is shifted by the
            // strip (0 for a window on every workspace).
            let (window_dx, window_dy): (serde_json::Map<_, _>, serde_json::Map<_, _>) = self
                .manager
                .render_entries()
                .into_iter()
                .map(|(id, ..)| {
                    let offset = self.manager.slide_offset(id);
                    (
                        (id.to_string(), offset.x.into()),
                        (id.to_string(), offset.y.into()),
                    )
                })
                .unzip();
            flight.insert("window_dx".into(), window_dx.into());
            flight.insert("window_dy".into(), window_dy.into());
        }
        doc["transitions"] = self.transitions_diagnostics();
        native_keyboard_observer::publish(&self.manager, &self.state, &mut doc);
        // GNOME Settings' display configuration (#340): modes, the
        // kernel's CRTC modes on hardware, pending confirmation.
        doc["display_config"] = self.display_config_diagnostics();
        // The window manager's outputs (wl_outputs) and the output each
        // window returns to, for the hotplug storm.
        let primary_output = self.state.primary_output_name();
        doc["outputs"] = self
            .state
            .output_slices()
            .into_iter()
            .map(|(name, r)| {
                serde_json::json!({
                    "primary": primary_output.as_deref() == Some(name.as_str()),
                    "name": name,
                    "rect": [r.loc.x, r.loc.y, r.size.w, r.size.h],
                })
            })
            .collect::<Vec<_>>()
            .into();
        doc["window_outputs"] = snapshot
            .windows
            .iter()
            .map(|w| {
                (
                    w.id.to_string(),
                    serde_json::json!(self.manager.preferred_output(w.id)),
                )
            })
            .collect::<serde_json::Map<_, _>>()
            .into();
        doc["orientation"] = self.orientation_diagnostics();
        doc["touch"] = self.touch_diagnostics();
        doc["color"] = self.color_diagnostics();
        let motion = self.input_settings.motion;
        doc["motion_policy"] = serde_json::json!(motion.level.as_str());
        doc["animation_slowdown"] = serde_json::json!(motion.slowdown());
        // Only a frozen clock is reported: real time would rewrite the
        // state file every frame.
        let manual = self.animation_clock.is_manual();
        doc["animation_clock_manual"] = serde_json::json!(manual);
        doc["proof_swipe_sequence"] = serde_json::json!(self.proof_swipe_sequence);
        doc["touchpad_swipe"] = self.shell_swipe.snapshot();
        doc["animation_clock_ms"] =
            serde_json::json!(manual.then(|| self.animation_clock.now().as_millis() as u64));
        doc["overview_motion"] = self.overview_motion.diagnostics();
        // The active card's clip radius in output pixels, from the
        // function the frame is drawn with, and its width in logical
        // pixels; both null while the overview is not drawn or the cards
        // fall back to their baked pictures.
        let card = (self.overview_motion.progress() > 0.0 && self.wallpaper.clips_cards())
            .then(|| {
                let scale = match &self.backend {
                    Backend::Winit(_) => self.scale,
                    #[cfg(feature = "drm")]
                    Backend::Drm(_) => self
                        .state
                        .scale_for(Rectangle::from_size(self.state.primary_size()))
                        .fractional_scale(),
                };
                let layout = self.overview_layout();
                let card = layout.cards.iter().find(|c| c.active)?;
                Some((layout.card_style(card, scale).radius, card.rect.size.w))
            })
            .flatten();
        doc["overview_motion"]["card_radius"] = serde_json::json!(card.map(|c| c.0));
        doc["overview_motion"]["card_width"] = serde_json::json!(card.map(|c| c.1));
        // Pending app launches behind the busy cursor (#1193).
        doc["startup"] = self.state.startup.snapshot(Instant::now());
        doc["cursor"] = self
            .cursor
            .diagnostics(self.animation_clock.now(), self.is_locked());
        // Whether a pointer is drawn at all, locked or not (#1879).
        doc["pointer_drawn"] = serde_json::json!(self.cursor.drawn());
        // The zoom region's geometry only (#349): no frame content.
        doc["magnifier"] = self.magnifier.diagnostics();
        doc["screen_reader_pid"] = serde_json::json!(self.orca.pid());
        doc["screen_reader_state"] = serde_json::json!(self.orca.state());
        // Shell supervision (#203's crash-loop stress): the supervised
        // shell's PID, restarts spent from its budget, and whether the
        // compositor's recovery overlay is up.
        doc["shell"] = serde_json::json!({
            "pid": self.shell.child_pid(),
            "restarts_used": self.shell.restarts_used(),
            "max_restarts": self.shell.policy().max_attempts,
            "overlay_visible": self.overlay.visible,
        });
        doc["a11y_keyboard"] = self
            .a11y_keyboard
            .as_ref()
            .map_or(serde_json::Value::Null, |monitor| monitor.snapshot());
        // Keep backend-specific observations outside the large scene macro so
        // its expansion remains below the compiler's default recursion limit.
        // These values keep the same flat JSON fields and suppress lock input.
        doc["native_relative_motion_count"] = serde_json::json!((!self.is_locked())
            .then_some(match &self.backend {
                #[cfg(feature = "drm")]
                Backend::Drm(drm) => Some(drm.relative_motion_events()),
                Backend::Winit(_) => None::<u64>,
            })
            .flatten());
        doc["pointer_position"] = serde_json::json!((!self.is_locked()).then(|| {
            let pos = self.manager.pointer_pos();
            [pos.x, pos.y]
        }));
        // The layer surface the pointer is on (null: a window or nothing).
        doc["pointer_focus"] = serde_json::json!((!self.is_locked())
            .then(|| crate::layer::pointer_focus_namespace(&self.state))
            .flatten());
        doc["interactive_move_window"] = serde_json::json!(if self.is_locked() {
            None
        } else {
            self.manager.interactive_move_window()
        });
        doc["input_aids"] = self.input_aids_summary();
        // What the on-screen keyboard follows (#349): the focused field's
        // content type only, never text; nothing while locked.
        doc["text_input"] = if self.is_locked() {
            serde_json::Value::Null
        } else {
            let focus = self
                .state
                .seat
                .get_keyboard()
                .and_then(|k| k.current_focus());
            self.state
                .protocols
                .text_inputs
                .focus(focus.as_ref())
                .map_or(
                    serde_json::Value::Null,
                    |field| serde_json::json!({ "purpose": field.purpose, "hints": field.hints }),
                )
        };
        // gnome-shell's keyboard window slide (#349): which window the
        // keyboard moved up, by id and frame, for the OSK proof.
        doc["osk_window_slide"] = match self.manager.osk_slide_window() {
            Some(id) if !self.is_locked() => serde_json::json!({
                "window": id,
                "y": self.manager.geometry(id).map(|g| g.loc.y),
                "easing": self.manager.osk_slide_running(),
            }),
            _ => serde_json::Value::Null,
        };
        // Owned proof diagnostics only: no credentials, prompts or typed input.
        doc["auth_owner"] = if std::env::var_os("TUNA_LOCK_TRACE").is_some() {
            serde_json::json!({ "outer_pending": self.unlock_worker.is_some(),
                "conversations": self.auth.diagnostics(),
                "backend_unretired": self.unlock_quarantined.is_some(),
                "epoch": self.unlock_generation.load(std::sync::atomic::Ordering::Acquire),
                "attempt": self.unlock_worker.as_ref().map(|worker| worker.attempt).or(self.unlock_quarantined).or(self.auth.password_attempt()).map(|attempt| serde_json::json!({
                    "serial": attempt.serial, "epoch": attempt.epoch,
                    "origin": attempt.origin.map(|origin| serde_json::json!({
                        "connection": origin.connection, "request": origin.request }))
                })) })
        } else {
            serde_json::Value::Null
        };
        #[cfg(feature = "drm")]
        {
            doc["sleep_delay"] = serde_json::json!(self.sleep_delay.record());
        }
        doc["pointer_fullscreen_blocked"] = serde_json::json!(
            (!self.is_locked()).then(|| self.manager.fullscreen_at(self.manager.pointer_pos()))
        );
        // GTK's default text direction as the shell reports it: the side
        // GNOME's hot corner and pressure barrier take (#336).
        doc["right_to_left"] = serde_json::Value::Bool(self.input_settings.right_to_left);
        // Live libinput device configuration (#343): beside the macro,
        // which is already at its recursion limit.
        // Keep this unlocked drag observation outside the large scene macro.
        doc["client_dnd_active"] =
            serde_json::Value::Bool(!self.is_locked() && self.state.client_dnd_active());
        // Canonical view AND column spring state, outside the large scene macro.
        doc["strip_animating"] = serde_json::Value::Bool(self.manager.strip_animating());
        doc["input_devices"] = serde_json::Value::Array(self.input_device_states());
        #[cfg(feature = "drm")]
        if let Backend::Drm(drm) = &self.backend {
            doc["tablets"] = drm.tablets_introspect(self.is_locked());
            doc["touchscreens"] = drm.touchscreens_introspect();
            if let Some(planes) = drm.cursor_planes(self.is_locked()) {
                doc["cursor_planes"] = serde_json::json!(planes);
            }
            if let Some(outputs) = drm.direct_scanout(self.state.offers_dmabuf_feedback()) {
                doc["direct_scanout"] = serde_json::json!(outputs);
            }
            write_overlay_planes_state(&mut doc, drm.overlay_planes());
            if let Some(outputs) = drm.vrr() {
                doc["vrr"] = serde_json::json!(outputs);
            }
        }
        let doc = crate::grid_trace::operation(&self.state, "state_serialize", || doc.to_string());
        publisher.publish(doc);
    }

    /// The overview at rest on the primary output (#54): the window
    /// picker or the app grid, before any animation, or between them and
    /// between workspaces where a swipe draws it.
    fn overview_base(&self) -> crate::overview::OverviewLayout {
        overview_base_for(
            &self.state,
            &self.manager,
            &self.input_settings,
            &self.overview_motion,
            self.overview_app_grid,
        )
    }

    /// The preview being dragged and where it was grabbed.
    fn overview_dragged(&self) -> Option<(u64, Point<f64, Logical>)> {
        match self.overview_drag {
            Some((id, start, true)) => Some((id, start)),
            _ => None,
        }
    }

    /// Overview scene on the primary output as drawn this frame.
    fn overview_layout(&self) -> crate::overview::OverviewLayout {
        let output = Rectangle::new((0, 0).into(), self.state.primary_size());
        self.overview_motion.scene(
            &self.overview_base(),
            self.overview_dragged(),
            self.manager.pointer_pos(),
            output,
            crate::windows::WORK_AREA_TOP,
            &self.manager.overview_windows(),
        )
    }

    /// Advance the overview's animations (GNOME 51 timings, times the
    /// slow-down factor) unless a swipe holds the transition. Fade-only
    /// keeps fades and snaps motion. Returns whether the overview is
    /// drawn at all.
    fn step_overview_transition(&mut self) -> bool {
        let now = self.animation_clock.now();
        let dt = now.saturating_sub(self.overview_progress_at).as_secs_f64() * 1000.0;
        self.overview_progress_at = now;
        let cues = crate::overview::OverviewCues {
            open: self.control.overview_open(),
            app_grid: self.overview_app_grid,
            search: self.overview_search,
            motion: self.input_settings.motion,
        };
        self.overview_motion
            .step_progress(dt, cues.open, cues.motion);
        if self.overview_motion.progress() > 0.0 {
            let mut base = self.overview_base();
            // The strip follows its thumbnails through renumbering.
            for card in &mut base.thumbnails {
                card.key = Some(self.manager.workspace_key(card.workspace));
            }
            self.overview_motion.step_scene(
                dt,
                &base,
                cues,
                self.overview_dragged(),
                self.manager.pointer_pos(),
            );
        } else {
            self.overview_motion.reset_scene();
        }
        self.overview_motion.progress() > 0.0
    }

    fn animated_tile_preview(
        &mut self,
        target: Option<(u64, Rectangle<i32, Logical>)>,
    ) -> Option<(u64, Rectangle<i32, Logical>)> {
        let Some((id, to)) = target else {
            self.tile_animation = None;
            return None;
        };
        let now = self.animation_clock.now();
        let motion = self.input_settings.motion;
        let unchanged = self
            .tile_animation
            .as_ref()
            .is_some_and(|(old, animation, _)| *old == id && animation.to == to);
        if !unchanged {
            let from = self
                .tile_animation
                .as_ref()
                .filter(|(old, _, _)| *old == id)
                .map(|(_, animation, start)| {
                    animation.value_at(
                        now.saturating_sub(*start).as_secs_f64() / motion.slowdown(),
                        motion.allows_motion(),
                    )
                })
                .or_else(|| self.manager.render_geometry(id))
                .unwrap_or(to);
            self.tile_animation = Some((id, crate::animation::EaseRect { from, to }, now));
        }
        let (_, animation, start) = self.tile_animation.as_ref()?;
        Some((
            id,
            animation.value_at(
                now.saturating_sub(*start).as_secs_f64() / motion.slowdown(),
                motion.allows_motion(),
            ),
        ))
    }

    /// Advance the scroll-mode strip view on its spring by the time
    /// since the last frame (niri's view-movement animation), slowed by
    /// GNOME's slow-down factor, and Mosaic's window springs with it.
    fn step_strip_view(&mut self) {
        let now = self.animation_clock.now();
        let dt = now.saturating_sub(self.strip_view_at).as_secs_f64();
        self.strip_view_at = now;
        let animation_dt = dt / self.input_settings.motion.slowdown();
        self.manager
            .step_strip_view_with_pointer_dt(animation_dt, dt);
        self.manager.step_mosaic(animation_dt);
    }

    /// Start and advance GNOME's size-change transitions (#496) before
    /// the scene is built. Skipped while the overview is open or a
    /// three-finger swipe is held, as GNOME's `_shouldAnimate`.
    fn step_size_changes(&mut self) {
        let policy = crate::size_change::Policy::from_motion(self.input_settings.motion);
        let allowed = !self.control.overview_open() && !self.shell_swipe.active();
        let now = self.animation_clock.now();
        let renderer = match &mut self.backend {
            Backend::Winit(backend) => backend.renderer(),
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => drm.renderer_mut(),
        };
        crate::size_change::step_frame(
            &mut self.manager,
            renderer,
            &self.state,
            now,
            policy,
            allowed,
        );
    }

    /// Follow the active workspace with GNOME's switch animation; the
    /// overview (and the lock) settle it at once.
    fn step_workspace_slide(&mut self) {
        let now = self.animation_clock.now();
        let policy = self.input_settings.motion;
        let suspended = self.overview_motion.progress() > 0.0
            || self.control.overview_open()
            || self.is_locked();
        let size = self.state.primary_size();
        let output = (size.w, size.h);
        let model = self.manager.model();
        let active = model.active_workspace();
        let workspaces = model.workspaces().to_vec();
        self.manager
            .observe_workspace_slide(output, policy, suspended, now);
        // A key that ran into the first or last workspace: with
        // `edge-feedback` on, the strip bumps. Not under the overview or
        // the lock (they settle the strip), and a switch drawn this
        // frame takes precedence.
        if let Some(direction) = self.manager.take_edge_bump() {
            if !suspended {
                let path = self.manager.slide_path(output);
                self.manager.workspace_slide_mut().bump(
                    active,
                    &workspaces,
                    path,
                    policy,
                    direction,
                    now,
                );
            }
        }
        let slide = self.manager.workspace_slide_mut();
        slide.step(now);
        self.publish_workspace_progress();
    }

    /// Tell the shell where a workspace swipe holds the strip, so the
    /// Activities dots follow it; only swipe phases queue anything.
    fn publish_workspace_progress(&mut self) {
        if let Some((position, duration_ms)) = self.manager.workspace_slide_mut().take_progress() {
            let scale = f64::from(tuna_shell_control::WORKSPACE_PROGRESS_SCALE);
            self.control
                .queue_message(tuna_shell_control::Message::WorkspaceProgress {
                    position: (position.max(0.0) * scale)
                        .round()
                        .min(f64::from(tuna_shell_control::MAX_WORKSPACE_PROGRESS))
                        as u32,
                    duration_us: (duration_ms.max(0.0) * 1000.0)
                        .round()
                        .min(f64::from(tuna_shell_control::MAX_WORKSPACE_PROGRESS_US))
                        as u32,
                });
        }
    }

    /// Activate workspace `ws` from the overview (a neighboring card, a
    /// thumbnail). GNOME's trailing empty workspace is not in the model
    /// yet: it sits right after the active (last) one, and stepping onto
    /// it creates it.
    fn overview_switch_workspace(&mut self, ws: u32) {
        if !self.manager.switch_to_workspace(&mut self.state, ws) {
            // From a thumbnail the active one need not be last.
            if let Some(&last) = self.manager.model().workspaces().last() {
                self.manager.switch_to_workspace(&mut self.state, last);
            }
            self.manager.switch_relative(&mut self.state, 1);
        }
    }

    /// [`overview_wheel_step`] for the state the runtime holds. Whether the
    /// scroll was consumed.
    fn overview_wheel_input(&mut self, input: &ManagerInput) -> bool {
        let gate = OverviewWheelGate {
            overview_open: self.control.overview_open(),
            app_grid: self.overview_app_grid,
            search: self.overview_search,
            secondary: self.swipe_over_secondary(self.manager.pointer_pos()),
        };
        end_scroll_gestures(
            &mut self.overview_wheel,
            &mut self.overview_pan_wheel,
            input,
        );
        if let Some((sideways, source, stop, time)) = sideways_scroll(input) {
            if !overview_scroll_allowed(&self.manager, &mut self.state, gate) {
                return false;
            }
            let steps = self.overview_pan_wheel.feed(sideways, source, stop, time);
            if steps != 0 {
                self.pan_overview_row(steps);
            }
            return true;
        }
        overview_wheel_step(
            &mut self.overview_wheel,
            &mut self.manager,
            &mut self.state,
            gate,
            input,
        )
    }

    /// Pans the active card's row of previews `steps` columns, and selects
    /// the preview that comes to its middle.
    fn pan_overview_row(&mut self, steps: i32) {
        let Some(row) = self.overview_base().row else {
            return;
        };
        let workspace = self.manager.model().active_workspace();
        self.overview_motion
            .select_in_row(workspace, row.step(steps));
    }

    /// Whether a key waits for the search entry of an overview that opens
    /// ([`crate::typed_ahead`]).
    fn types_ahead(&mut self, input: &ManagerInput) -> bool {
        let ManagerInput::Key {
            keycode,
            pressed,
            time,
        } = *input
        else {
            return false;
        };
        self.deliver_typed_ahead();
        let chord = self.state.seat.get_keyboard().is_some_and(|keyboard| {
            let held = keyboard.modifier_state();
            held.ctrl || held.alt || held.logo
        });
        self.typed_ahead.take((keycode, pressed, time), chord)
    }

    /// Hand over what was typed while the overview opened once its surface
    /// has the keyboard.
    fn deliver_typed_ahead(&mut self) {
        let open = self.control.overview_open() && !self.is_locked();
        let ready = open
            && self
                .state
                .overview_keyboard_surface()
                .is_some_and(|surface| self.state.keyboard_focus_root() == Some(surface));
        for (keycode, pressed, time) in self.typed_ahead.follow(open, ready, Instant::now()) {
            let key = ManagerInput::Key {
                keycode,
                pressed,
                time,
            };
            self.manager.on_input(&mut self.state, key);
        }
    }

    /// Follow whether a client's drag runs, and what it brings about: an
    /// overview showing when it ends closes onto the workspace it began
    /// on (#1189, overview.js `_onDragEnd`).
    fn client_dnd_sync(&mut self) {
        let active = !self.is_locked() && self.state.client_dnd_overview_active();
        let actions = self.dnd_overview.sync(
            active,
            self.manager.model().active_workspace(),
            self.control.overview_open(),
        );
        self.apply_dnd_actions(actions);
    }

    /// What a client's drag is over: the Activities control, overview
    /// previews, or a scroll-mode window under the drag.
    fn client_dnd_hover(&self) -> crate::dnd_overview::Hover {
        let pos = self.manager.client_dnd_pos(&self.state);
        let activities = self.state.overview_activities_at(&self.triggers, pos);
        let overview_open = self.control.overview_open();
        let covered = self.overview_search
            || crate::layer::topmost_layer_at(&self.state, pos.x as i32, pos.y as i32).is_some()
            || self.manager.popup_at(&self.state, pos).is_some();
        crate::dnd_overview::client_dnd_hover(
            activities,
            overview_open,
            covered,
            self.manager.session_mode() == crate::windows::SessionMode::Scroll,
            || crate::dnd_overview::Hover::in_overview(&self.overview_layout(), pos, activities),
            || self.manager.window_at(pos),
        )
    }

    fn is_active_dnd_motion(&self, input: &ManagerInput) -> bool {
        if let Some((drag_slot, _)) = self.state.client_dnd_touch() {
            matches!(
                input,
                ManagerInput::TouchMotion { slot, .. }
                    if smithay::backend::input::TouchSlot::from(Some(*slot)) == drag_slot
            )
        } else {
            matches!(input, ManagerInput::Motion { .. })
        }
    }

    /// The drag moved (after `input` reached the window manager).
    fn client_dnd_motion(&mut self) {
        if !self.dnd_overview.active() {
            return;
        }
        let hover = self.client_dnd_hover();
        let actions = self.dnd_overview.motion_with_overview(
            hover,
            self.manager.model().active_workspace(),
            Instant::now(),
            self.control.overview_open(),
        );
        self.apply_dnd_actions(actions);
    }

    /// One tick of a client's drag through the overview: notice it, run
    /// its due timers.
    fn client_dnd_tick(&mut self) {
        self.client_dnd_sync();
        let scrolls = !self.is_locked()
            && self.state.client_dnd_overview_active()
            && !self.control.overview_open();
        self.manager.set_client_dnd_edge(&self.state, scrolls);
        if !self.dnd_overview.active() {
            return;
        }
        let actions = self.dnd_overview.poll(
            self.client_dnd_hover(),
            self.control.overview_open(),
            Instant::now(),
        );
        self.apply_dnd_actions(actions);
    }

    fn apply_dnd_actions(&mut self, actions: Vec<crate::dnd_overview::DndAction>) {
        use crate::dnd_overview::DndAction;
        for action in actions {
            match action {
                DndAction::OpenOverview => {
                    // The Activities control is not under a fullscreen
                    // window, as the corner is not.
                    if !self
                        .manager
                        .fullscreen_at(self.manager.client_dnd_pos(&self.state))
                    {
                        self.control.set_overview(true);
                    }
                }
                DndAction::SwitchWorkspace(ws) => self.overview_switch_workspace(ws),
                DndAction::ActivateWindow(id) => {
                    // Main.activateWindow: the window's own workspace,
                    // the window raised and focused, the overview away.
                    let workspace = self.manager.model().window(id).map(|w| w.workspace);
                    if let Some(workspace) = workspace {
                        if workspace != self.manager.model().active_workspace() {
                            self.manager.switch_to_workspace(&mut self.state, workspace);
                        }
                        self.manager.focus(&mut self.state, Some(id));
                    }
                    self.control.set_overview(false);
                }
                DndAction::CloseOverview | DndAction::ToggleClose => {
                    self.control.set_overview(false)
                }
            }
        }
    }

    /// A press while the overview is open that no shell surface took:
    /// focus the preview's window, switch to a neighbor card's
    /// workspace, or close the overview (GNOME shape). Returns whether
    /// the press was consumed.
    fn overview_press(&mut self) -> bool {
        let pos = self.manager.pointer_pos();
        if crate::layer::topmost_layer_at(&self.state, pos.x as i32, pos.y as i32).is_some()
            || self.manager.popup_at(&self.state, pos).is_some()
        {
            return false;
        }
        // Search hides the cards: a press beside the results dismisses.
        if self.overview_search {
            self.control.set_overview(false);
            return true;
        }
        match crate::overview::hit(&self.overview_layout(), pos) {
            crate::overview::OverviewHit::Window(id) => {
                // A click (focus) or a drag (move to a workspace): the
                // release decides.
                self.overview_drag = Some((id, pos, false));
            }
            crate::overview::OverviewHit::Workspace(ws) => self.overview_switch_workspace(ws),
            crate::overview::OverviewHit::Dismiss => self.control.set_overview(false),
        }
        true
    }

    /// The button came up after a press on a preview: a click focuses
    /// the window and closes the overview; a drag dropped on a
    /// thumbnail or a neighboring card moves the window to that
    /// workspace (GNOME), anywhere else puts it back.
    fn overview_release(&mut self) {
        let Some((id, _, dragging)) = self.overview_drag.take() else {
            return;
        };
        if !dragging {
            self.manager.focus(&mut self.state, Some(id));
            self.control.set_overview(false);
            return;
        }
        let pos = self.manager.pointer_pos();
        let layout = self.overview_layout();
        let motion = self.input_settings.motion;
        if let Some(at) = crate::overview::insertion_target(&layout, pos) {
            self.overview_motion.drag_released();
            self.manager
                .insert_workspace_and_move(&mut self.state, id, at);
            return;
        }
        // GNOME's drag ends: nowhere glides home, an accepted drop that
        // changes nothing fades back in place.
        let Some(target) = crate::overview::drop_target(&layout, pos) else {
            self.overview_motion.drag_snap_back(motion);
            return;
        };
        let here = self.manager.model().window(id).map(|w| w.workspace);
        if here != Some(target) {
            self.overview_motion.drag_released();
            self.manager.move_to_workspace(&mut self.state, id, target);
        } else {
            self.overview_motion.drag_revert(id, motion);
        }
    }

    /// Feed explicitly opted-in nested proofs through the real gesture handler.
    /// Each atomically replaced JSON file is consumed once; ordinary sessions
    /// never read it because state instrumentation is also required.
    fn proof_swipe_input(&mut self) {
        if self.state_publisher.is_none() {
            return;
        }
        let Some(path) = std::env::var_os("TUNA_PROOF_SWIPE_INPUT")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
        else {
            return;
        };
        let Ok(body) = crate::runtime_signal::read(&path) else {
            return;
        };
        if body == self.proof_swipe_last {
            return;
        }
        self.proof_swipe_last = body.clone();
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) else {
            return;
        };
        self.proof_swipe_sequence = value["sequence"].as_u64();
        // Proofs may stamp phases to shape the release velocity.
        let time = value["time"]
            .as_u64()
            .map_or(self.state.input_time_ms(), |t| t as u32);
        let mut touch_frame = false;
        let touch_slot = || value["slot"].as_u64().map_or(0, |s| s as u32);
        let touch_pos = || -> Point<f64, Logical> {
            (
                value["x"].as_f64().unwrap_or(0.0),
                value["y"].as_f64().unwrap_or(0.0),
            )
                .into()
        };
        let input = match value["phase"].as_str() {
            Some("begin") => ManagerInput::SwipeBegin {
                fingers: value["fingers"].as_u64().map_or(3, |f| f as u32),
                time,
            },
            Some("update") => {
                let delta: Point<f64, Logical> = (
                    value["dx"].as_f64().unwrap_or(0.0),
                    value["dy"].as_f64().unwrap_or(0.0),
                )
                    .into();
                ManagerInput::SwipeUpdate {
                    delta,
                    delta_unaccel: delta,
                    time,
                }
            }
            Some("end") => ManagerInput::SwipeEnd {
                cancelled: value["cancelled"].as_bool().unwrap_or(false),
                time,
            },
            // A two-finger touchpad scroll step (pixels), or with
            // `stop` libinput's terminating zero for the vertical axis.
            // `"source": "wheel"` makes it a mouse wheel in value120
            // (120 per notch), as libinput reports one.
            Some("scroll") => ManagerInput::Axis {
                horizontal: value["dx"].as_f64().unwrap_or(0.0),
                vertical: value["dy"].as_f64().unwrap_or(0.0),
                source: match value["source"].as_str() {
                    Some("wheel") => crate::windows::ScrollSource::Wheel,
                    Some("continuous") => crate::windows::ScrollSource::Continuous,
                    _ => crate::windows::ScrollSource::Finger,
                },
                inverted: value["inverted"].as_bool().unwrap_or(false),
                stop: crate::windows::AxisStop {
                    horizontal: false,
                    vertical: value["stop"].as_bool().unwrap_or(false),
                },
                time,
            },
            Some("touch-down") => {
                self.manager.set_touch_capability(&mut self.state, true);
                touch_frame = true;
                self.unzoom_touch(ManagerInput::TouchDown {
                    slot: touch_slot(),
                    pos: touch_pos(),
                    time,
                })
            }
            Some("touch-motion") => {
                touch_frame = true;
                self.unzoom_touch(ManagerInput::TouchMotion {
                    slot: touch_slot(),
                    pos: touch_pos(),
                    time,
                })
            }
            Some("touch-up") => {
                touch_frame = true;
                ManagerInput::TouchUp {
                    slot: touch_slot(),
                    time,
                }
            }
            Some("touch-cancel") => ManagerInput::TouchCancel { time },
            _ => return,
        };
        self.on_manager_input(input);
        if touch_frame {
            self.on_manager_input(ManagerInput::TouchFrame { time });
        }
    }

    /// Track a touchpad swipe as GNOME's swipe trackers do; returns
    /// whether `input` was one of the shell's swipe phases (and so
    /// consumed).
    fn shell_swipe_input(&mut self, input: &ManagerInput) -> bool {
        use crate::touchpad_swipe::Step;
        match *input {
            ManagerInput::SwipeBegin { fingers, .. } => {
                // A begin replaces whatever an unfinished swipe left.
                self.swipe_target = SwipeTarget::None;
                self.shell_swipe.begin(fingers)
            }
            ManagerInput::SwipeUpdate {
                delta_unaccel,
                time,
                ..
            } => {
                let natural = self.input_settings.touchpad_natural_scroll;
                let rtl = self.input_settings.right_to_left;
                match self
                    .shell_swipe
                    .update(delta_unaccel.x, delta_unaccel.y, natural, rtl)
                {
                    None => false,
                    Some(Step::Pending) => true,
                    Some(Step::Update {
                        orientation,
                        delta,
                        begin,
                    }) => {
                        if begin {
                            let source = SwipeSource::Touchpad {
                                fingers: self.shell_swipe.fingers(),
                            };
                            self.begin_swipe_target(source, orientation, time);
                        }
                        self.update_swipe_target(delta, time);
                        true
                    }
                }
            }
            ManagerInput::SwipeEnd { time, .. } => {
                if self.shell_swipe.end().is_none() {
                    return false;
                }
                // A libinput cancel lands as a release does
                // (swipeTracker.js:194-198).
                self.end_swipe_target(time, false);
                true
            }
            _ => false,
        }
    }

    /// Lose a held swipe without its release (the session locked).
    fn interrupt_shell_swipe(&mut self, time: u32) {
        if self.shell_swipe.end().is_some() {
            self.end_swipe_target(time, true);
        }
    }

    /// The swipe committed to `orientation`: start the tracker GNOME
    /// has on that axis now. Vertical is always the overview's
    /// (overview.js:226-233, normal and overview modes), across the
    /// desktop, the window picker and the app grid
    /// (overviewControls.js:757-775). Horizontal is the desktop's
    /// workspace strip, or the overview's workspaces while it is open or
    /// opening (workspaceAnimation.js:363-372); with workspaces only on
    /// the primary monitor, a horizontal swipe over another monitor moves
    /// nothing (workspaceAnimation.js:509-512, workspacesView.js:961-962).
    ///
    /// In scroll mode outside the overview a three-finger swipe follows
    /// niri 26.04 instead (`on_gesture_swipe_update`, #1648): horizontal
    /// moves the strip's view, vertical switches workspaces. Other swipes
    /// keep GNOME's trackers, so a four-finger vertical swipe opens the
    /// overview as niri's does. `org.tuna.shell.strip strip-swipe-fingers`
    /// gives the strip four-finger horizontal swipes instead, or none, and
    /// `workspace-swipe-fingers` does the same for the vertical swipes
    /// that switch workspaces (#2028); `touchpad-swipe 'gnome'` keeps
    /// GNOME's mapping in scroll mode too.
    ///
    /// In the overview's window picker, whose workspaces are a column in
    /// scroll mode, the vertical workspace swipe moves them (#2004); every
    /// other swipe there, and all of them over the app grid, are GNOME's.
    ///
    /// Fingers on a touchscreen follow the same mapping, by their number;
    /// where they are decides the monitor, not the pointer.
    fn begin_swipe_target(
        &mut self,
        source: SwipeSource,
        orientation: crate::touchpad_swipe::Orientation,
        time: u32,
    ) {
        use crate::touchpad_swipe::{Orientation, ScrollModeSwipe, TOUCHPAD_BASE_HEIGHT};
        use crate::workspace_slide::TOUCHPAD_BASE_WIDTH;
        let at = source.position(self.manager.pointer_pos());
        match self.scroll_mode_swipe(source.fingers(), orientation) {
            ScrollModeSwipe::Strip => {
                let begun = match source {
                    SwipeSource::Touchpad { .. } => self.manager.strip_swipe_begin(
                        &mut self.state,
                        time,
                        self.strip_swipe_tuning,
                    ),
                    // The touchpad's tuning would move the view off the
                    // fingers.
                    SwipeSource::Touch { .. } => self.manager.strip_touch_swipe_begin(
                        &mut self.state,
                        time,
                        crate::strip_swipe::SwipeTuning::default(),
                    ),
                };
                self.swipe_target = if begun {
                    SwipeTarget::Strip
                } else {
                    SwipeTarget::None
                };
                return;
            }
            ScrollModeSwipe::Workspaces => {
                self.swipe_target = if self.swipe_over_secondary(at) {
                    SwipeTarget::None
                } else if self.control.overview_open() {
                    self.overview_workspace_swipe_begin(time, TOUCHPAD_BASE_HEIGHT);
                    SwipeTarget::OverviewWorkspaces
                } else {
                    self.workspace_swipe_begin(orientation, time);
                    SwipeTarget::Workspaces
                };
                return;
            }
            ScrollModeSwipe::Ignored => {
                self.swipe_target = SwipeTarget::None;
                return;
            }
            ScrollModeSwipe::Gnome => {}
        }
        self.swipe_target = match orientation {
            Orientation::Vertical => {
                let app_grid = self.control.overview_open() && self.overview_app_grid;
                self.overview_motion.swipe_begin(time, app_grid);
                SwipeTarget::Overview { travel: 0.0 }
            }
            Orientation::Horizontal if self.swipe_over_secondary(at) => SwipeTarget::None,
            Orientation::Horizontal if self.control.overview_open() => {
                self.overview_workspace_swipe_begin(time, TOUCHPAD_BASE_WIDTH);
                SwipeTarget::OverviewWorkspaces
            }
            Orientation::Horizontal => {
                self.workspace_swipe_begin(orientation, time);
                SwipeTarget::Workspaces
            }
        };
    }

    /// The tracker moves by `delta` touchpad units (GNOME's sign).
    fn update_swipe_target(&mut self, delta: f64, time: u32) {
        match &mut self.swipe_target {
            SwipeTarget::None => {}
            SwipeTarget::Overview { travel } => {
                *travel += delta;
                let travel = *travel;
                self.overview_motion.swipe_update(
                    time,
                    travel,
                    crate::touchpad_swipe::TOUCHPAD_BASE_HEIGHT,
                );
                let state = self.overview_motion.controls_state(self.overview_app_grid);
                self.publish_overview_swipe(state, None);
            }
            SwipeTarget::Workspaces => self.workspace_swipe_update(-delta, time),
            SwipeTarget::OverviewWorkspaces => self.overview_motion.scroll_update(time, delta),
            SwipeTarget::Strip => {
                // The strip is laid out left to right whatever the text
                // direction: undo the tracker's right-to-left flip.
                let delta = if self.input_settings.right_to_left {
                    -delta
                } else {
                    delta
                };
                self.manager
                    .strip_swipe_update(&mut self.state, delta, time);
            }
        }
    }

    /// Whether a swipe of `fingers` follows niri's scroll-mode mapping
    /// now, and how, or GNOME's.
    fn scroll_mode_swipe(
        &self,
        fingers: u32,
        orientation: crate::touchpad_swipe::Orientation,
    ) -> crate::touchpad_swipe::ScrollModeSwipe {
        use crate::touchpad_swipe::{SwipeMapping, SwipePlace};
        let place = if !self.control.overview_open() {
            SwipePlace::Desktop
        } else if self.overview_app_grid || self.overview_search {
            SwipePlace::AppGrid
        } else {
            SwipePlace::WindowPicker
        };
        SwipeMapping {
            scroll_mode: self.manager.session_mode() == crate::windows::SessionMode::Scroll,
            niri: self.strip_swipe_niri,
            place,
            strip: self.strip_swipe_fingers,
            workspace: self.workspace_swipe_fingers,
        }
        .choose(orientation, fingers)
    }

    /// A swipe holds the open overview's workspaces, `distance` touchpad
    /// units apart. GNOME's dynamic workspaces end with an empty one,
    /// which a swipe can reach.
    fn overview_workspace_swipe_begin(&mut self, time: u32, distance: f64) {
        let model = self.manager.model();
        let workspaces = if model.fixed_workspace_count().is_none() {
            crate::overview::shown_workspaces(model.workspaces(), &self.manager.overview_windows())
        } else {
            model.workspaces().to_vec()
        };
        let active = model.active_workspace();
        self.overview_motion
            .scroll_begin(time, workspaces, active, distance);
    }

    /// The fingers lifted (`interrupted`: the swipe was lost): finish
    /// where GNOME's tracker lands, keeping the fingers' momentum.
    fn end_swipe_target(&mut self, time: u32, interrupted: bool) {
        match std::mem::replace(&mut self.swipe_target, SwipeTarget::None) {
            SwipeTarget::None => {}
            SwipeTarget::Overview { .. } => {
                if let Some((state, duration_ms)) = self.overview_motion.swipe_end(
                    time,
                    interrupted,
                    crate::touchpad_swipe::TOUCHPAD_BASE_HEIGHT,
                    self.input_settings.motion,
                ) {
                    // `gestureEnd` checks Show Apps for the app grid
                    // (overviewControls.js:781-786); the shell follows.
                    self.overview_app_grid = state >= crate::overview::CONTROLS_APP_GRID;
                    self.control
                        .set_overview(state >= crate::overview::CONTROLS_WINDOW_PICKER);
                    self.publish_overview_swipe(state, Some(duration_ms));
                }
            }
            SwipeTarget::Workspaces => self.workspace_swipe_end(time, interrupted),
            // niri finishes a lost view gesture as a release too.
            SwipeTarget::Strip => self.manager.strip_swipe_end(&mut self.state, time),
            SwipeTarget::OverviewWorkspaces => {
                let motion = self.input_settings.motion;
                let Some(target) = self.overview_motion.scroll_end(time, interrupted, motion)
                else {
                    return;
                };
                // The model switches now so focus never waits for the
                // ease; the drawn strip keeps easing. A step past the last
                // workspace creates GNOME's trailing empty one.
                let model = self.manager.model();
                let active = model.active_workspace();
                let strip = self
                    .overview_motion
                    .workspace_scroll()
                    .map(|(strip, _)| strip.to_vec())
                    .unwrap_or_default();
                let index = |workspace| strip.iter().position(|w| *w == workspace);
                if let (Some(from), Some(to)) = (index(active), index(target)) {
                    if from != to {
                        self.manager
                            .switch_relative(&mut self.state, to as i32 - from as i32);
                    }
                }
            }
        }
    }

    /// Tell the shell where a swipe holds GNOME's overview controls state
    /// (`settle_ms: None`) or settles it, so its app grid follows.
    fn publish_overview_swipe(&mut self, state: f64, settle_ms: Option<f64>) {
        let scale = f64::from(tuna_shell_control::OVERVIEW_STATE_SCALE);
        self.control
            .queue_message(tuna_shell_control::Message::OverviewSwipe {
                state: (state.clamp(0.0, crate::overview::CONTROLS_APP_GRID) * scale).round()
                    as u32,
                settle_us: settle_ms.map(|ms| {
                    (ms.max(0.0) * 1000.0)
                        .round()
                        .min(f64::from(tuna_shell_control::MAX_OVERVIEW_SETTLE_US))
                        as u32
                }),
            });
    }

    /// Whether `at`, where a swipe acts, is over a monitor other than the
    /// primary while workspaces are only on the primary.
    fn swipe_over_secondary(&self, at: Point<f64, Logical>) -> bool {
        if !self.input_settings.workspace_policy.only_on_primary {
            return false;
        }
        let outputs: Vec<_> = self
            .state
            .hot_corner_outputs()
            .into_iter()
            .map(|(rect, primary)| crate::workspace_policy::OutputBounds {
                x: rect.loc.x,
                y: rect.loc.y,
                width: rect.size.w,
                height: rect.size.h,
                primary,
            })
            .collect();
        crate::workspace_policy::on_secondary(
            (at.x.floor() as i32, at.y.floor() as i32, 1, 1),
            &outputs,
        )
    }

    /// A workspace swipe on the desktop holds the strip where it is
    /// drawn. The slide follows the fingers' axis, not the layout mode's.
    fn workspace_swipe_begin(
        &mut self,
        orientation: crate::touchpad_swipe::Orientation,
        time: u32,
    ) {
        use crate::{
            touchpad_swipe::Orientation,
            workspace_slide::{Axis, SlidePath},
        };
        let axis = match orientation {
            Orientation::Horizontal => Axis::Horizontal,
            Orientation::Vertical => Axis::Vertical,
        };
        let policy = self.input_settings.motion;
        let now = self.animation_clock.now();
        let size = self.state.primary_size();
        let path = SlidePath {
            output: (size.w, size.h),
            axis,
        };
        let settings = self.manager.mode_animation_settings();
        let model = self.manager.model();
        let active = model.active_workspace();
        let workspaces = model.workspaces().to_vec();
        let slide = self.manager.workspace_slide_mut();
        slide.set_switch_animation(settings.workspace_switch, settings.time);
        slide.begin_swipe(active, &workspaces, path, policy, time, now);
    }

    /// The strip follows the fingers' travel `dx` along its axis (negative
    /// towards the next workspace, natural scrolling applied).
    fn workspace_swipe_update(&mut self, dx: f64, time: u32) {
        self.manager.workspace_slide_mut().update_swipe(dx, time);
    }

    /// Released: the slide finishes on the fingers' velocity; the model
    /// switches now so focus and input never wait for it.
    fn workspace_swipe_end(&mut self, time: u32, cancelled: bool) {
        let now = self.animation_clock.now();
        let settings = self.manager.mode_animation_settings();
        let slide = self.manager.workspace_slide_mut();
        slide.set_switch_animation(settings.workspace_switch, settings.time);
        let target = slide.end_swipe(cancelled, time, now);
        if let Some(target) = target {
            // The strip's snap points include GNOME's trailing empty
            // workspace, so the target always exists (#596).
            if target != self.manager.model().active_workspace() {
                self.manager.switch_to_workspace(&mut self.state, target);
            }
        }
    }

    fn start_screenshot_flash(&mut self, window: bool) -> Option<Duration> {
        if self.is_locked() || !self.input_settings.motion.allows_fades() {
            return None;
        }
        let area = if window {
            self.manager
                .model()
                .focused()
                .and_then(|id| self.manager.geometry(id))
        } else {
            self.state.primary_output_name().and_then(|name| {
                self.state
                    .outputs
                    .iter()
                    .find(|output| output.name == name)
                    .map(|output| Rectangle::<i32, Logical>::new(output.loc.into(), output.size))
            })
        };
        area.and_then(|area| {
            self.start_flash_area([area.loc.x, area.loc.y, area.size.w, area.size.h])
        })
    }

    fn start_flash_area(&mut self, area: [i32; 4]) -> Option<Duration> {
        if self.is_locked() || !self.input_settings.motion.allows_fades() {
            return None;
        }
        let now = self.animation_clock.now();
        let flash_ms = crate::screenshot_flash::FLASH_MS;
        let duration =
            Duration::from_secs_f64(self.input_settings.motion.adjust_ms(flash_ms) / 1000.0);
        self.screenshot_flashes.trigger(area, now, duration);
        now.checked_add(duration)
    }

    /// Render the primary output's current scene offscreen and save it
    /// as a PNG (`requested` when absolute, else GNOME's default path).
    /// Never while locked: nothing behind the lock may leave the session.
    pub fn render_shot(
        &mut self,
        requested: &std::path::Path,
    ) -> Option<crate::screenshot::PngJob> {
        if self.is_locked() {
            return None;
        }
        let path =
            crate::screenshot::target_path(requested, &crate::screenshot::jiff_like::Stamp::now())?;
        let excluded = self.manager.capture_excluded();
        let (w, h, rgba) = self.render_pixels(
            None,
            smithay::backend::allocator::Fourcc::Abgr8888,
            false,
            Ghosts::Omitted,
            &excluded,
        )?;
        Some(crate::screenshot::PngJob {
            path,
            width: w as u32,
            height: h as u32,
            rgba,
        })
    }

    /// Save the focused window alone as a PNG (GNOME's
    /// `ScreenshotWindow`): its visible geometry, popups included,
    /// client shadows left out. Never while locked.
    pub fn render_window_shot(
        &mut self,
        requested: &std::path::Path,
    ) -> Option<crate::screenshot::PngJob> {
        if self.is_locked() {
            return None;
        }
        let id = self.manager.model().focused()?;
        if self.manager.capture_excluded().contains(&id) {
            return None;
        }
        let path =
            crate::screenshot::target_path(requested, &crate::screenshot::jiff_like::Stamp::now())?;
        let (w, h, rgba) = self.render_window_pixels(
            id,
            None,
            smithay::backend::allocator::Fourcc::Abgr8888,
            None,
        )?;
        Some(crate::screenshot::PngJob {
            path,
            width: w as u32,
            height: h as u32,
            rgba,
        })
    }

    /// GNOME's screenshot window selector (screenshot.js
    /// `UIWindowSelector.capture`): every window on the active workspace,
    /// minimized ones and those hidden from captures left out, each saved
    /// at full size into `directory` and given its slot in its monitor's
    /// selector ([`crate::screenshot::selector_slots`]).
    /// Never while locked.
    pub fn render_selector_windows(
        &mut self,
        directory: &std::path::Path,
    ) -> Vec<(crate::screenshot::WindowShot, crate::screenshot::PngJob)> {
        if self.is_locked() || crate::screenshot::private_directory(directory).is_err() {
            return Vec::new();
        }
        let model = self.manager.model();
        let active = model.active_workspace();
        let focused = model.focused();
        let mut hidden = self.manager.hidden_windows();
        hidden.extend(self.manager.capture_excluded());
        let mut windows: Vec<(u64, Rectangle<i32, Logical>)> = self
            .manager
            .overview_windows()
            .into_iter()
            .filter(|w| w.workspace == active && !hidden.contains(&w.id))
            .map(|w| (w.id, w.geometry))
            .collect();
        // GNOME sorts by stable sequence: creation order (Tuna Desktop ids rise).
        windows.sort_by_key(|(id, _)| *id);
        let names: Vec<String> = self.state.outputs.iter().map(|e| e.name.clone()).collect();
        let outputs: Vec<_> = self
            .state
            .outputs
            .iter()
            .map(|e| crate::workspace_policy::OutputBounds {
                x: e.loc.0,
                y: e.loc.1,
                width: e.size.w,
                height: e.size.h,
                primary: e.primary,
            })
            .collect();
        let slots = crate::screenshot::selector_slots_with_primary(&outputs, &windows, |id| {
            self.manager.on_strip(id)
        });
        let mut shots = Vec::new();
        for (output, id, rect) in slots {
            let title = self
                .manager
                .model()
                .window(id)
                .map(|w| w.title.clone())
                .unwrap_or_default();
            let Some((w, h, rgba)) = self.render_window_pixels(
                id,
                None,
                smithay::backend::allocator::Fourcc::Abgr8888,
                None,
            ) else {
                continue;
            };
            let path = directory.join(format!("window-{id}.png"));
            let job = crate::screenshot::PngJob {
                path: path.clone(),
                width: w as u32,
                height: h as u32,
                rgba,
            };
            let shot = crate::screenshot::WindowShot {
                id,
                title,
                focused: focused == Some(id),
                x: rect.loc.x,
                y: rect.loc.y,
                width: rect.size.w,
                height: rect.size.h,
                output: names[output].clone(),
                path,
            };
            shots.push((shot, job));
        }
        shots
    }

    /// GNOME's stage screenshot as the screenshot UI freezes it
    /// (screenshot.js `screenshot_stage_to_content`), one picture per
    /// output so the shell can lay one `UIMonitorBin` and screen
    /// selector over each: every output in layout order, rendered at its
    /// own scale and saved into `directory`, with its global logical
    /// rectangle and whether it is the primary. The output the pointer is
    /// on is also saved with the pointer drawn, for the UI's Show Pointer:
    /// the pointer as it was when the screen froze. Never while locked.
    pub fn render_outputs(
        &mut self,
        directory: &std::path::Path,
    ) -> Vec<(
        crate::screenshot::OutputShot,
        Vec<crate::screenshot::PngJob>,
    )> {
        if self.is_locked() || crate::screenshot::private_directory(directory).is_err() {
            return Vec::new();
        }
        let primary = self.state.primary_output_name();
        let entries: Vec<_> = self
            .state
            .outputs
            .iter()
            .map(|e| (e.name.clone(), e.loc, e.size))
            .collect();
        let excluded = self.manager.capture_excluded();
        let pointer_on = self
            .pointer_in_session_frames()
            .then(|| {
                let bounds: Vec<_> = entries
                    .iter()
                    .map(|(_, loc, size)| [loc.0, loc.1, size.w, size.h])
                    .collect();
                let at = self.manager.pointer_pos();
                crate::screenshot::pointer_output(&bounds, (at.x, at.y))
            })
            .flatten();
        let mut shots = Vec::new();
        for (index, (name, loc, size)) in entries.into_iter().enumerate() {
            let (connector, scale): (Option<String>, f64) = match &self.backend {
                // The nested window is the one output.
                Backend::Winit(_) if index > 0 => continue,
                Backend::Winit(_) => (None, self.scale),
                #[cfg(feature = "drm")]
                Backend::Drm(drm) => {
                    let Some(out) = drm.outputs.iter().find(|o| o.enabled && o.name == name) else {
                        continue;
                    };
                    (Some(name.clone()), out.scale)
                }
            };
            let mut picture = |with_pointer: bool, file: String| {
                let (w, h, rgba) = self.render_pixels(
                    connector.as_deref(),
                    smithay::backend::allocator::Fourcc::Abgr8888,
                    with_pointer,
                    Ghosts::Omitted,
                    &excluded,
                )?;
                Some(crate::screenshot::PngJob {
                    path: directory.join(file),
                    width: w as u32,
                    height: h as u32,
                    rgba,
                })
            };
            // The pointer apart, as GNOME's stage screenshot keeps it: the
            // UI's Show Pointer picks between the two.
            let Some(job) = picture(false, format!("output-{index}.png")) else {
                continue;
            };
            let pointer_job = (pointer_on == Some(index))
                .then(|| picture(true, format!("output-{index}-pointer.png")))
                .flatten();
            let path = job.path.clone();
            let pointer_path = pointer_job.as_ref().map(|job| job.path.clone());
            let shot = crate::screenshot::OutputShot {
                primary: primary.as_deref() == Some(name.as_str()),
                name,
                x: loc.0,
                y: loc.1,
                width: size.w,
                height: size.h,
                scale,
                path,
                pointer_path,
            };
            shots.push((shot, std::iter::once(job).chain(pointer_job).collect()));
        }
        shots
    }

    /// What the pointer looks like over the unlocked session.
    fn session_pointer(&self) -> crate::cursor::Pointer {
        if self.touch.hides_pointer() {
            return crate::cursor::Pointer::Hidden;
        }
        unlocked_pointer(
            &self.state,
            &self.manager,
            self.state.startup.pending(Instant::now()),
            self.input_aids.gesture_active(),
        )
    }

    /// Whether the screen shows the pointer now, unlocked: it is
    /// [on screen](Self::pointer_on_screen) and not hidden by a client.
    fn pointer_in_session_frames(&mut self) -> bool {
        self.pointer_on_screen()
            && !matches!(self.session_pointer(), crate::cursor::Pointer::Hidden)
    }

    /// Whether the unlocked screen has a pointer to show or hide: not
    /// while it is blanked or an InputCapture session holds the input, and
    /// not while a tablet tool's cursor stands in for it.
    fn pointer_on_screen(&mut self) -> bool {
        pointer_drawn(
            false,
            false,
            self.blank_alpha(),
            self.input_capture.is_capturing(),
        ) && !self.touch.hides_pointer()
            && self.state.tablet_cursor.is_none()
    }

    /// Physical size of window `id` at its output's scale, and the scale.
    fn window_pixel_size(&self, id: u64) -> Option<((i32, i32), f64)> {
        let geometry = self.manager.geometry(id)?;
        let scale = match &self.backend {
            Backend::Winit(_) => self.scale,
            #[cfg(feature = "drm")]
            Backend::Drm(_) => self
                .state
                .scale_for(self.manager.scale_rect(id, geometry))
                .fractional_scale(),
        };
        let px = |v: i32| ((f64::from(v) * scale).round() as i32).max(1);
        Some(((px(geometry.size.w), px(geometry.size.h)), scale))
    }

    /// Render one window offscreen with its visible geometry at (0, 0),
    /// into `size` physical pixels (default: the window's own), and read
    /// it back in `fourcc` byte order, with the pointer's hotspot drawn at
    /// `pointer` in the buffer when there is one (embedded screen casts
    /// only; screenshots pass none). Never while locked.
    fn render_window_pixels(
        &mut self,
        id: u64,
        size: Option<(i32, i32)>,
        fourcc: smithay::backend::allocator::Fourcc,
        pointer: Option<(i32, i32)>,
    ) -> Option<(i32, i32, Vec<u8>)> {
        use smithay::backend::renderer::{ExportMem, Offscreen};
        if self.is_locked() {
            return None;
        }
        let surface = self.manager.surface_of(id)?;
        let (natural, scale) = self.window_pixel_size(id)?;
        let (w, h) = size.unwrap_or(natural);
        let view = View {
            offset: (0, 0),
            scale,
        };
        let wellbeing = self.wellbeing_effects.sample(self.animation_clock.now());
        let pointer = pointer.map(|at| (self.session_pointer(), at));
        let now = self.animation_clock.now();
        let renderer = match &mut self.backend {
            Backend::Winit(backend) => backend.renderer(),
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => drm.renderer_mut(),
        };
        let pointer_sprite = pointer.map(|(what, (x, y))| {
            self.cursor.sprite_at(
                renderer,
                &what,
                (f64::from(x), f64::from(y)).into(),
                scale,
                now,
            )
        });
        let color_effect = crate::wellbeing_effects::FrameColor::new(renderer, wellbeing, None);
        let colors = crate::color_render::ColorFrame::for_capture(renderer, &mut self.state);
        // Surface-local origin such that the window geometry (inside any
        // client-side shadow) starts at the buffer's corner.
        let geo = crate::popup::window_geometry_loc(&surface);
        let origin: Point<i32, Logical> = (-geo.x, -geo.y).into();
        let mut elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = Vec::new();
        let mut tree =
            |renderer: &mut GlesRenderer,
             surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
             at: Point<i32, Logical>| {
                elements.extend(surface_tree_bottom_to_top(
                    renderer,
                    surface,
                    view.physical(f64::from(at.x), f64::from(at.y)),
                    view.scale,
                    1.0,
                ));
            };
        tree(renderer, &surface, origin);
        for popup in crate::popup::placed_popups(&surface, origin, true) {
            tree(renderer, &popup.surface, popup.origin);
        }
        let elements = Scene::flat(crate::layer::front_to_back(elements));
        let buffer_size = (w, h).into();
        let mut texture: smithay::backend::renderer::gles::GlesTexture =
            renderer.create_buffer(fourcc, buffer_size).ok()?;
        let size: smithay::utils::Size<i32, smithay::utils::Physical> = (w, h).into();
        let mut target = renderer.bind(&mut texture).ok()?;
        {
            let mut frame = renderer.render(&mut target, size, Transform::Normal).ok()?;
            draw_scene(
                &mut frame,
                Color32F::new(0.0, 0.0, 0.0, 0.0),
                &[],
                &elements,
                Target {
                    output: Rectangle::from_size(size),
                    damage: &[Rectangle::from_size(size)],
                    scale,
                    blank_alpha: 0.0,
                    tint: color_effect.as_ref(),
                    colors: &colors,
                    opaque: false,
                },
                &[],
                &[],
            )
            .ok()?;
            if let Some(sprite) = pointer_sprite.as_ref() {
                let full = [Rectangle::from_size(size)];
                crate::cursor::draw_sprite(&mut frame, sprite, scale, &full, None).ok()?;
            }
            let _ = frame.finish().ok()?;
        }
        let mapping = renderer
            .copy_framebuffer(&target, Rectangle::from_size(buffer_size), fourcc)
            .ok()?;
        let bytes = renderer.map_texture(&mapping).ok()?.to_vec();
        Some((w, h, bytes))
    }

    /// Logical union of the actual output layout, including gaps and negative
    /// origins. Static spanning/tile phase must share it across all outputs.
    fn background_desktop(&self) -> [i32; 4] {
        match &self.backend {
            Backend::Winit(backend) => {
                let size = backend.window_size();
                [
                    0,
                    0,
                    (f64::from(size.w) / self.scale).round() as i32,
                    (f64::from(size.h) / self.scale).round() as i32,
                ]
            }
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => {
                let mut left = i32::MAX;
                let mut top = i32::MAX;
                let mut right = i32::MIN;
                let mut bottom = i32::MIN;
                for out in drm.outputs.iter().filter(|o| o.enabled) {
                    let size = out.logical_size();
                    left = left.min(out.loc.0);
                    top = top.min(out.loc.1);
                    right = right.max(out.loc.0.saturating_add(size.0));
                    bottom = bottom.max(out.loc.1.saturating_add(size.1));
                }
                [
                    left,
                    top,
                    right.saturating_sub(left),
                    bottom.saturating_sub(top),
                ]
            }
        }
    }

    /// Resolve only currently rendered target windows. A destroyed/hidden
    /// explicit target does not redirect a frame flash to another window.
    fn bell_frame(&mut self) -> Option<BellFrame> {
        let now = Instant::now();
        self.state.protocols.bell.tick(now);
        if self.is_locked() {
            self.state.protocols.bell.clear_visual();
            return None;
        }
        let (alpha, surface) = self.state.protocols.bell.visual(now)?;
        let target = if let Some(surface) = surface {
            let (id, geo) =
                self.manager
                    .render_entries()
                    .into_iter()
                    .find_map(|(id, _, geo)| {
                        let geo = self
                            .manager
                            .mosaic_drawn_stash(id)
                            .map_or(geo, |(slot, _)| slot);
                        (self.manager.surface_of(id).as_ref() == Some(surface)).then_some((id, geo))
                    })?;
            // A window with nothing to flash drops the flash: a `None`
            // target would flash the whole screen.
            Some((id, self.manager.flash_rect(id, geo)?))
        } else {
            None
        };
        Some((alpha, target))
    }

    /// The desktop clear: GNOME's `primary-color` once the shell has
    /// published it, else a dark neutral.
    fn desktop_color(&self) -> Color32F {
        match self.wallpaper.color() {
            Some([r, g, b]) => Color32F::new(r, g, b, 1.0),
            None => Color32F::new(0.08, 0.09, 0.11, 1.0),
        }
    }

    /// Render one output's current scene (the primary, or `connector`)
    /// offscreen and read it back in `fourcc` byte order (Abgr8888 is
    /// RGBA in memory, Xrgb8888 is BGRx). Screenshots and SDR consumers
    /// always target BT.709/gamma 2.2, independently of monitor ICC/HDR.
    /// Abgr2101010 is the negotiated HDR monitor consumer's BT.2020/PQ.
    /// Never while locked. When the
    /// screen magnifier is on (#349), the frame goes through the same
    /// zoom passes as the display, so screenshots and casts show the
    /// zoom region as seen (without the pointer sprite).
    ///
    /// `with_pointer` draws the pointer image into the frame, as a
    /// screen cast asking for `cursor-mode` embedded gets it (mutter's
    /// `META_SCREEN_CAST_CURSOR_MODE_EMBEDDED`) and the screenshot UI's
    /// Show Pointer; other screenshots and the default hidden mode leave
    /// it out. The magnifier's own frame keeps
    /// its pointer handling.
    fn render_pixels(
        &mut self,
        connector: Option<&str>,
        fourcc: smithay::backend::allocator::Fourcc,
        with_pointer: bool,
        ghosts: Ghosts,
        excluded: &HashSet<u64>,
    ) -> Option<(i32, i32, Vec<u8>)> {
        use smithay::backend::renderer::{ExportMem, Offscreen};
        #[cfg(not(feature = "drm"))]
        let _ = connector;
        if self.is_locked() {
            return None;
        }
        self.sync_top_bar();
        let hdr_requested = fourcc == crate::screencast::CaptureFormat::Hdr10.fourcc();
        #[cfg(not(feature = "drm"))]
        if hdr_requested {
            return None;
        }
        let blank_alpha = self.blank_alpha();
        let overview = (self.overview_motion.progress() > 0.0).then(|| self.overview_layout());
        let overview_blur = self.overview_blur_frame(overview.is_some());
        let cards = overview
            .as_ref()
            .filter(|_| !self.overview_motion.search_covers());
        let tile = overview
            .is_none()
            .then(|| self.manager.tile_preview(&self.state))
            .flatten();
        let tile = self
            .animated_tile_preview(tile)
            .filter(|(id, _)| !excluded.contains(id));
        let drag_icon = !self.manager.drag_icon_excluded(&self.state, excluded);
        let accent = self.wallpaper.accent();
        let mut decor_global = cards
            .map(|layout| overview_decor(layout, accent))
            .unwrap_or_default();
        let slides = if overview.is_none() {
            self.manager.slide_pages()
        } else {
            Vec::new()
        };
        decor_global.push(slide_gap_decor(&slides));
        let background = if overview.is_some() {
            OVERVIEW_BACKGROUND
        } else {
            self.desktop_color()
        };
        let desktop = self.background_desktop();
        let bell = self.bell_frame();
        let wellbeing = self.wellbeing_effects.sample(self.animation_clock.now());
        let zoom_inputs = self.magnifier_inputs();
        let zoom_now = self.animation_clock.now();
        let pointer = with_pointer.then(|| (self.session_pointer(), self.manager.pointer_pos()));
        let (renderer, size, view, output_name) = match &mut self.backend {
            Backend::Winit(backend) => {
                let size = backend.window_size();
                let view = View {
                    offset: (0, 0),
                    scale: self.scale,
                };
                (backend.renderer(), size, view, "tuna-0".to_owned())
            }
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => {
                let crate::drm::DrmBackend {
                    renderer, outputs, ..
                } = &mut **drm;
                let out = match connector {
                    Some(name) => outputs.iter().find(|o| o.name == name)?,
                    None => outputs.first()?,
                };
                let view = View {
                    offset: out.loc,
                    scale: out.scale,
                };
                (
                    renderer
                        .as_mut()
                        .expect("DRM renderer is unavailable during GPU recovery"),
                    out.size,
                    view,
                    out.name.clone(),
                )
            }
        };
        let color_effect = crate::wellbeing_effects::FrameColor::new(renderer, wellbeing, None);
        #[cfg(feature = "drm")]
        let mut hdr_capture = if hdr_requested {
            Some(self.capture_hdr.get_mut(&output_name)?.1.as_mut()?)
        } else {
            None
        };
        #[cfg(feature = "drm")]
        let colors = match hdr_capture.as_ref() {
            Some(capture) => crate::color_render::ColorFrame::for_target(
                renderer,
                &mut self.state,
                capture.scene.blending.clone(),
            ),
            None => crate::color_render::ColorFrame::for_capture(renderer, &mut self.state),
        };
        #[cfg(not(feature = "drm"))]
        let colors = crate::color_render::ColorFrame::for_capture(renderer, &mut self.state);
        let buffer_size = (size.w, size.h).into();
        let mut texture: Option<smithay::backend::renderer::gles::GlesTexture> = if hdr_requested {
            None
        } else {
            Some(renderer.create_buffer(fourcc, buffer_size).ok()?)
        };
        let mut elements = scene_elements(
            renderer,
            &self.manager,
            &mut self.mipmaps,
            &self.menu_close,
            &self.state,
            view,
            true,
            overview.as_ref(),
            None,
            tile.as_ref()
                .and_then(|(id, _)| self.manager.surface_of(*id))
                .as_ref(),
            ghosts,
            excluded,
        );
        if let Some((_, rect)) = tile {
            elements.tile = tile_elements(rect, view, accent);
        }
        if overview.is_none() {
            elements.tile.extend(tab_indicator_elements(
                &self.manager,
                view,
                accent,
                excluded,
            ));
            elements.tile.extend(focus_ring_elements(
                &self.manager,
                &self.state,
                view,
                accent,
                excluded,
            ));
        }
        elements.top = switcher_elements(
            renderer,
            &mut self.mipmaps,
            &self.state,
            &self.manager,
            view,
            &self.switcher_thumbnails,
            excluded,
        );
        if drag_icon {
            elements.top.extend(
                dnd_icon_elements(
                    renderer,
                    &self.state,
                    view,
                    self.manager.client_dnd_pos(&self.state),
                )
                .into_iter()
                .map(crate::scaled_surface::ScaledSurface::flat),
            );
        }
        install_bell(&mut elements, view, bell, desktop);
        let decor = decor_for_output(&decor_global, view, size);
        let previews = preview_elements(
            renderer,
            &mut self.mipmaps,
            &self.manager,
            view,
            cards,
            excluded,
        );
        elements.blur_clones(&self.state, &previews, view.scale);
        let paper = backdrop(
            &mut self.wallpaper,
            renderer,
            background_geometry(size, view, desktop),
            view,
            overview.is_none(),
            &paper_offsets(&slides, view),
            cards,
            None,
            None,
            overview_blur,
        );
        elements.use_stills(
            &mut self.wallpaper,
            renderer,
            &self.state.protocols.background_effects,
            StillOutput {
                name: &output_name,
                size,
                scale: view.scale,
                paper: overview.is_none(),
            },
        );
        let full = Rectangle::from_size(size);
        self.zoom_targets.set_hdr(&output_name, hdr_requested);
        let zoom_plan = self.magnifier.plan_for(
            crate::magnifier::OutputFrame {
                name: &output_name,
                size: (size.w, size.h),
                scale: view.scale,
                offset: view.offset,
            },
            zoom_inputs,
            accent,
        );
        let zoom_program = zoom_plan
            .as_ref()
            .filter(|plan| !plan.effects.identity)
            .and_then(|_| crate::magnifier::effects_program(renderer));
        self.capture_magnified = zoom_plan.is_some();
        // The magnifier's passes (#349): captures and casts carry the
        // zoom region as shown, without the pointer sprite.
        let zoomed = match zoom_plan.as_ref() {
            Some(plan) => {
                let (scene, zoom, _) = zoom_passes(
                    renderer,
                    &mut self.zoom_targets,
                    &mut self.cursor,
                    &output_name,
                    plan,
                    &crate::cursor::Pointer::Hidden,
                    view.scale,
                    zoom_now,
                    &crate::cursor::CursorElements::default(),
                    None,
                    |frame, damage| {
                        draw_scene(
                            frame,
                            background,
                            &paper,
                            &elements,
                            Target {
                                output: full,
                                damage,
                                scale: view.scale,
                                blank_alpha,
                                tint: color_effect.as_ref(),
                                colors: &colors,
                                opaque: false,
                            },
                            &decor,
                            &previews,
                        )
                    },
                )
                .ok()?;
                Some((plan, scene, zoom))
            }
            None => None,
        };
        let pointer_sprite = pointer.as_ref().map(|(what, at)| {
            let hotspot = (
                (at.x - f64::from(view.offset.0)) * view.scale,
                (at.y - f64::from(view.offset.1)) * view.scale,
            );
            self.cursor
                .sprite_at(renderer, what, hotspot.into(), view.scale, zoom_now)
        });
        #[cfg(feature = "drm")]
        let scene_texture = match hdr_capture.as_mut() {
            Some(capture) => &mut capture.scene.texture,
            None => texture.as_mut()?,
        };
        #[cfg(not(feature = "drm"))]
        let scene_texture = texture.as_mut()?;
        let mut target = renderer.bind(scene_texture).ok()?;
        {
            let mut frame = renderer.render(&mut target, size, Transform::Normal).ok()?;
            if let Some((plan, scene, zoom)) = zoomed {
                crate::magnifier::present(
                    &mut frame,
                    &scene,
                    &zoom,
                    plan,
                    zoom_program.as_ref(),
                    None,
                    None,
                )
                .ok()?;
            } else {
                draw_scene(
                    &mut frame,
                    background,
                    &paper,
                    &elements,
                    Target {
                        output: full,
                        damage: &[full],
                        scale: view.scale,
                        blank_alpha,
                        // Captures stay untinted, like GNOME's (gamma
                        // applies past the framebuffer).
                        tint: color_effect.as_ref(),
                        colors: &colors,
                        opaque: false,
                    },
                    &decor,
                    &previews,
                )
                .ok()?;
                if let Some(sprite) = pointer_sprite.as_ref() {
                    crate::cursor::draw_sprite(&mut frame, sprite, view.scale, &[full], None)
                        .ok()?;
                }
            }
            let _ = frame.finish().ok()?;
        }
        #[cfg(feature = "drm")]
        if hdr_requested {
            // Encode after the full scene, effects and magnifier have
            // blended in FP16; never quantize through an SDR intermediate.
            drop(target);
            let capture = hdr_capture.as_mut()?;
            let mut encoded = renderer.bind(&mut capture.output).ok()?;
            {
                let mut frame = renderer
                    .render(&mut encoded, size, Transform::Normal)
                    .ok()?;
                capture.scene.present(&mut frame).ok()?;
                frame.finish().ok()?.wait().ok()?;
            }
            let mapping = renderer
                .copy_framebuffer(&encoded, Rectangle::from_size(buffer_size), fourcc)
                .ok()?;
            let bytes = renderer.map_texture(&mapping).ok()?.to_vec();
            return Some((size.w, size.h, bytes));
        }
        let mapping = renderer
            .copy_framebuffer(&target, Rectangle::from_size(buffer_size), fourcc)
            .ok()?;
        let bytes = renderer.map_texture(&mapping).ok()?.to_vec();
        Some((size.w, size.h, bytes))
    }

    /// The pointer for a `cursor-mode` metadata frame of `connector`'s
    /// output (the primary when `None`) cropped to `source`, taken just
    /// after [`render_pixels`](Self::render_pixels) rendered it. `None`
    /// while locked, while there is no pointer
    /// [on screen](Self::pointer_on_screen), while that frame was
    /// magnified (which carries no pointer) and outside the source. A
    /// pointer a client hid is reported, with a blank image.
    fn cursor_sample(
        &mut self,
        connector: Option<&str>,
        source: (i32, i32, i32, i32),
    ) -> Option<crate::screencast::CursorSample> {
        #[cfg(not(feature = "drm"))]
        let _ = connector;
        if self.is_locked() || self.capture_magnified || !self.pointer_on_screen() {
            return None;
        }
        let (offset, scale) = match &self.backend {
            Backend::Winit(_) => ((0, 0), self.scale),
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => {
                let out = match connector {
                    Some(name) => drm.outputs.iter().find(|o| o.name == name)?,
                    None => drm.outputs.first()?,
                };
                (out.loc, out.scale)
            }
        };
        let pointer = self.manager.pointer_pos();
        let position =
            crate::screencast::frame_position((pointer.x, pointer.y), offset, scale, source)?;
        self.cursor_sample_at(position, scale)
    }

    /// Where a `size` frame of window `id` has the pointer, and the
    /// window's scale. `None` while locked, while there is no pointer
    /// [on screen](Self::pointer_on_screen), while the magnifier is on (as
    /// for monitor casts) and while the pointer is not
    /// [in the stream](crate::windows::Manager::window_stream_pointer).
    fn window_pointer(&mut self, id: u64, size: (i32, i32)) -> Option<((i32, i32), f64)> {
        if self.is_locked() || self.magnifier.is_on() || !self.pointer_on_screen() {
            return None;
        }
        let (_, scale) = self.window_pixel_size(id)?;
        let excluded = self.manager.capture_excluded();
        let (placement, shadow) = self
            .manager
            .window_stream_pointer(&self.state, id, &excluded)?;
        let pointer = self.manager.pointer_pos();
        let position = crate::screencast::window_frame_position(
            (pointer.x, pointer.y),
            placement,
            (shadow.x, shadow.y),
            scale,
            size,
        )?;
        Some((position, scale))
    }

    /// The metadata for a pointer at `position` in a frame at `scale`.
    fn cursor_sample_at(
        &mut self,
        position: (i32, i32),
        scale: f64,
    ) -> Option<crate::screencast::CursorSample> {
        if matches!(self.session_pointer(), crate::cursor::Pointer::Hidden) {
            return Some(crate::screencast::CursorSample::hidden(position));
        }
        let (image, hotspot) = self.cursor_bitmap(scale)?;
        Some(crate::screencast::CursorSample {
            position,
            hotspot,
            image,
        })
    }

    /// The pointer image alone at `scale`, and its hotspot in it.
    fn cursor_bitmap(
        &mut self,
        scale: f64,
    ) -> Option<(crate::screencast::CursorImage, (i32, i32))> {
        use smithay::backend::renderer::element::Element;
        use smithay::backend::renderer::{ExportMem, Offscreen};
        let what = self.session_pointer();
        let now = self.animation_clock.now();
        let renderer = match &mut self.backend {
            Backend::Winit(backend) => backend.renderer(),
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => drm.renderer_mut(),
        };
        // Measured with the hotspot at the origin, then drawn with the
        // image's corner there.
        let probe = self
            .cursor
            .sprite_at(renderer, &what, (0.0, 0.0).into(), scale, now);
        let bounds = probe
            .images
            .iter()
            .map(|e| e.geometry(1.0.into()))
            .chain(probe.surface.iter().map(|e| e.geometry(scale.into())))
            .reduce(Rectangle::merge)
            .unwrap_or_default();
        let max = crate::screencast::MAX_CURSOR_SIDE as i32;
        let (w, h) = (bounds.size.w.clamp(0, max), bounds.size.h.clamp(0, max));
        let hotspot = (-bounds.loc.x, -bounds.loc.y);
        // A client's cursor surface with nothing on it shows nothing.
        if w == 0 || h == 0 {
            return Some((crate::screencast::CursorImage::blank(), (0, 0)));
        }
        let sprite = self.cursor.sprite_at(
            renderer,
            &what,
            (f64::from(hotspot.0), f64::from(hotspot.1)).into(),
            scale,
            now,
        );
        // Abgr8888 is RGBA in memory, SPA's bitmap format.
        let fourcc = smithay::backend::allocator::Fourcc::Abgr8888;
        let size: smithay::utils::Size<i32, smithay::utils::Physical> = (w, h).into();
        let mut texture: smithay::backend::renderer::gles::GlesTexture =
            renderer.create_buffer(fourcc, (w, h).into()).ok()?;
        let mut target = renderer.bind(&mut texture).ok()?;
        {
            let full = Rectangle::from_size(size);
            let mut frame = renderer.render(&mut target, size, Transform::Normal).ok()?;
            frame.clear([0.0, 0.0, 0.0, 0.0].into(), &[full]).ok()?;
            crate::cursor::draw_sprite(&mut frame, &sprite, scale, &[full], None).ok()?;
            let _ = frame.finish().ok()?;
        }
        let mapping = renderer
            .copy_framebuffer(&target, Rectangle::from_size((w, h).into()), fourcc)
            .ok()?;
        let image = crate::screencast::CursorImage {
            size: (w as u32, h as u32),
            rgba: renderer.map_texture(&mapping).ok()?.to_vec(),
        };
        Some((image, hotspot))
    }

    /// The screen magnifier's tracking points this frame (#349), in
    /// global logical pixels: the pointer; the caret from AT-SPI and
    /// from the text-input rectangle (its origin, as GNOME takes the
    /// caret extents' x and y); the focus from AT-SPI (the widget's
    /// center) and the focused window's center. While locked only the
    /// lock surface's own AT-SPI events count, so nothing behind the
    /// lock steers the view.
    fn magnifier_inputs(&mut self) -> crate::magnifier::TrackingInputs {
        let locked = self.is_locked();
        self.focus_caret.sync(
            self.magnifier.wants_focus_events(),
            self.magnifier.wants_caret_events(),
            &self.wake,
        );
        let origin = self.keyboard_focus_origin(locked);
        let take = |seen: &mut (u64, Option<(f64, f64)>),
                    event: Option<crate::focus_caret::Extents>,
                    center: bool| {
            let Some(event) = event else {
                *seen = (0, None);
                return;
            };
            if event.seq == seen.0 {
                return;
            }
            let point = origin.and_then(|((ox, oy), pid, lock)| {
                let ours = u32::try_from(pid).ok() == event.pid;
                (!lock || ours).then(|| {
                    let (x, y, w, h) = event.rect;
                    let (dx, dy) = if center {
                        (f64::from(w) / 2.0, f64::from(h) / 2.0)
                    } else {
                        (0.0, 0.0)
                    };
                    (ox + f64::from(x) + dx, oy + f64::from(y) + dy)
                })
            });
            *seen = (event.seq, point);
        };
        take(&mut self.atspi_points.focus, self.focus_caret.focus(), true);
        take(
            &mut self.atspi_points.caret,
            self.focus_caret.caret(),
            false,
        );
        let text_caret = if locked {
            None
        } else {
            self.state
                .ime_cursor_rect()
                .map(|rect| (f64::from(rect.loc.x), f64::from(rect.loc.y)))
        };
        let window = if locked {
            None
        } else {
            self.manager
                .model()
                .focused()
                .and_then(|id| self.manager.geometry(id))
                .map(|rect| {
                    (
                        f64::from(rect.loc.x) + f64::from(rect.size.w) / 2.0,
                        f64::from(rect.loc.y) + f64::from(rect.size.h) / 2.0,
                    )
                })
        };
        let pointer = self.manager.pointer_pos();
        crate::magnifier::TrackingInputs {
            pointer: (pointer.x, pointer.y),
            caret: [self.atspi_points.caret.1, text_caret],
            focus: [self.atspi_points.focus.1, window],
            cursor: self.cursor.sprite_logical().unwrap_or((0.0, 0.0)),
            now: self.animation_clock.now(),
            motion: self.input_settings.motion,
        }
    }

    /// The keyboard-focused surface's frame origin (what AT-SPI window
    /// coordinates are relative to: Mutter's client content rect is the
    /// frame rect), global logical, with its client's pid and whether
    /// it is the lock surface. Unlocked that is a toplevel window;
    /// locked, only the lock surface. Shell layers and popups map
    /// nothing.
    fn keyboard_focus_origin(&self, locked: bool) -> Option<((f64, f64), i32, bool)> {
        let surface = self.state.seat.get_keyboard()?.current_focus()?;
        let pid = smithay::reexports::wayland_server::Resource::client(&surface)
            .and_then(|client| client.get_credentials(&self.display.handle()).ok())
            .map(|credentials| credentials.pid)?;
        if locked {
            let loc = self
                .state
                .output_entries()
                .into_iter()
                .find_map(|(name, _, loc, _)| {
                    (self.state.lock_surface_for(&name).as_ref() == Some(&surface)).then_some(loc)
                })?;
            return Some(((f64::from(loc.0), f64::from(loc.1)), pid, true));
        }
        let frame = self
            .manager
            .render_entries()
            .into_iter()
            .find_map(|(id, _, geo)| {
                (self.manager.surface_of(id).as_ref() == Some(&surface)).then_some(geo)
            })?;
        Some(((f64::from(frame.loc.x), f64::from(frame.loc.y)), pid, false))
    }

    /// Mutter 51 only offers HDR formats for an actively HDR monitor.
    /// Qualify this renderer's exact capture/readback path independently
    /// before promising that encoding to a PipeWire consumer.
    fn hdr_capture_available(&mut self, target: &crate::mutter::CastTarget) -> bool {
        #[cfg(not(feature = "drm"))]
        {
            let _ = target;
            false
        }
        #[cfg(feature = "drm")]
        {
            let crate::mutter::CastTarget::Monitor(name) = target else {
                return false;
            };
            let Backend::Drm(drm) = &mut self.backend else {
                return false;
            };
            let Some(output) = drm.outputs.iter().find(|output| &output.name == name) else {
                return false;
            };
            if output.color_mode != crate::display_config::ColorMode::Bt2100 {
                return false;
            }
            let size = output.size;
            if let Some((qualified_size, buffer)) = self.capture_hdr.get(name) {
                if *qualified_size == size {
                    return buffer.is_some();
                }
            }
            let buffer = match crate::screencast::HdrCapture::new(drm.renderer_mut(), size) {
                Ok(buffer) => Some(buffer),
                Err(error) => {
                    eprintln!("tuna-compositor: HDR capture unavailable on {name}: {error}");
                    None
                }
            };
            let available = buffer.is_some();
            self.capture_hdr.insert(name.clone(), (size, buffer));
            available
        }
    }

    fn outputs_can_present(&self) -> bool {
        let scanout = match &self.backend {
            Backend::Winit(_) => true,
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => drm.scanout_ready(),
        };
        scanout && self.power_save.is_on()
    }

    fn scene_marks(
        &mut self,
        excluded: &std::collections::HashSet<u64>,
    ) -> crate::cast_gate::SceneMarks {
        let pointer = self.manager.pointer_pos();
        let mut excluded: Vec<u64> = excluded.iter().copied().collect();
        excluded.sort_unstable();
        let (theme, size) = self.cursor.style();
        let style = (theme.to_owned(), size);
        crate::cast_gate::SceneMarks {
            unpresentable: !self.outputs_can_present(),
            presented: self.stats.frames,
            commits: self.state.commit_count,
            excluded,
            pointer: Some(crate::cast_gate::PointerMark {
                at: (pointer.x.to_bits(), pointer.y.to_bits()),
                shown: self.session_pointer(),
                style,
            }),
            cursor_animating: self.cursor.animating(self.animation_clock.now()),
        }
    }

    /// Screen-cast work for this tick (#61): start and stop casts the
    /// D-Bus side asked for, and feed every streaming cast a frame.
    fn screencast_tick(&mut self) {
        use crate::mutter::CastTarget;
        use crate::screencast::CursorMode;
        if self.is_locked() {
            for grant in self.cast_grants.values() {
                grant.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            for cast in &self.casts {
                cast.close();
            }
            self.casts.clear();
            self.cast_grants.clear();
            #[cfg(feature = "drm")]
            self.capture_hdr.clear();
            return;
        }
        // Window casts follow their window's size.
        for index in 0..self.casts.len() {
            let target = self.casts[index].target.clone();
            let hdr_available = self.hdr_capture_available(&target);
            self.casts[index].set_hdr_available(hdr_available);
            if let CastTarget::Window(id) = self.casts[index].target {
                if let Some(((w, h), _)) = self.window_pixel_size(id) {
                    self.casts[index].resize(w, h);
                }
            }
        }
        let excluded = self.manager.capture_excluded();
        let marks = if self.casts.is_empty() {
            Default::default()
        } else {
            self.scene_marks(&excluded)
        };
        let guard = self.cast_outputs.lock().ok();
        let outputs = guard.as_deref().map_or(&[][..], Vec::as_slice);
        // A cast window that closed or a recorded monitor that left the
        // layout ends its session, as in Mutter.
        let manager = &self.manager;
        crate::screencast::end_gone(&mut self.casts, &self.cast_grants, outputs, |id| {
            manager.geometry(id).is_some()
        });
        // A kept monitor cast follows its monitor's mode (a scale switch
        // that keeps the logical rect), as Mutter's monitor source does.
        for cast in &mut self.casts {
            let size = match (&cast.target, &cast.monitor) {
                (CastTarget::Monitor(_), Some(recorded)) => {
                    crate::mutter::monitor_after_change(recorded, outputs)
                        .map(|o| (o.width, o.height))
                }
                _ => None,
            };
            if let Some((w, h)) = size {
                cast.resize(w, h);
            }
        }
        // An area cast with no output under it gets no frames
        // (meta-stream-source-area.c watches only the views over it).
        let wanted: Vec<(
            usize,
            CastTarget,
            crate::screencast::CaptureFrame,
            CursorMode,
            crate::cast_gate::SceneMarks,
        )> = self
            .casts
            .iter_mut()
            .enumerate()
            .filter_map(|(i, cast)| {
                let marks = marks.for_cast(cast.cursor_mode != CursorMode::Hidden);
                cast.wants_frame(&marks)
                    .map(|size| (i, cast.target.clone(), size, cast.cursor_mode, marks))
            })
            .collect();
        drop(guard);
        for (index, target, negotiated, cursor_mode, marks) in wanted {
            let embed = cursor_mode == CursorMode::Embedded;
            // The pointer for a metadata stream, taken with its frame.
            let metadata = cursor_mode == CursorMode::Metadata;
            let mut cursor = None;
            let size = negotiated.size;
            let fourcc = negotiated.format.fourcc();
            let frame = match &target {
                // Black rather than no frame, which would leave the window's
                // last picture up at the other end.
                CastTarget::Window(id) if excluded.contains(id) => {
                    let (w, h) = size;
                    Some((w, h, vec![0; w.max(0) as usize * h.max(0) as usize * 4]))
                }
                CastTarget::Window(id) => {
                    let pointer = (embed || metadata)
                        .then(|| self.window_pointer(*id, size))
                        .flatten();
                    let drawn = pointer.filter(|_| embed).map(|(at, _)| at);
                    let frame = self.render_window_pixels(*id, Some(size), fourcc, drawn);
                    if let Some((at, scale)) = pointer.filter(|_| metadata && frame.is_some()) {
                        cursor = self.cursor_sample_at(at, scale);
                    }
                    frame
                }
                CastTarget::Monitor(connector) => {
                    #[cfg(not(feature = "drm"))]
                    let _ = connector;
                    let output = match &self.backend {
                        Backend::Winit(_) => None,
                        #[cfg(feature = "drm")]
                        Backend::Drm(_) => Some(connector.as_str()),
                    };
                    let frame = self.render_pixels(output, fourcc, embed, Ghosts::Drawn, &excluded);
                    if let Some((w, h, _)) = frame.as_ref().filter(|_| metadata) {
                        cursor = self.cursor_sample(output, (0, 0, *w, *h));
                    }
                    frame
                }
                CastTarget::Area(logical) => {
                    // Like meta-stream-source-area.c on_monitors_changed,
                    // watch the current view over the fixed stage region,
                    // not the connector that was there at RecordArea.
                    let mapped = self
                        .cast_outputs
                        .lock()
                        .ok()
                        .and_then(|outputs| crate::mutter::area_on_output(&outputs, *logical));
                    let Some((snapshot, area)) = mapped else {
                        // No view covers it: keep the stream open and idle.
                        continue;
                    };
                    self.casts[index].resize(area.2, area.3);
                    let output = match &self.backend {
                        Backend::Winit(_) => None,
                        #[cfg(feature = "drm")]
                        Backend::Drm(_) => Some(snapshot.connector.as_str()),
                    };
                    #[cfg(not(feature = "drm"))]
                    let _ = snapshot;
                    let frame = self
                        .render_pixels(output, fourcc, embed, Ghosts::Drawn, &excluded)
                        .and_then(|(w, h, pixels)| {
                        let cropped = crate::screencast::crop(&pixels, (w, h), area);
                        if cropped.is_none() {
                            eprintln!(
                                "tuna-compositor: screen cast area {area:?} is not inside the {w}x{h} frame ({} bytes)",
                                pixels.len()
                            );
                        }
                        cropped.map(|cropped| (area.2, area.3, cropped))
                    });
                    if metadata && frame.is_some() {
                        cursor = self.cursor_sample(output, area);
                    }
                    frame
                }
            };
            let Some(cast) = self.casts.get_mut(index) else {
                continue;
            };
            let Some((w, h, bgrx)) = frame else {
                // Once per gap, so a cast of an output that cannot render
                // shows in the log without flooding it.
                if !cast.frameless {
                    cast.frameless = true;
                    if let CastTarget::Monitor(output) = &target {
                        eprintln!(
                            "tuna-compositor: screen cast {}: output {output} gave no frame",
                            cast.session_id
                        );
                    }
                }
                continue;
            };
            cast.frameless = false;
            cast.send_frame(w, h, &bgrx, cursor.as_ref(), &marks);
        }
        #[cfg(feature = "drm")]
        if self.casts.is_empty() {
            self.capture_hdr.clear();
        }
    }

    /// One D-Bus screen-cast request.
    fn stop_remote_input(&mut self, session_id: u64) {
        self.state.revoke_remote_clipboard(session_id);
        // A session's keymap ends with it.
        if self.manager.remote_keymap_session() == Some(session_id) {
            self.reset_input_aid_ownership();
            self.manager
                .release_remote_keymap(&mut self.state, Some(session_id));
            self.publish_modifiers();
        }
        let Some(held) = self.remote_held.remove(&session_id) else {
            return;
        };
        self.flush_motion();
        held.grant.store(true, std::sync::atomic::Ordering::SeqCst);
        let time = self.state.input_time_ms();
        // Cleanup must reach the seat even while the lock shield has no
        // surface or idle blank would consume a wake event. These are only
        // releases for presses delivered by this grant, never new input.
        for keycode in held.keys {
            self.manager.on_input(
                &mut self.state,
                ManagerInput::Key {
                    keycode,
                    pressed: false,
                    time,
                },
            );
        }
        for button in held.buttons {
            self.manager.on_input(
                &mut self.state,
                ManagerInput::Button {
                    button,
                    pressed: false,
                    time,
                },
            );
        }
        if !held.touches.is_empty() {
            for slot in held.touches {
                self.manager
                    .on_input(&mut self.state, ManagerInput::TouchUp { slot, time });
            }
            self.manager
                .on_input(&mut self.state, ManagerInput::TouchFrame { time });
        }
        if held.touchscreen && !self.has_touchscreen() {
            self.manager
                .retire_touch_capability(std::time::Instant::now());
        }
    }

    /// The seat's touch capability follows [`Self::has_touchscreen`].
    pub(super) fn sync_touch_seat(&mut self) {
        let present = self.has_touchscreen();
        self.manager.sync_touch_capability(&mut self.state, present);
    }

    /// A physical touchscreen or a remote grant's virtual one. The nested
    /// backend lists no devices, so there only remote ones count and a
    /// physical touch adds the capability again.
    pub(super) fn has_touchscreen(&self) -> bool {
        if self.remote_held.values().any(|held| held.touchscreen) {
            return true;
        }
        #[cfg(feature = "drm")]
        if let Backend::Drm(drm) = &self.backend {
            return drm.touch_mode().has_touchscreen;
        }
        false
    }

    /// What `session_id` holds, from its first input or device on.
    fn remote_held(
        &mut self,
        session_id: u64,
        grant: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> &mut RemoteHeld {
        self.remote_held
            .entry(session_id)
            .or_insert_with(|| RemoteHeld {
                grant,
                keys: Default::default(),
                buttons: Default::default(),
                keysyms: Default::default(),
                touches: Default::default(),
                touchscreen: false,
            })
    }

    fn remote_touchscreen(
        &mut self,
        session_id: u64,
        grant: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        if self.is_locked() || grant.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        self.remote_held(session_id, grant).touchscreen = true;
        self.manager.set_touch_capability(&mut self.state, true);
    }

    fn remote_input(
        &mut self,
        session_id: u64,
        grant: std::sync::Arc<std::sync::atomic::AtomicBool>,
        input: crate::mutter::RemoteInput,
    ) {
        if self.is_locked() || grant.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let time = self.state.input_time_ms();
        use crate::mutter::RemoteInput;
        if let RemoteInput::Keysym { keysym, pressed } = input {
            self.remote_keysym(session_id, grant, keysym, pressed);
            return;
        }
        if matches!(input, RemoteInput::TouchDown { .. }) {
            // `NotifyTouchDown` makes mutter's virtual touchscreen too.
            self.remote_touchscreen(session_id, grant.clone());
        }
        let held = self.remote_held(session_id, grant);
        let input = match input {
            RemoteInput::Key { evdev, pressed } => {
                // ManagerInput uses evdev; WindowManager adds the XKB offset
                // when delivering to the seat, exactly as for local input.
                let keycode = evdev;
                if (pressed && !held.keys.insert(keycode))
                    || (!pressed && !held.keys.remove(&keycode))
                {
                    return;
                }
                ManagerInput::Key {
                    keycode,
                    pressed,
                    time,
                }
            }
            RemoteInput::Keysym { .. } => return,
            RemoteInput::Button { button, pressed } => {
                if (pressed && !held.buttons.insert(button))
                    || (!pressed && !held.buttons.remove(&button))
                {
                    return;
                }
                ManagerInput::Button {
                    button,
                    pressed,
                    time,
                }
            }
            RemoteInput::Relative { dx, dy } => {
                let pos = self.manager.pointer_pos();
                let target = (pos.x + dx, pos.y + dy);
                let clamped = self
                    .cast_outputs
                    .lock()
                    .ok()
                    .and_then(|outputs| {
                        outputs
                            .iter()
                            .map(|out| {
                                let x = target.0.clamp(
                                    f64::from(out.x),
                                    f64::from(out.x) + f64::from(out.width) / out.scale - 1.0,
                                );
                                let y = target.1.clamp(
                                    f64::from(out.y),
                                    f64::from(out.y) + f64::from(out.height) / out.scale - 1.0,
                                );
                                (x, y, (target.0 - x).powi(2) + (target.1 - y).powi(2))
                            })
                            .min_by(|a, b| a.2.total_cmp(&b.2))
                            .map(|(x, y, _)| (x, y))
                    })
                    .unwrap_or((pos.x, pos.y));
                ManagerInput::Motion {
                    pos: clamped.into(),
                    time,
                }
            }
            RemoteInput::Absolute { x, y } => ManagerInput::Motion {
                pos: (x, y).into(),
                time,
            },
            RemoteInput::Axis { dx, dy, wheel } => ManagerInput::Axis {
                horizontal: dx,
                vertical: dy,
                source: if wheel {
                    crate::windows::ScrollSource::Wheel
                } else {
                    crate::windows::ScrollSource::Finger
                },
                inverted: false,
                stop: crate::windows::AxisStop::NONE,
                time,
            },
            RemoteInput::TouchDown { slot, x, y } => {
                let slot = remote_touch_slot(session_id, slot);
                if !held.touches.insert(slot) {
                    return;
                }
                ManagerInput::TouchDown {
                    slot,
                    pos: (x, y).into(),
                    time,
                }
            }
            RemoteInput::TouchMotion { slot, x, y } => {
                let slot = remote_touch_slot(session_id, slot);
                if !held.touches.contains(&slot) {
                    return;
                }
                ManagerInput::TouchMotion {
                    slot,
                    pos: (x, y).into(),
                    time,
                }
            }
            RemoteInput::TouchUp { slot } => {
                let slot = remote_touch_slot(session_id, slot);
                if !held.touches.remove(&slot) {
                    return;
                }
                ManagerInput::TouchUp { slot, time }
            }
        };
        let touch = matches!(
            input,
            ManagerInput::TouchDown { .. }
                | ManagerInput::TouchMotion { .. }
                | ManagerInput::TouchUp { .. }
        );
        self.on_manager_input(input);
        if touch {
            self.on_manager_input(ManagerInput::TouchFrame { time });
        }
    }

    /// mutter's `notify_keyval` (meta-virtual-input-device-native.c):
    /// the keysym's first key in the effective layout, with Shift or
    /// AltGr pressed before it for its level and released after it. A
    /// keysym the layout lacks types nothing. Keys go through the grant's
    /// held set, so Stop and lock release them like keycode input.
    fn remote_keysym(
        &mut self,
        session_id: u64,
        grant: std::sync::Arc<std::sync::atomic::AtomicBool>,
        keysym: u32,
        pressed: bool,
    ) {
        use crate::mutter::RemoteInput;
        let key = |evdev, pressed| RemoteInput::Key { evdev, pressed };
        if !pressed {
            let Some((code, modifier)) = self
                .remote_held
                .get_mut(&session_id)
                .and_then(|held| held.keysyms.remove(&keysym))
            else {
                return;
            };
            self.remote_input(session_id, grant.clone(), key(code, false));
            if let Some(modifier) = modifier {
                self.remote_input(session_id, grant, key(modifier, false));
            }
            return;
        }
        let held = self.remote_held.get(&session_id);
        if held.is_some_and(|held| held.keysyms.contains_key(&keysym)) {
            return;
        }
        let Some((code, level)) = self.manager.keycode_for_keysym(&mut self.state, keysym) else {
            eprintln!(
                "tuna-compositor: remote: no keycode for keysym {keysym:#x} in the current layout"
            );
            return;
        };
        if crate::mutter::remote_desktop::valid_key(code).is_err() {
            return;
        }
        // A level modifier the grant already holds stays the grant's.
        let modifier = crate::osk::level_modifier(level)
            .and_then(|modifier| self.manager.keycode_for_keysym(&mut self.state, modifier))
            .map(|(modifier, _)| modifier)
            .filter(|modifier| {
                !self
                    .remote_held
                    .get(&session_id)
                    .is_some_and(|held| held.keys.contains(modifier))
            });
        if let Some(modifier) = modifier {
            self.remote_input(session_id, grant.clone(), key(modifier, true));
        }
        self.remote_input(session_id, grant, key(code, true));
        if let Some(held) = self.remote_held.get_mut(&session_id) {
            held.keysyms.insert(keysym, (code, modifier));
        }
    }

    fn on_clipboard_dbus_request(&mut self, request: crate::clipboard_dbus::Request) {
        use crate::clipboard_dbus::{Method, RpcError};
        let locked = self.is_locked();
        let enabled = self.state.clipboard_history.settings().enabled;
        let auth = self
            .clipboard_grants
            .authorize(request.app_id.as_deref(), locked, enabled);
        match request.method {
            Method::List {
                offset,
                limit,
                reply,
            } => {
                reply.send(auth.map(|()| self.state.clipboard_history.dbus_list(offset, limit)));
            }
            Method::Get {
                id,
                mime_type,
                reply,
            } => {
                reply.send(auth.and_then(|()| {
                    self.state
                        .clipboard_history
                        .dbus_get(id, &mime_type)
                        .map(|b| b.to_vec())
                        .ok_or(RpcError::NotFound)
                }));
            }
            Method::Select { id, reply } => {
                let res = auth.and_then(|()| {
                    if !self.state.clipboard_history.contains_public(id) {
                        return Err(RpcError::NotFound);
                    }
                    self.state.clipboard_history_action(
                        tuna_shell_control::ClipboardHistoryAction::Activate { id },
                    );
                    Ok(())
                });
                reply.send(res);
            }
            Method::Paste {
                id,
                shift_app_ids,
                reply,
            } => {
                let res = auth.and_then(|()| {
                    if !self.state.clipboard_history.contains_public(id) {
                        return Err(RpcError::NotFound);
                    }
                    self.state.clipboard_history_action(
                        tuna_shell_control::ClipboardHistoryAction::Activate { id },
                    );
                    let caller_app_id = request.app_id.unwrap_or_default();
                    self.start_clipboard_paste(caller_app_id, request.pid, shift_app_ids);
                    Ok(())
                });
                reply.send(res);
            }
            Method::Delete { id, reply } => {
                let res = auth.and_then(|()| {
                    if self.state.clipboard_history.dbus_delete(id) {
                        Ok(())
                    } else {
                        Err(RpcError::NotFound)
                    }
                });
                reply.send(res);
            }
            Method::Clear { reply } => {
                reply.send(auth.map(|()| self.state.clipboard_history.clear()));
            }
        }
        self.sync_clipboard_dbus();
    }

    /// A script's call on `org.tuna.Shell.Strip` (#2014). The tick that
    /// follows every loop dispatch publishes what an action changed, as it
    /// does for the control protocol's strip actions.
    fn on_strip_dbus_request(&mut self, method: crate::strip_dbus::Method) {
        use crate::strip_dbus::Method;
        let admitted = crate::strip_dbus::admit(self.strip_scripting, self.is_locked());
        match method {
            Method::Action { action, reply } => reply.send(admitted.map(|()| {
                let changed = self.manager.strip_action(&mut self.state, action);
                eprintln!("tuna-compositor: D-Bus strip action {action:?}: changed {changed}");
                changed
            })),
            Method::GetLayout { reply } => {
                reply.send(admitted.map(|()| self.manager.strip_layout_info(&self.state)));
            }
            Method::RunAction { schema, key, reply } => {
                reply.send(admitted.and_then(|()| self.run_named_action(&schema, &key)));
            }
        }
    }

    /// `RunAction`: the action `key` of `schema`, whoever runs it.
    fn run_named_action(
        &mut self,
        schema: &str,
        key: &str,
    ) -> Result<(), crate::strip_dbus::Refusal> {
        use crate::strip_dbus::{
            shell_action, Refusal, MOSAIC_ACTIONS_SCHEMA, SHELL_KEYBINDINGS_SCHEMA,
            STRIP_BINDINGS_SCHEMA, WM_ACTIONS_SCHEMA,
        };
        if let Some(action) = shell_action(schema, key) {
            // Only a shell can carry these out.
            let sent = self.control.send_feature_if_supported(&action);
            eprintln!("tuna-compositor: D-Bus action {schema} {key}: sent {sent:?}");
            return match sent {
                Ok(true) => Ok(()),
                _ => Err(Refusal::Unavailable),
            };
        }
        let ran = match schema {
            STRIP_BINDINGS_SCHEMA => self.manager.run_strip_binding(&mut self.state, key),
            MOSAIC_ACTIONS_SCHEMA => self.manager.run_mosaic_action(&mut self.state, key),
            WM_ACTIONS_SCHEMA => self
                .manager
                .run_layout_action(&mut self.state, key)
                .map(|()| true),
            SHELL_KEYBINDINGS_SCHEMA if key == "power-off-monitors" => {
                self.power_off_monitors();
                Some(true)
            }
            SHELL_KEYBINDINGS_SCHEMA => self.manager.run_shell_binding(&mut self.state, key),
            _ => None,
        }
        .ok_or(Refusal::UnknownAction)?;
        eprintln!("tuna-compositor: D-Bus action {schema} {key}: ran {ran}");
        ran.then_some(()).ok_or(Refusal::WrongLayout)
    }

    fn sync_clipboard_dbus(&mut self) {
        if let Some(generation) = self.state.clipboard_history.take_dbus_changed() {
            if let Some(handle) = &self.clipboard_dbus {
                handle.emit_changed(generation);
            }
        }
        if let Some(request) = self.clipboard_grants.take_consent_update() {
            self.control
                .queue_message(tuna_shell_control::Message::ClipboardConsent { request });
        }
    }

    fn focused_clipboard_paste_target(&self) -> Option<PasteTarget> {
        if self.is_locked() || self.control.overview_open() {
            return None;
        }
        let kb_focus = self.state.seat.get_keyboard()?.current_focus()?;
        let id = self.manager.model().focused()?;
        let surface = self.manager.surface_of(id)?;
        if surface != kb_focus {
            return None;
        }
        let app_id = self
            .manager
            .model()
            .window(id)
            .and_then(|w| w.app_id.clone());
        let sandboxed = self.state.authenticated_sandboxed_app_id(&surface);
        let pid = self.state.authenticated_client_pid(&surface);
        Some((id, app_id, sandboxed, pid))
    }

    fn start_clipboard_paste(
        &mut self,
        caller_app_id: String,
        caller_pid: Option<u32>,
        shift_app_ids: Vec<String>,
    ) {
        if let Some((id, app_id, sandboxed, pid)) = self.focused_clipboard_paste_target() {
            if !window_belongs_to_caller(
                &caller_app_id,
                caller_pid,
                app_id.as_deref(),
                sandboxed.as_deref(),
                pid,
            ) {
                let use_shift =
                    matches_shift_app(&shift_app_ids, app_id.as_deref(), sandboxed.as_deref());
                self.inject_clipboard_paste(use_shift);
                self.pending_clipboard_paste = None;
                return;
            }
            self.pending_clipboard_paste = Some(PendingClipboardPaste {
                caller_app_id,
                caller_pid,
                exclude_window: Some(id),
                shift_app_ids,
                deadline: Instant::now() + Duration::from_secs(2),
            });
            return;
        }
        self.pending_clipboard_paste = Some(PendingClipboardPaste {
            caller_app_id,
            caller_pid,
            exclude_window: None,
            shift_app_ids,
            deadline: Instant::now() + Duration::from_secs(2),
        });
    }

    fn advance_pending_clipboard_paste(&mut self) {
        if self.is_locked() {
            self.pending_clipboard_paste = None;
            return;
        }
        let Some(pending) = &self.pending_clipboard_paste else {
            return;
        };
        if Instant::now() >= pending.deadline {
            self.pending_clipboard_paste = None;
            return;
        }
        let Some((id, app_id, sandboxed, pid)) = self.focused_clipboard_paste_target() else {
            return;
        };
        if pending.exclude_window == Some(id)
            || window_belongs_to_caller(
                &pending.caller_app_id,
                pending.caller_pid,
                app_id.as_deref(),
                sandboxed.as_deref(),
                pid,
            )
        {
            return;
        }
        let shift_app_ids = pending.shift_app_ids.clone();
        self.pending_clipboard_paste = None;
        let use_shift = matches_shift_app(&shift_app_ids, app_id.as_deref(), sandboxed.as_deref());
        self.inject_clipboard_paste(use_shift);
    }

    fn inject_clipboard_paste(&mut self, use_shift: bool) {
        use smithay::backend::input::KeyState;
        use smithay::input::keyboard::{xkb::keysyms, Keycode};
        use smithay::wayland::input_method::InputMethodKeyboardGrab;

        let Some(keyboard) = self.state.seat.get_keyboard() else {
            return;
        };
        let ctrl = self
            .manager
            .keycode_for_keysym(&mut self.state, keysyms::KEY_Control_L)
            .map(|(code, _)| code)
            .unwrap_or(crate::windows::CTRL_LEFT_KEYCODE);
        let shift = self
            .manager
            .keycode_for_keysym(&mut self.state, keysyms::KEY_Shift_L)
            .map(|(code, _)| code)
            .unwrap_or(crate::windows::SHIFT_LEFT_KEYCODE);
        let v_key = self
            .manager
            .keycode_for_keysym(&mut self.state, keysyms::KEY_v)
            .map(|(code, _)| code)
            .unwrap_or(47);

        let pressed = keyboard.pressed_keys();
        let ctrl_code = Keycode::from(ctrl + crate::windows::XKB_X11_OFFSET);
        let shift_code = Keycode::from(shift + crate::windows::XKB_X11_OFFSET);
        let v_code = Keycode::from(v_key + crate::windows::XKB_X11_OFFSET);
        let press_ctrl = !pressed.contains(&ctrl_code);
        let press_shift = use_shift && !pressed.contains(&shift_code);

        let ime_grab = keyboard
            .with_grab(|_, grab| grab.downcast_ref::<InputMethodKeyboardGrab>().is_some())
            .unwrap_or(false);
        let time = self.state.input_time_ms();

        let mut sequence: Vec<(Keycode, KeyState)> = Vec::with_capacity(6);
        if press_ctrl {
            sequence.push((ctrl_code, KeyState::Pressed));
        }
        if press_shift {
            sequence.push((shift_code, KeyState::Pressed));
        }
        sequence.push((v_code, KeyState::Pressed));
        sequence.push((v_code, KeyState::Released));
        if press_shift {
            sequence.push((shift_code, KeyState::Released));
        }
        if press_ctrl {
            sequence.push((ctrl_code, KeyState::Released));
        }

        for (code, key_state) in sequence {
            let ((), mods_changed) =
                keyboard.input_intercept(&mut self.state, code, key_state, |_, _, _| ());
            let serial = smithay::utils::SERIAL_COUNTER.next_serial();
            if ime_grab {
                keyboard.input_forward_to_focus(
                    &mut self.state,
                    code,
                    key_state,
                    serial,
                    time,
                    mods_changed,
                );
            } else {
                keyboard.input_forward(
                    &mut self.state,
                    code,
                    key_state,
                    serial,
                    time,
                    mods_changed,
                );
            }
        }
    }

    fn on_screencast_request(&mut self, request: crate::mutter::ToLoop) {
        match request {
            crate::mutter::ToLoop::RemoteInput {
                session_id,
                grant,
                pending,
                input,
            } => {
                pending.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                self.remote_input(session_id, grant, input);
            }
            crate::mutter::ToLoop::RemoteStop { session_id } => self.stop_remote_input(session_id),
            crate::mutter::ToLoop::RemoteTouchscreen { session_id, grant } => {
                self.remote_touchscreen(session_id, grant)
            }
            crate::mutter::ToLoop::InputCaptureWarp { x, y } => self.input_capture_warp(x, y),
            crate::mutter::ToLoop::RemoteClipboard(request) => {
                let locked = self.is_locked();
                self.state.remote_clipboard_request(request, locked);
            }
            crate::mutter::ToLoop::SetRemoteKeymap {
                session_id,
                grant,
                change,
                reply,
            } => {
                let result = if self.is_locked() || grant.load(std::sync::atomic::Ordering::SeqCst)
                {
                    Err(crate::mutter::remote_keymap::KeymapError::Denied)
                } else {
                    // Release delayed input under the OLD map.
                    self.reset_input_aid_ownership();
                    self.manager
                        .change_remote_keymap(&mut self.state, session_id, change)
                };
                // `CurrentKeymap` is current when the call returns.
                self.publish_modifiers();
                let _ = reply.send(result);
            }
            crate::mutter::ToLoop::RemoteKeymap { reply } => {
                self.publish_keymap();
                self.publish_modifiers();
                let _ = reply.send((self.remote_keymap.clone(), self.remote_modifiers.clone()));
            }
            crate::mutter::ToLoop::StartCast {
                session_id,
                stream_id,
                grant,
                target,
                cursor_mode,
                monitor,
                signal,
            } => {
                if self.is_locked() || grant.load(std::sync::atomic::Ordering::SeqCst) {
                    grant.store(true, std::sync::atomic::Ordering::SeqCst);
                    signal.session_closed(session_id);
                    return;
                }
                self.cast_grants.insert(session_id, grant);
                if self.pipewire.is_none() {
                    self.pipewire = crate::screencast::PipeWire::new(&self.loop_handle);
                    if self.pipewire.is_none() {
                        eprintln!("tuna-compositor: screen cast: PipeWire is not running");
                        signal.session_closed(session_id);
                        return;
                    }
                }
                let size = match &target {
                    // A monitor that changed since RecordMonitor already
                    // stopped its stream in Mutter (`on_monitors_changed`).
                    crate::mutter::CastTarget::Monitor(connector) => {
                        self.cast_outputs.lock().ok().and_then(|outputs| {
                            match &monitor {
                                Some(recorded) => {
                                    crate::mutter::monitor_after_change(recorded, &outputs)
                                }
                                None => outputs.iter().find(|o| &o.connector == connector),
                            }
                            .map(|o| (o.width, o.height))
                        })
                    }
                    crate::mutter::CastTarget::Window(id) => {
                        self.window_pixel_size(*id).map(|(size, _)| size)
                    }
                    crate::mutter::CastTarget::Area(logical) => self
                        .cast_outputs
                        .lock()
                        .ok()
                        .and_then(|outputs| crate::mutter::area_on_output(&outputs, *logical))
                        .map(|(_, (_, _, w, h))| (w, h)),
                };
                let Some(size) = size else {
                    if let Some(grant) = self.cast_grants.get(&session_id) {
                        grant.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    signal.session_closed(session_id);
                    return;
                };
                let offer = crate::screencast::StreamOffer {
                    size,
                    hdr_available: self.hdr_capture_available(&target),
                    cursor_mode,
                };
                let Some(pw) = self.pipewire.as_ref() else {
                    return;
                };
                match pw.start_cast(session_id, stream_id, target, monitor, offer, signal) {
                    Some(cast) => self.casts.push(cast),
                    None => eprintln!("tuna-compositor: screen cast: stream failed to start"),
                }
            }
            crate::mutter::ToLoop::StopCast { session_id } => {
                self.casts.retain(|cast| cast.session_id != session_id);
                self.cast_grants.remove(&session_id);
            }
            crate::mutter::ToLoop::StopStream {
                session_id,
                stream_id,
            } => {
                self.casts
                    .retain(|cast| cast.session_id != session_id || cast.stream_id != stream_id);
            }
            crate::mutter::ToLoop::SensorSample {
                present,
                orientation,
                claimed,
            } => self.on_sensor_sample(present, orientation, claimed),
            crate::mutter::ToLoop::ApplyMonitors {
                config,
                method,
                reply,
            } => self.on_apply_monitors(config, method, reply),
            crate::mutter::ToLoop::PowerSave { mode, reply } => {
                self.set_power_save_mode(mode);
                let _ = reply.send(());
            }
            // GNOME 51's remote access indicators follow these (#1162 F2).
            crate::mutter::ToLoop::RemoteAccess(handles) => self.control.set_remote_access(handles),
        }
    }

    /// Apply a DisplayConfig `PowerSaveMode` write (#355), as Mutter's
    /// monitor manager does: off stops scanout (and on hardware turns
    /// every CRTC off); on repaints every output in full, which modesets
    /// them back.
    fn set_power_save_mode(&mut self, mode: i32) {
        let transition = self.power_save.request(mode);
        self.apply_power_save(transition);
    }

    /// The `power-off-monitors` key (#2031): off until the next input.
    fn power_off_monitors(&mut self) {
        let transition = self.power_save.request_by_key();
        self.apply_power_save(transition);
    }

    /// The user's input ends a blank the key made. Nobody else would:
    /// gsd relights only what it blanked.
    fn power_save_input(&mut self, wakes: bool) {
        if self.power_save.wakes(wakes) {
            self.set_power_save_mode(crate::power_save::ON);
        }
    }

    fn apply_power_save(&mut self, transition: crate::power_save::Transition) {
        let mode = self.power_save.mode();
        self.power_save_share.publish(mode);
        match transition {
            crate::power_save::Transition::Unchanged => return,
            crate::power_save::Transition::PowerOff { disable_outputs } => {
                eprintln!("tuna-compositor: display power save mode {mode}");
                self.power_save_beat = None;
                #[cfg(feature = "drm")]
                {
                    let leased = self.leased_crtcs();
                    if let Backend::Drm(drm) = &mut self.backend {
                        drm.power_off(disable_outputs, &leased);
                    }
                }
                #[cfg(not(feature = "drm"))]
                let _ = disable_outputs;
            }
            crate::power_save::Transition::PowerOn => {
                eprintln!("tuna-compositor: display power save mode {mode}");
                #[cfg(feature = "drm")]
                if let Backend::Drm(drm) = &mut self.backend {
                    drm.power_on();
                }
                self.winit_tracker = None;
                self.winit_signature = None;
                self.power_save_throttled.clear();
            }
        }
        self.active_at = Instant::now();
    }

    /// Private shell feedback remains inside the currently mapped screenshot
    /// overlay. Recheck the lock and surface after draining the command queue.
    fn move_screenshot_pointer(&mut self, x: i32, y: i32) {
        if self.is_locked() || x < 0 || y < 0 {
            return;
        }
        self.flush_motion();
        let Some(surface) = crate::layer::exclusive_keyboard_layer(&self.state) else {
            return;
        };
        if !self.state.panel_surfaces().into_iter().any(|record| {
            record.surface == surface
                && record.namespace == tuna_shell_control::SCREENSHOT_NAMESPACE
        }) {
            return;
        }
        let Some((_, origin, _)) = crate::layer::layer_layout(&self.state)
            .into_iter()
            .find(|(s, _, _)| *s == surface)
        else {
            return;
        };
        let Some(size) = crate::layer::placed_size(&self.state, &surface) else {
            return;
        };
        if x >= size.w || y >= size.h {
            return;
        }
        let pos = (
            f64::from(origin.0) + f64::from(x),
            f64::from(origin.1) + f64::from(y),
        );
        let time = self.state.input_time_ms();
        self.manager
            .pointer_motion(&mut self.state, pos.into(), time);
        let applied = self.manager.pointer_pos();
        // Winit displays the host cursor; seat state alone leaves it behind.
        match &self.backend {
            Backend::Winit(backend) => {
                let size = backend.window_size();
                let logical = self.state.desktop_size();
                let physical = smithay::reexports::winit::dpi::PhysicalPosition::new(
                    applied.x * f64::from(size.w) / f64::from(logical.0.max(1)),
                    applied.y * f64::from(size.h) / f64::from(logical.1.max(1)),
                );
                if let Err(error) = backend.window().set_cursor_position(physical) {
                    eprintln!("tuna-compositor: screenshot cursor relocation: {error}");
                }
            }
            #[cfg(feature = "drm")]
            Backend::Drm(_) => {}
        }
    }

    /// Apply GNOME's input settings (#60): the seat's keymap and key
    /// repeat, libinput pointer devices (hardware), the hot corner.
    fn apply_input_settings(&mut self, mut settings: tuna_shell_control::InputSettings) {
        settings.motion = settings.motion.effective(self.inhibit_animations);
        // Tuna's colour-vision filter (#1643): drawn with the wellbeing
        // transforms, so screenshots and casts carry it as they do GNOME's
        // stage colour effects.
        self.wellbeing_effects.set_filter(settings.color_filter);
        self.state.protocols.bell.set_policy(settings.bell.clone());
        self.manager
            .apply_workspace_policy(&mut self.state, settings.workspace_policy);
        self.manager
            .set_window_placement(settings.center_new_windows, settings.right_to_left);
        self.manager.set_auto_maximize(settings.auto_maximize);
        // Release delayed/synthetic input under the OLD map. An unrelated
        // preference change must not reinstall the map or lose held state.
        if aids::keymap_changed(&self.input_settings, &settings) {
            self.reset_input_aid_ownership();
            self.manager
                .apply_keyboard_settings(&mut self.state, &settings);
            self.publish_keymap();
        } else {
            self.manager.apply_keyboard_repeat(&settings);
        }
        // mutter's overlay-key, resolved against the keymap now installed.
        let keymap = crate::windows::keymap_keysyms(&mut self.state);
        self.triggers.set_overlay_key(&settings.overlay_key, keymap);
        self.triggers.set_hot_corner(settings.hot_corners);
        self.triggers.set_right_to_left(settings.right_to_left);
        self.configure_input_aids(&settings.keyboard_aids, &settings.pointer_aids);
        self.cursor
            .set_theme(&settings.cursor_theme, settings.cursor_size);
        self.cursor.set_locate_pointer(settings.locate_pointer);
        self.cursor.shake.set_enabled(settings.shake_to_find);
        self.cursor.locate.set_key(&settings.locate_pointer_key);
        self.apply_motion(settings.motion);
        #[cfg(feature = "drm")]
        if let Backend::Drm(drm) = &mut self.backend {
            drm.apply_input_settings(&settings);
        }
        // Orientation lock (#345): tracking stops (the sensor thread
        // releases its claim, as mutter does); the rotation stays.
        self.set_orientation_lock(settings.orientation_lock);
        self.input_settings = settings;
    }

    /// Hand the effective motion policy to everything that animates.
    fn apply_motion(&mut self, motion: tuna_shell_control::motion::MotionPolicy) {
        self.wellbeing_effects.motion(motion);
        // Introspect's AnimationsEnabled is GNOME's enable-animations
        // (St): reduced motion keeps it true, as in GNOME 51.
        self.introspect
            .publish_animations_enabled(motion.animations_enabled());
        self.manager.set_motion_allowed(motion.allows_motion());
        self.transitions.set_policy(motion);
        self.wallpaper.set_policy(motion);
        if !motion.allows_motion() {
            self.overview_motion.snap(self.control.overview_open());
        }
        if let Some(saver) = &self.login_screen_saver {
            saver.set_motion(motion);
        }
    }

    /// Each output's current picture (`None`: the nested window), for
    /// the monitor-change fade. Empty while locked.
    fn screen_snapshots(&mut self) -> Vec<(Option<String>, i32, i32, Vec<u8>)> {
        use smithay::backend::allocator::Fourcc;
        let names: Vec<Option<String>> = match &self.backend {
            Backend::Winit(_) => vec![None],
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => drm
                .outputs
                .iter()
                .filter(|o| o.enabled)
                .map(|o| Some(o.name.clone()))
                .collect(),
        };
        names
            .into_iter()
            .filter_map(|name| {
                let (w, h, pixels) = self.render_pixels(
                    name.as_deref(),
                    Fourcc::Xrgb8888,
                    false,
                    Ghosts::Drawn,
                    &HashSet::new(),
                )?;
                Some((name, w, h, pixels))
            })
            .collect()
    }

    /// Keep the D-Bus side's monitor list current (cheap when unchanged).
    /// Preview geometry for the shell's preview chrome: GNOME's app
    /// icon, caption and close button (window picker only, not while
    /// search or the app grid covers it).
    fn publish_overview_previews(&mut self) {
        // The resting geometry, so the chrome moves once per change
        // rather than every frame of a hover or layout tween.
        let dragged = self.overview_dragged();
        let pointer = self.manager.pointer_pos();
        publish_overview_previews_when_ready(
            &mut self.control,
            &self.overview_motion,
            self.overview_search,
            self.overview_app_grid,
            || {
                overview_base_for(
                    &self.state,
                    &self.manager,
                    &self.input_settings,
                    &self.overview_motion,
                    self.overview_app_grid,
                )
            },
            dragged,
            pointer,
        );
    }

    /// windowPreview.js `addDialog`: a dialog that attaches to a window
    /// after its preview's close button asked it to close is taken for a
    /// close confirmation ("save changes?"), so the overview activates that
    /// window (`_activate`, `Main.activateWindow`: its workspace, focus
    /// on its modal dialog) and leaves. The requests go with the overview.
    fn follow_overview_close_requests(&mut self) {
        if !self.control.overview_open() {
            self.overview_close_requests.clear();
            return;
        }
        if self.overview_close_requests.is_empty() {
            return;
        }
        let model = self.manager.model();
        let ids: Vec<u64> = model.windows().map(|w| w.id).collect();
        self.overview_close_requests
            .retain(|(id, _)| ids.contains(id));
        let confirming = ids.iter().find_map(|&dialog| {
            let parent = self.manager.attached_dialog_root(dialog)?;
            self.overview_close_requests
                .iter()
                .any(|(id, before)| *id == parent && !before.contains(&dialog))
                .then_some(parent)
        });
        let Some(parent) = confirming else {
            return;
        };
        self.overview_close_requests.clear();
        let workspace = self.manager.model().window(parent).map(|w| w.workspace);
        if let Some(workspace) = workspace {
            if workspace != self.manager.model().active_workspace() {
                self.manager.switch_to_workspace(&mut self.state, workspace);
            }
            self.manager.focus(&mut self.state, Some(parent));
        }
        self.control.set_overview(false);
    }

    /// Whether a window reaches the GTK top bar (`WindowNearPanel`), for
    /// the shell's opt-in blur: false while no GTK bar is placed.
    /// Hide the top bar on every output a fullscreen window covers, and
    /// show it there again over the overview, as GNOME Shell's panel
    /// tracks `in-fullscreen` but stays up in the overview (#1894). Scroll
    /// mode's Super+Ctrl+B hides it everywhere, the overview excepted too.
    fn sync_top_bar(&mut self) {
        let overview = self.control.overview_open() || self.overview_motion.progress() > 0.0;
        let outputs = if overview {
            Vec::new()
        } else {
            self.manager.fullscreen_outputs(&self.state.output_slices())
        };
        self.state.set_fullscreen_outputs(outputs);
        self.state
            .set_top_bar_hidden(!overview && self.manager.top_bar_hidden());
    }

    fn publish_panel_proximity(&mut self) {
        let near = crate::layer::layer_layout(&self.state)
            .into_iter()
            .find(|(surface, _, _)| self.state.is_gtk_panel(surface))
            .and_then(|(surface, (x, y), _)| {
                let size = crate::layer::placed_size(&self.state, &surface)?;
                Some(Rectangle::new((x, y).into(), size))
            })
            .is_some_and(|panel| self.manager.window_near_panel(panel));
        self.control.set_window_near_panel(near);
    }

    /// Where scroll mode's view is in the strip (`StripView`), for the top
    /// bar's position bar. The lock screen learns nothing about windows.
    fn publish_strip_view(&mut self) {
        let view = if self.is_locked() {
            None
        } else {
            self.manager.strip_view_position(&self.state)
        };
        self.control.set_strip_view(view);
    }

    /// What the user did in scroll mode since the last tick
    /// (`LayoutEvent`, and `LayoutWindowMoved` naming each window moved to
    /// another workspace), for its tour (#2015). What changes behind the lock
    /// screen is not reported, then or later.
    fn publish_layout_events(&mut self) {
        if self.is_locked() {
            self.layout_events.reset();
            return;
        }
        let events = self.layout_events.observe(self.manager.layout_snapshot());
        for event in events {
            if let Err(error) = self.control.send_feature(&event) {
                eprintln!("tuna-compositor: layout event not sent: {error}");
            }
        }
        for window in self.layout_events.take_moved() {
            let moved = LayoutWindowMoved { window };
            if let Err(error) = self.control.send_feature(&moved) {
                eprintln!("tuna-compositor: moved window not sent: {error}");
            }
        }
    }

    /// What the user did in Mosaic mode since the last tick
    /// (`MosaicEvent`), for its tour (#2015).
    fn publish_mosaic_events(&mut self) {
        let locked = self.is_locked();
        let snapshot = self.manager.mosaic_snapshot();
        for event in self.mosaic_events.observe(locked, snapshot) {
            if let Err(error) = self.control.send_feature(&event) {
                eprintln!("tuna-compositor: mosaic event not sent: {error}");
            }
        }
    }

    /// The size of an X11 window being resized, for gnome-shell's resize
    /// popup (`ResizePopup`); never while locked.
    fn publish_resize_popup(&mut self) {
        let popup = (!self.is_locked())
            .then(|| self.manager.resize_popup(&self.state))
            .flatten();
        self.control.set_resize_popup(popup);
    }

    /// The strip in small while Super is held in a strip navigation
    /// (`StripMinimap`); `None` when locked or in the overview.
    fn publish_strip_minimap(&mut self) {
        self.control
            .set_strip_minimap(self.manager.strip_minimap(&self.state));
    }

    /// Which windows reach each GTK dash surface (`DockOverlap`), for
    /// Dash to Dock's intellihide; and when what layer surfaces reserve
    /// on the primary output changed (a fixed dock), maximized and tiled
    /// windows refit to the new work area.
    fn publish_dock_overlap(&mut self) {
        let reserved = self.state.primary_reserved();
        if reserved != self.layer_reserved {
            self.layer_reserved = reserved;
            self.manager.reapply_derived_layouts(&mut self.state);
        }
        let placed = crate::layer::layer_layout(&self.state);
        for (surface, output) in self.state.gtk_dashes() {
            let Some(output) = output else { continue };
            let Some((_, (x, y), _)) = placed.iter().find(|(s, _, _)| *s == surface) else {
                continue;
            };
            let Some(size) = crate::layer::placed_size(&self.state, &surface) else {
                continue;
            };
            if size.w > 0 && size.h > 0 {
                self.dock_rects
                    .insert(output, Rectangle::new((*x, *y).into(), size));
            }
        }
        // Hidden docks' edge strips are pointer barriers (Dash to Dock's
        // pressure reveal): relative motion on DRM pushes past them, and
        // elsewhere reaching one is the push.
        let mut barriers = Vec::new();
        for (surface, output) in self.state.dock_edges() {
            let Some(output) = output else { continue };
            let Some((_, (x, y), _)) = placed.iter().find(|(s, _, _)| *s == surface) else {
                continue;
            };
            let Some(size) = crate::layer::placed_size(&self.state, &surface) else {
                continue;
            };
            let rect = Rectangle::new((*x, *y).into(), size);
            let screen = Rectangle::new(
                self.state.loc_for_output(Some(&output)).into(),
                self.state.size_for_output(Some(&output)),
            );
            if let Some(side) = crate::dock_pressure::side_of(rect, screen) {
                barriers.push(crate::dock_pressure::Barrier { output, rect, side });
            }
        }
        let threshold = self.dock_pressure_threshold;
        let revealed: Vec<String> = match &mut self.backend {
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => {
                drm.set_dock_barriers(barriers, threshold);
                drm.take_dock_pressure()
            }
            #[allow(unreachable_patterns)]
            _ => {
                self.dock_pressure.set(barriers, threshold);
                self.dock_pressure
                    .reached(self.manager.pointer_pos())
                    .into_iter()
                    .collect()
            }
        };
        for output in revealed {
            eprintln!("tuna-compositor: dock pressure on {output}");
            self.control.push_dock_pressure(output);
        }
        // An output that went away takes its dock with it.
        let outputs: Vec<String> = self
            .state
            .output_entries()
            .into_iter()
            .map(|e| e.0)
            .collect();
        self.dock_rects.retain(|output, _| outputs.contains(output));
        let mut docks = std::collections::BTreeMap::new();
        for (output, dock) in &self.dock_rects {
            let screen = Rectangle::new(
                self.state.loc_for_output(Some(output)).into(),
                self.state.size_for_output(Some(output)),
            );
            docks.insert(output.clone(), self.manager.dock_overlap(*dock, screen));
        }
        self.control.set_dock_overlap(docks);
    }

    /// The flagged windows' attention flags (`WindowAttention`), for
    /// gnome-shell's "“%s” is ready" notification.
    fn publish_window_attention(&mut self) {
        self.control.set_window_attention(self.manager.attention());
    }

    /// Keep the keymap live EIS connections read current (cheap when
    /// unchanged).
    fn publish_keymap(&mut self) {
        let keymap = self
            .state
            .seat
            .get_keyboard()
            .map(|keyboard| {
                keyboard.with_xkb_state(&mut self.state, |context| {
                    let xkb = context.xkb().lock().unwrap();
                    // SAFETY: stringify under the Xkb mutex; no keymap reference or clone escapes.
                    unsafe { xkb.keymap() }.get_as_string(1)
                })
            })
            .unwrap_or_default();
        if let Ok(mut current) = self.remote_keymap.lock() {
            if **current != *keymap {
                *current = keymap.into();
            }
        }
    }

    /// Keep the xkb state live EIS connections report current. Nothing
    /// typed at the lock screen reaches them.
    fn publish_modifiers(&mut self) {
        // A keymap changed by a remote session, or given back to the user,
        // also under the lock.
        if self.published_keymap != self.manager.keymap_generation() {
            self.published_keymap = self.manager.keymap_generation();
            self.publish_keymap();
            // mutter's overlay-key, resolved against the keymap installed.
            let keymap = crate::windows::keymap_keysyms(&mut self.state);
            self.triggers
                .set_overlay_key(&self.input_settings.overlay_key, keymap);
        }
        if let Ok(mut current) = self.remote_current.lock() {
            current.session = self.manager.remote_keymap_session();
        }
        if self.is_locked() {
            return;
        }
        let name = self.manager.active_layout_name(&mut self.state);
        if let Ok(mut current) = self.remote_current.lock() {
            current.name = name.unwrap_or_default();
        }
        let Some(keyboard) = self.state.seat.get_keyboard() else {
            return;
        };
        let latest = keyboard.modifier_state().serialized;
        if let Ok(mut current) = self.remote_modifiers.lock() {
            *current = latest;
        }
    }

    fn publish_cast_outputs(&mut self) {
        self.introspect
            .publish_screen_size(self.state.desktop_size());
        let snapshot: Vec<crate::mutter::OutputSnapshot> = self
            .state
            .output_entries()
            .into_iter()
            .filter_map(|(name, output, loc, primary)| {
                let mode = output.current_mode()?;
                Some(crate::mutter::OutputSnapshot {
                    connector: name,
                    make: output.physical_properties().make,
                    model: output.physical_properties().model,
                    width: mode.size.w,
                    height: mode.size.h,
                    refresh_mhz: mode.refresh,
                    x: loc.0,
                    y: loc.1,
                    scale: output.current_scale().fractional_scale(),
                    primary,
                    transform: crate::orientation::transform_from_smithay(
                        output.current_transform(),
                    ),
                })
            })
            .collect();
        if let Ok(mut current) = self.cast_outputs.lock() {
            if *current != snapshot {
                *current = snapshot;
            }
        }
        // Windows for Introspect (signals only on change).
        let model = self.manager.model();
        let active = model.active_workspace();
        let windows: Vec<crate::mutter::WindowSnapshot> = model
            .windows()
            .filter_map(|entry| {
                let geometry = self.manager.geometry(entry.id)?;
                let owner_id = self.manager.application_window(entry.id)?;
                let owner = model.window(owner_id)?;
                Some(crate::mutter::WindowSnapshot {
                    id: entry.id,
                    title: entry.title.clone(),
                    app_id: entry.app_id.clone(),
                    application_id: Some(crate::introspect::desktop_app_id(
                        owner_id,
                        owner.app_id.as_deref(),
                    )),
                    sandboxed_app_id: if self.manager.is_x11(entry.id) {
                        // The Wayland peer here is Xwayland, not the X11
                        // application: this one is the X server's answer.
                        self.manager.x11_sandboxed_app_id(entry.id)
                    } else {
                        self.manager
                            .surface_of(entry.id)
                            .and_then(|surface| self.state.authenticated_sandboxed_app_id(&surface))
                    },
                    width: geometry.size.w,
                    height: geometry.size.h,
                    focused: entry.focused,
                    hidden: entry.workspace != active,
                    x11: self.manager.is_x11(entry.id),
                    standalone: self.manager.is_standalone(entry.id),
                    introspect_eligible: self.manager.is_introspect_eligible(entry.id),
                })
            })
            .collect();
        // The same apps for the shell (`WindowSandboxes`).
        self.control.set_window_sandboxes(
            windows
                .iter()
                .filter_map(|window| Some((window.id, window.sandboxed_app_id.clone()?)))
                .collect(),
        );
        self.introspect.publish(windows);
    }

    /// How long the loop may sleep before the next [`tick`](Self::tick)
    /// (#503). Wayland clients, input, page flips, the control socket,
    /// signals, runtime files and worker threads wake it earlier through
    /// their event sources; this covers what only time moves, and
    /// coalesced motion falling due.
    fn next_wake(&self) -> NextWake {
        let wake = self.producer_wake().no_later_than(self.commit_timer_wake());
        match self
            .motion_wake()
            .into_iter()
            .chain(self.owed_full_tick_wake())
            .min()
        {
            Some(due) => NextWake {
                after: wake.after.min(due),
                idle: false,
                flips: false,
            },
            None => wake,
        }
    }

    /// Whether anything on screen moves or was just touched: the loop
    /// keeps the display rate and every tick draws. The recovery overlay
    /// is no motion: it is a still background (with the window list its
    /// keys walk), and it stays up for as long as the session is locked,
    /// where a display-rate loop would keep a blanked, shielded session
    /// waking 60 times a second (#1122). The tick that shows or hides it
    /// draws.
    fn in_motion(&self, now: Instant, clock: Duration) -> bool {
        self.first_motion_term(now, clock).is_some()
    }

    fn first_motion_term(&self, now: Instant, clock: Duration) -> Option<&'static str> {
        if now.saturating_duration_since(self.active_at) < ACTIVITY_LINGER {
            return Some("active_linger");
        }
        self.first_animation_term(clock)
    }

    fn first_animation_term(&self, clock: Duration) -> Option<&'static str> {
        macro_rules! first_true {
            ($($name:literal => $cond:expr),+ $(,)?) => {
                $(if $cond {
                    return Some($name);
                })+
            };
        }
        first_true! {
            "overview_motion" => self.overview_motion.animating(),
            "workspace_slide" => self.manager.workspace_slide().running(),
            "strip" => self.manager.strip_animating(),
            "mosaic" => self.manager.mosaic_animating(),
            "size_changes" => self.manager.size_changes().in_flight(),
            "osk_slide" => self.manager.osk_slide_running(),
            "window_lifecycle" => self.manager.window_lifecycle().running(),
            "modal_dim" => self.manager.modal_dim().running(),
            "cursor" => self.cursor.animating(clock),
            "magnifier" => self.magnifier.animating(clock),
            "wellbeing_effects" => self.wellbeing_effects.animating(clock),
            "screenshot_flashes" => self.screenshot_flashes.running(),
            "menu_close" => self.menu_close.running(),
            "transitions" => self.transitions.running(),
            "wallpaper_fade" => self.wallpaper.fade_stats().active,
            "screenshot_replies" => !self.screenshot_replies.is_empty(),
            "tile_animation" => self.tile_animation.as_ref().is_some_and(|(_, _, start)| {
                clock.saturating_sub(*start).as_secs_f64()
                    < 0.2 * self.input_settings.motion.slowdown()
            }),
            "bell" => self.state.protocols.bell.visual_active(),
            "shell_swipe" => self.shell_swipe.active(),
            "casts" => self.casts.iter().any(crate::screencast::Cast::overdue),
            // A running PAM worker publishes its terminal phase before
            // its wake; anything else is collected on the frame pace.
            "unlock_worker" => self
                .unlock_worker
                .as_ref()
                .is_some_and(|worker| worker.phase.load(std::sync::atomic::Ordering::Acquire) != 1),
        }
        None
    }

    fn report_tick_holds(&mut self, idle: bool, arrived: bool) {
        let held = !idle && !arrived;
        let hold_due = self
            .hold_report
            .due(Instant::now(), held, self.stats.frames);
        if !hold_due && !crate::grid_trace::enabled() {
            return;
        }
        let motion = self.first_motion_term(Instant::now(), self.animation_clock.now());
        let owed = self.control.first_owed(self.manager.model());
        let wake = self.producer_wake();
        if hold_due {
            eprintln!(
                "tuna-compositor: tick held at the frame budget with no frame presented: motion={motion:?} owed={owed:?} wake={wake:?}"
            );
        }
        crate::grid_trace::event(
            &self.state,
            "tick_holds",
            format_args!(
                "idle={idle} arrived={arrived} motion={motion:?} owed={owed:?} wake={wake:?}"
            ),
        );
    }

    /// The timed producers' earliest wake.
    fn producer_wake(&self) -> NextWake {
        let moving = NextWake {
            after: FRAME_BUDGET,
            idle: false,
            flips: false,
        };
        #[cfg(feature = "drm")]
        let native = matches!(self.backend, Backend::Drm(_));
        #[cfg(not(feature = "drm"))]
        let native = false;
        // The nested backend has no Wayland readiness source.
        if !(native || self.pace_as_hardware) || self.proof_polling {
            return moving;
        }
        let now = Instant::now();
        // The refresh-rate cap of a device that flips at once (#1542).
        #[cfg(feature = "drm")]
        let paced = match &self.backend {
            Backend::Drm(drm) => drm.paced_until(),
            _ => None,
        };
        #[cfg(not(feature = "drm"))]
        let paced: Option<Instant> = None;
        if self.in_motion(now, self.animation_clock.now()) {
            return NextWake {
                after: paced.map_or(FRAME_BUDGET, |due| {
                    FRAME_BUDGET.min(due.saturating_duration_since(now))
                }),
                ..moving
            };
        }
        // Timed producers are served no more often than the display
        // rate: a gate that is due but cannot act yet (the IME bridge
        // while locked, say) costs what the fixed loop did, never a spin.
        // The fallback lengthens while the loop stays idle, and ends
        // only where nothing else can wake it (no descriptor watch on the
        // runtime dir, a calloop timer). A slideshow's next step is a deadline below.
        let quiet = self.loop_timers == 0 && self.blank_watched;
        // The probe's long-idle hardware has backed all the way off.
        let streak = if self.pace_as_hardware {
            u32::MAX
        } else {
            self.idle_streak
        };
        let fallback = quiet_fallback(self.loop_timers, self.blank_watched, streak);
        let mut wake = fallback;
        // Whether any of them is due by the time the fallback wake fires.
        let mut timed = false;
        let mut due = |after: Duration| {
            timed |= after <= fallback;
            wake = wake.min(after.max(FRAME_BUDGET));
        };
        // An inhibited session neither blanks nor locks; its end is
        // handled by the tick that sees it.
        if !self.idle_inhibited {
            let idle = self.lock.idle_ms(self.lock_now_ms());
            if !self.is_locked() && self.lock.timeout_ms() != u64::MAX {
                due(Duration::from_millis(
                    self.lock.timeout_ms().saturating_sub(idle),
                ));
            }
            if self.blank.idle_ms > 0 && !self.lock.blank_suppressed() {
                if idle < self.blank.idle_ms {
                    due(Duration::from_millis(self.blank.idle_ms - idle));
                } else if idle < self.blank.idle_ms.saturating_add(self.blank.fade_ms) {
                    due(FRAME_BUDGET);
                }
            }
        }
        // The login screen's shield: its fades, curtain and beat.
        if let Some(at) = self
            .login_screen_saver
            .as_ref()
            .and_then(|saver| saver.next_deadline(now))
        {
            due(at.saturating_duration_since(now));
        }
        for deadline in [
            self.idle_monitor.next_deadline(),
            self.state.protocols.idle_notifier.next_deadline(),
            self.orca.next_deadline(),
            self.manager.workspace_lease_deadline(),
            // Mosaic's debounced moves between workspaces (#2177).
            self.manager.mosaic_deadline(),
            // Mutter's 3 s from hidden to suspended (#503).
            self.manager.suspend_deadline(),
            // A departed remote touchscreen's capability, after its grace.
            self.manager.touch_retire_deadline(),
            // The wallpaper is looked at again only as it is drawn: while
            // the display power-save mode is not on nothing is (#355), and
            // a past-due look-again would wake the loop every display frame
            // (#1122). Powering on repaints every output in full.
            self.wallpaper
                .maintenance_deadline()
                .filter(|_| self.power_save.is_on()),
            // Night Light (#339): exact preview expiry (or its past-due
            // restoring obligation) and the bounded settings re-read.
            self.night_light.next_deadline(),
            self.state.protocols.bell.player_deadline(),
            // GNOME focus policy: the bounded settings re-read, the
            // pointer-rest poll and auto-raise.
            self.wm_preferences.next_deadline(now),
            // Tablet and stylus settings: the bounded re-read.
            self.tablet_settings.next_deadline(now),
            self.manager.focus_deadline(),
            self.state.panel_leave_deadline(),
            // The oldest clipboard history entry's expiry (#1556).
            self.state.clipboard_history.next_deadline(),
            // A password an extension put on the clipboard goes again.
            self.state.clipboard_manager.secret_deadline(),
            // Pending D-Bus `Paste` waiting for focus to move (#1651).
            self.pending_clipboard_paste.as_ref().map(|p| p.deadline),
            // A client's drag resting on the Activities button or a
            // window preview (#1189).
            self.dnd_overview.deadline(),
            // Mutter's alive checks: a ping timing out, Wait, re-pings.
            self.manager.alive_deadline(),
            // A held primary press on the bare wallpaper: GNOME's long
            // press that opens the background menu.
            self.manager.background_menu_deadline(),
            // A finger resting on a window of the overview.
            self.touch.overview_deadline(),
            // Window sessions are written 3 s after a change (Mutter).
            self.state.window_sessions().save_deadline(),
            // The list of windows kept across logins.
            self.manager.window_memory_deadline(),
            // The lock conversation's shared idle/total deadline.
            self.auth.next_deadline(),
            // A pending launch's startup sequence timing out (#1193).
            self.state.startup.next_deadline(),
            // The held OSK delete key's next deletion (#1201).
            self.osk_delete_deadline(),
            // The held key's next repeat for wl_seat 10 clients.
            self.state
                .seat
                .get_keyboard()
                .and_then(|keyboard| keyboard.next_key_repeat()),
            // The shell's window activation tokens, before they expire.
            self.control.token_deadline(self.manager.model()),
            // A crashed extension broker's restart.
            self.extension_broker
                .as_ref()
                .and_then(ExtensionBroker::restart_at),
            // An owed frame held to the display rate (#1542).
            paced,
            self.casts
                .iter()
                .filter_map(crate::screencast::Cast::next_keepalive)
                .min(),
        ]
        .into_iter()
        .flatten()
        {
            due(deadline.saturating_duration_since(now));
        }
        #[cfg(feature = "xwayland")]
        {
            let system_now = crate::state::system_millis();
            if !self.x11_failed {
                if let Some(ms) = self.xwayland.next_delay_ms(system_now) {
                    due(Duration::from_millis(ms));
                }
            }
            // Only a server that did not answer is asked again on a timer.
            if let Some(retry) = self
                .x11_icon_reader
                .next_deadline()
                .filter(|_| self.state.xwm.is_some())
            {
                due(retry.saturating_duration_since(now));
            }
            // The frames client's restart gate and its offers of unframed
            // windows, and the end of a window's wait for its frame.
            let frame_deadline = self.manager.x11_frame_deadline();
            if let Some(ms) = self
                .x11_frames
                .next_wake_ms(system_now, frame_deadline.is_some())
            {
                due(Duration::from_millis(ms));
            }
            if let Some(deadline) = frame_deadline {
                due(deadline.saturating_duration_since(now));
            }
        }
        if let Some(ms) = self
            .ime
            .as_ref()
            .filter(|_| !self.is_locked())
            .and_then(|ime| ime.next_wake_ms(crate::state::system_millis()))
        {
            due(Duration::from_millis(ms));
        }
        if self.hidden_waiting {
            due(self.hidden_beat.map_or(Duration::ZERO, |last| {
                (last + crate::occlusion::HIDDEN_FRAME_INTERVAL).saturating_duration_since(now)
            }));
        }
        if self.timing_waiting {
            due(self.timing_beat.map_or(Duration::ZERO, |last| {
                (last + self.timing_beat_interval()).saturating_duration_since(now)
            }));
        }
        if self.power_save_waiting() {
            due(self.power_save_beat.map_or(Duration::ZERO, |last| {
                (last + crate::power_save::FRAME_INTERVAL).saturating_duration_since(now)
            }));
        }
        if let Some(ms) = self.shell_retry_ms {
            due(Duration::from_millis(ms));
        }
        // The input aids' timers: Slow Keys, the Shift-hold shortcut, Mouse
        // Keys motion, hover and secondary clicks.
        if let Some(after) = self.input_aids.next_due() {
            due(after);
        }
        // A command frame already buffered is applied on the next pass.
        let after = match self.control.next_poll(self.manager.model()) {
            Some(after) => {
                timed = true;
                wake.min(after)
            }
            None => wake,
        };
        // The idle wait watches descriptors only and an idle tick does not
        // draw: a pending calloop timer, shell files nobody reports (the
        // tick reads them instead) and a wallpaper that follows the clock
        // all keep the loop to its full ticks.
        NextWake {
            after,
            idle: !timed && quiet,
            // A timed producer falls due only when `after` ends: a page
            // flip before then changes nothing it serves.
            flips: quiet,
        }
    }

    /// Run `fire` once, `after` from now, on the loop's own timer. Timers
    /// are armed only here, where they are counted for `producer_wake`; the
    /// proof-only main-loop stall counts its own.
    fn arm_timer(
        &mut self,
        after: Duration,
        fire: impl FnOnce(&mut Runtime) + 'static,
    ) -> Result<(), String> {
        let mut fire = Some(fire);
        let armed = self.loop_handle.insert_source(
            calloop::timer::Timer::from_duration(after),
            move |_, _, rt: &mut Runtime| {
                rt.loop_timers = rt.loop_timers.saturating_sub(1);
                if let Some(fire) = fire.take() {
                    fire(rt);
                }
                calloop::timer::TimeoutAction::Drop
            },
        );
        match armed {
            Ok(_) => {
                self.loop_timers += 1;
                Ok(())
            }
            Err(error) => Err(error.to_string()),
        }
    }

    /// The tick after a dispatch: everything, the frame included.
    fn tick(&mut self) -> Result<bool, RuntimeError> {
        if self.input_only_since_recent_full_tick() {
            return self.input_tick();
        }
        self.run_tick(false)
    }

    fn input_only_since_recent_full_tick(&mut self) -> bool {
        let dispatch = DispatchKind {
            input: std::mem::take(&mut self.input_since_tick),
            input_alone: std::mem::take(&mut self.input_alone)
                && !std::mem::take(&mut self.host_event_since_tick)
                && self.loop_timers == 0,
        };
        let held = FullTickHolds {
            manual_clock: self.animation_clock.is_manual(),
            motion_due: self.motion_wake() == Some(Duration::ZERO),
            animating: self
                .first_animation_term(self.animation_clock.now())
                .is_some(),
            control_pending: self.control.first_owed(self.manager.model()).is_some(),
        };
        input_tick_suffices(dispatch, held, self.full_tick_at.map(|at| at.elapsed()))
    }

    /// Input faster than the frame rate: what it sent to clients goes out
    /// now, and the full tick it may have made due runs within a frame.
    fn input_tick(&mut self) -> Result<bool, RuntimeError> {
        if let Some(keyboard) = self.state.seat.get_keyboard() {
            keyboard.repeat_key_if_due(Instant::now());
        }
        let commits = self.state.commit_count;
        let requests = self
            .display
            .dispatch_clients(&mut self.state)
            .map_err(|e| RuntimeError::Dispatch(e.to_string()))?;
        if requests > 0 || self.state.commit_count != commits {
            return self.run_tick(false);
        }
        self.full_tick_owed = true;
        self.display
            .flush_clients()
            .map_err(|e| RuntimeError::Dispatch(e.to_string()))?;
        Ok(!self.exit)
    }

    fn owed_full_tick_wake(&self) -> Option<Duration> {
        let at = self.full_tick_at.filter(|_| self.full_tick_owed)?;
        Some(FRAME_BUDGET.saturating_sub(at.elapsed()))
    }

    /// The tick after a wait that no event source and no deadline ended
    /// (#503, see [`IDLE_WAKE`]). Nothing was received and nothing was
    /// due, so the scene is the last frame's: it is neither rebuilt nor
    /// drawn, and the wallpaper is not looked at. Only what reaches a
    /// socket between the end of that wait and this tick reading it, or
    /// what the tick's own polls set moving, is drawn at once.
    fn idle_tick(&mut self) -> Result<bool, RuntimeError> {
        self.run_tick(true)
    }

    /// The tick after page flips served alone ([`Runtime::dispatch_flips`],
    /// #503): what they presented is sent to the clients, and a full tick
    /// follows only when they changed something to draw. Nothing else was
    /// received, and whatever arrives meanwhile is still pending for the
    /// next wait, which ends at once.
    fn flip_tick(&mut self) -> Result<bool, RuntimeError> {
        if std::mem::take(&mut self.flip_changed) {
            return self.run_tick(false);
        }
        self.display
            .flush_clients()
            .map_err(|e| RuntimeError::Dispatch(e.to_string()))?;
        Ok(!self.exit)
    }

    /// Before a frame of something that moves: the shell's surfaces that
    /// were just asked for theirs get a moment ([`crate::shell_turn`]).
    fn let_shell_draw(&mut self) -> Result<usize, RuntimeError> {
        if self.animation_clock.is_manual()
            || !self.in_motion(Instant::now(), self.animation_clock.now())
        {
            return Ok(0);
        }
        let Some(output) = self.state.primary_output() else {
            return Ok(0);
        };
        let turn = crate::shell_turn::turn(crate::frame_timing::refresh_of(&output));
        let mut requests = 0;
        crate::grid_trace::event(&self.state, "shell_turn_begin", format_args!(""));
        while let Some(left) = self.state.shell_turn.left(Instant::now(), turn) {
            // Interrupted or failed: the frame is drawn as it is.
            if !matches!(
                crate::wake::ready_within(&self.display, Some(left)),
                Ok(true)
            ) {
                break;
            }
            requests += self
                .display
                .dispatch_clients(&mut self.state)
                .map_err(|e| RuntimeError::Dispatch(e.to_string()))?;
        }
        crate::grid_trace::event(
            &self.state,
            "shell_turn_end",
            format_args!("requests={requests}"),
        );
        Ok(requests)
    }

    fn run_tick(&mut self, idle: bool) -> Result<bool, RuntimeError> {
        self.full_tick_at = Some(Instant::now());
        self.full_tick_owed = false;
        self.input_since_tick = false;
        // A full tick draws what the page flips it follows changed.
        self.flip_changed = false;
        // The recovery overlay is no motion: the tick that shows or hides
        // it draws.
        let overlay_shown = self.overlay.visible;
        if self.blank_stale || !self.blank_watched {
            self.blank_stale = false;
            if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
                let path = std::path::PathBuf::from(dir).join(crate::wake::IDLE_BLANK_FILE);
                let text = crate::runtime_signal::read(&path).unwrap_or_default();
                self.blank = crate::lock::IdleBlank::parse(&text);
            }
        }
        // Motion folded since the last frame reaches the window manager
        // now, before client requests and this tick's frame.
        self.flush_motion_if_due();
        // The input sources ran before this tick: a release already read
        // stops the held key.
        if let Some(keyboard) = self.state.seat.get_keyboard() {
            keyboard.repeat_key_if_due(Instant::now());
        }
        let mut requests = self
            .display
            .dispatch_clients(&mut self.state)
            .map_err(|e| RuntimeError::Dispatch(e.to_string()))?;
        if !idle {
            requests += self.let_shell_draw()?;
        }
        let timers_released = self.release_due_timers();
        self.state.send_color_information();
        // Smithay has stored this dispatch's selections: copy a new one,
        // Clipboard history (#1556): nothing is recorded while locked.
        let locked = self.is_locked();
        self.state.clipboard_history.set_locked(locked);
        self.clipboard_grants.set_locked(locked);
        if locked {
            self.pending_clipboard_paste = None;
        }
        // or take over from an owner that went away (MetaClipboardManager).
        self.state.retain_clipboard();
        #[cfg(feature = "xwayland")]
        self.state.start_x11_transfers(&self.loop_handle);
        self.state.expire_secret(Instant::now(), locked);
        // Entries past their age go; the shell hears of any change.
        self.state.clipboard_history.expire(Instant::now());
        if let Some((current, items)) = self.state.clipboard_history.take_update() {
            self.control.set_clipboard_history(current, items);
        }
        for (id, text) in self.state.clipboard_history.take_reveals() {
            self.control.push_clipboard_reveal(id, text);
        }
        self.sync_clipboard_dbus();
        self.admit_security_contexts();
        crate::grid_trace::event(&self.state, "flush_begin", format_args!("site=pre_render"));
        let flushed = self.display.flush_clients();
        crate::grid_trace::event(
            &self.state,
            "flush_end",
            format_args!("site=pre_render ok={}", flushed.is_ok()),
        );
        flushed.map_err(|e| RuntimeError::Dispatch(e.to_string()))?;
        // Commits held for an explicit-sync acquire point wait on the loop.
        #[cfg(feature = "drm")]
        {
            let queued = self.state.take_acquire_waits();
            self.acquire_waits.watch(
                &self.loop_handle,
                queued,
                |runtime: &mut Runtime, id, surface| {
                    runtime.acquire_waits.signalled(id);
                    crate::explicit_sync::acquired(&mut runtime.state, surface);
                },
            );
        }
        self.manager.reconcile(&mut self.state);
        self.deliver_typed_ahead();
        // Not under an overview drag, whose drop targets are workspaces.
        if self.overview_drag.is_none()
            && self
                .manager
                .run_mosaic_timers(&mut self.state, Instant::now())
        {
            self.active_at = Instant::now();
        }
        crate::grid_trace::stage(&self.state, "reconciled");
        // mutter's startup_sequence_timeout: the busy cursor ends with
        // the last pending launch, and that frame is drawn.
        if self.state.startup.expire(Instant::now()) {
            self.active_at = Instant::now();
        }
        self.state.window_sessions_mut().save_if_due(Instant::now());
        self.manager.keep_windows(&self.state.outputs);
        self.focus_policy_tick();
        self.client_dnd_tick();
        self.alive_checks_tick();
        self.tablet_settings_tick();
        self.poll_input_aids();
        crate::grid_trace::stage(&self.state, "input_aids");
        #[cfg(feature = "xwayland")]
        // DISPLAY may be a reserved idle listener. An icon helper must not
        // connect and accidentally activate XWayland before a real client.
        if let Some(display) = self.x11_display.filter(|_| self.state.xwm.is_some()) {
            let windows = self.manager.x11_icon_identities();
            for (xid, id, raster) in self.x11_icon_reader.poll(display, windows.clone()) {
                if windows.contains(&(xid, id)) {
                    let icon =
                        raster.and_then(|r| self.state.window_icons.cache(format!("x11:{id}"), r));
                    self.manager.model_mut().set_icon(id, icon);
                }
            }
        }
        crate::grid_trace::stage(&self.state, "x11_icons");
        // A client's pointer warp moved the manager's pointer: the
        // drawn cursor follows (#89).
        // Not while coalesced motion is pending: the backend's pointer
        // is ahead of the manager's until the frame delivers it.
        // Lock, constraint and input-capture transitions can also occur
        // without a libinput event, so mirror them every tick (#1931).
        #[cfg(feature = "drm")]
        self.sync_drm_pointer();
        // Publish the output inventory every tick (multi-monitor): the
        // hub broadcasts on change only, so the steady state costs one
        // short comparison. The inventory is the compositor's tracking
        // handed over as-is — never a parallel database.
        self.control.set_outputs(self.state.output_infos());
        #[allow(unused_mut)]
        let mut native_outputs = Vec::new();
        #[cfg(feature = "drm")]
        if let Backend::Drm(drm) = &self.backend {
            native_outputs = drm.native_outputs();
        }
        self.control.set_native_outputs(native_outputs);
        let pointer = self.manager.pointer_pos();
        let output = self
            .state
            .outputs
            .iter()
            .find(|output| {
                pointer.x >= f64::from(output.loc.0)
                    && pointer.y >= f64::from(output.loc.1)
                    && pointer.x < f64::from(output.loc.0 + output.size.w)
                    && pointer.y < f64::from(output.loc.1 + output.size.h)
            })
            .map(|output| output.name.clone());
        self.control.set_pointer_output(output);
        self.control.set_auth_owner(
            self.shell
                .child_pid()
                .zip(self.shell.child_generation())
                .map(|(pid, generation)| crate::control::AuthOwner { pid, generation }),
        );
        self.publish_on_screen_keyboard();
        // Mutter's seat touch-mode picks the unlock dialog's hint
        // (unlockDialog.js:388-440, #502); nested sessions have none.
        #[cfg(feature = "drm")]
        if let Backend::Drm(drm) = &self.backend {
            self.control
                .set_seat_touch_mode(drm.touch_mode().touch_mode());
        }
        let outcome = self.control.poll(self.manager.model_mut());
        crate::grid_trace::stage(&self.state, "control_poll");
        // What reached a socket after an idle wait ended (`idle_tick`).
        let arrived = requests > 0 || outcome.received || timers_released;
        for workspace in outcome.departed_workspaces.iter().copied() {
            self.manager.keep_departed_workspace_alive(workspace);
        }
        for id in outcome.activated {
            self.manager.focus(&mut self.state, Some(id));
        }
        for (request, allow) in outcome.shortcut_consent {
            if !self.is_locked() {
                self.state.answer_shortcut_consent(request, allow);
            }
        }
        // GNOME Shell's "Keep these display settings?" answer (#340).
        for keep in outcome.display_change {
            self.complete_display_change(keep);
        }
        // The switch-monitor popup's choices (#1195).
        for config in outcome.switch_monitor {
            if !self.is_locked() {
                self.switch_monitor(config);
            }
        }
        // `rotate-monitor` (XF86RotateWindows, #1536).
        for _ in 0..outcome.rotate_monitor {
            if !self.is_locked() {
                self.rotate_monitor();
            }
        }
        // `power-off-monitors` (#2031).
        if outcome.power_off_monitors && !self.is_locked() {
            self.power_off_monitors();
        }
        // The shell's pad OSD (P-IN-05): shown on request, closed by it.
        for (pad, edition_mode) in outcome.pad_osd_requests {
            self.request_pad_osd(pad, edition_mode);
        }
        for pad in outcome.pad_osd_closed {
            self.pad_osd_closed(pad);
        }
        // PanelMenu.Button.vfunc_hide: the hidden button's menu closes
        // without BoxPointer's close.
        if outcome.close_menu_unanimated {
            self.menu_close.close_unanimated(std::time::Instant::now());
        }
        // gnome-shell's close dialog answers (#1035): Wait or Force Quit.
        for (window, response) in outcome.close_dialog_responses {
            self.manager.close_dialog_response(window, response);
        }
        // The shell's app launches: busy cursor until the window maps.
        for (app_id, wm_class) in outcome.startup_sequences {
            self.state
                .startup
                .add_launch(app_id, wm_class, Instant::now());
            self.active_at = Instant::now();
        }
        // The indicator's Stop: the scan revokes the grant for good.
        for (kind, id) in outcome.remote_access_stops {
            self.remote_access_stops.stop(kind, id);
        }
        self.queue_close_dialogs();
        // A lock-screen notification (#348): screenShield.js
        // `_wakeUpScreen` lights the shield's lightboxes off without
        // faking user activity, keeping the lightbox off until the next
        // real user activity and idle cycle. The lock stays latched, and
        // `active_at` wakes the loop to draw the lifted fade (#1122).
        if outcome.wake_up_screen && self.is_locked() {
            self.transitions.wake_up_screen();
            self.lock.wake_up_screen();
            self.active_at = Instant::now();
        }
        if let Some(request) = self.state.take_shortcut_consent_update() {
            self.control
                .queue_message(tuna_shell_control::Message::ShortcutConsent { request });
        }
        for id in outcome.closed {
            if self.control.overview_open() {
                let before = self.manager.model().windows().map(|w| w.id).collect();
                self.overview_close_requests.push((id, before));
            }
            self.manager.close_window(id);
        }
        if let Some(active) = outcome.overview_search {
            self.overview_search = active;
        }
        if let Some(active) = outcome.overview_app_grid {
            self.overview_app_grid = active;
        }
        if let Some(geometries) = outcome.icon_geometries {
            self.manager.set_icon_geometries(
                geometries
                    .into_iter()
                    .map(|g| {
                        (
                            g.window,
                            Rectangle::new((g.x, g.y).into(), (g.width, g.height).into()),
                        )
                    })
                    .collect(),
            );
        }
        if let Some(settings) = outcome.input_settings {
            self.apply_input_settings(settings);
        }
        if let Some(click) = outcome.dwell_click {
            self.set_dwell_click_type(click);
        }
        if let Some((sigma, brightness)) = outcome.blur_style {
            let style = crate::background_effect::BlurStyle::from_wire(sigma, brightness);
            eprintln!(
                "tuna-compositor: blur style: radius {} brightness {}",
                style.radius, style.brightness
            );
            self.state.protocols.background_effects.set_style(style);
        }
        // A workspace key the shell owns ran into the first or last
        // workspace: the next frame's slide step bumps the strip.
        if let Some(direction) = outcome.workspace_edge {
            self.manager.set_edge_bump(direction);
        }
        // The wheel over the top bar in scroll mode (#2010).
        if outcome.strip_column_steps != 0 && !self.is_locked() {
            self.manager
                .focus_strip_column(&mut self.state, outcome.strip_column_steps);
        }
        if let Some(effects) = outcome.blur_effects {
            let params = crate::background_blur::EffectParams::from_wire(&effects);
            eprintln!("tuna-compositor: blur effects: {params:?}");
            self.state.protocols.background_effects.set_effects(params);
        }
        for style in outcome.blur_part_styles {
            eprintln!("tuna-compositor: blur part style: {style:?}");
            self.state
                .protocols
                .background_effects
                .set_part_style(style);
        }
        if let Some(sampling) = self.refraction_sampling_asked.take() {
            eprintln!("tuna-compositor: refraction sampling: {sampling:?}");
            self.state
                .protocols
                .background_effects
                .set_sampling(sampling);
            // Repaint an idle desktop.
            self.active_at = Instant::now();
        }
        if let Some(lighting) = self.refraction_lighting_asked.take() {
            eprintln!("tuna-compositor: refraction lighting: {lighting:?}");
            self.state
                .protocols
                .background_effects
                .set_lighting(lighting);
            // Repaint an idle desktop.
            self.active_at = Instant::now();
        }
        if let Some(shape) = self.refraction_shape_asked.take() {
            eprintln!("tuna-compositor: refraction shape: {shape:?}");
            self.state.protocols.background_effects.set_shape(shape);
            // Repaint an idle desktop.
            self.active_at = Instant::now();
        }
        if let Some(tap) = self.super_tap_asked.take() {
            self.triggers.set_tap_action(tap.action);
        }
        if let Some(still) = self.static_blur_asked.take() {
            eprintln!("tuna-compositor: static blur: {still:?}");
            self.state.protocols.background_effects.set_static(still);
            // Repaint an idle desktop.
            self.active_at = Instant::now();
        }
        if let Some(blur) = self.overview_window_blur_asked.take() {
            eprintln!("tuna-compositor: overview window blur: {}", blur.on);
            self.state
                .protocols
                .background_effects
                .set_overview_windows(blur.on);
            // Repaint an idle desktop.
            self.active_at = Instant::now();
        }
        if let Some(blur) = outcome.overview_blur {
            self.overview_blur =
                blur.map(|(sigma, brightness)| OverviewBlur::from_wire(sigma, brightness));
            eprintln!("tuna-compositor: overview blur: {:?}", self.overview_blur);
        }
        if let Some(blur) = outcome.lock_blur {
            let blur = blur.map(|(sigma, brightness)| LockBlur::from_wire(sigma, brightness));
            if self.lock_blur != blur {
                self.lock_blur = blur;
                // The lock screen may be showing with nothing moving.
                self.active_at = Instant::now();
                eprintln!("tuna-compositor: lock blur: {blur:?}");
            }
        }
        let scrolls = std::mem::take(&mut *self.strip_scrolls.borrow_mut());
        for scroll in scrolls {
            self.manager.strip_scroll(&mut self.state, scroll);
        }
        let toggles = std::mem::take(&mut *self.floating_layer_asked.borrow_mut());
        for toggle in toggles {
            self.manager.floating_layer(&mut self.state, toggle);
        }
        if let Some(effects) = self.lock_effects_asked.take() {
            if self.wallpaper.set_lock_effects(effects) {
                // The lock screen may be showing with nothing moving.
                self.active_at = Instant::now();
                eprintln!("tuna-compositor: lock effects: {effects:?}");
            }
        }
        if let Some(threshold) = outcome.dock_pressure {
            eprintln!("tuna-compositor: dock pressure threshold {threshold}");
            self.dock_pressure_threshold = threshold;
        }
        if let Some((start, width)) = outcome.activities_bounds {
            eprintln!("tuna-compositor: Activities at {start}+{width}");
            self.triggers.set_activities_bounds(start, width);
        }
        if let Some((enabled, max_items, max_age_secs, sensitive_max_age_secs)) =
            outcome.clipboard_settings
        {
            let settings = crate::clipboard_history::Settings::from_wire(
                enabled,
                max_items,
                max_age_secs,
                sensitive_max_age_secs,
            );
            eprintln!(
                "tuna-compositor: clipboard history {} ({} items, max age {:?})",
                if settings.enabled { "on" } else { "off" },
                settings.max_items,
                settings.max_age
            );
            self.state
                .clipboard_history
                .set_settings(settings, Instant::now());
            self.clipboard_grants.set_enabled(settings.enabled);
            if let Some(handle) = &self.clipboard_dbus {
                handle.publish_settings(settings);
            }
        }
        if let Some((allowed, denied)) = outcome.clipboard_clients {
            self.clipboard_grants.set_clients(allowed, denied);
        }
        for (request, allow) in outcome.clipboard_consent {
            self.clipboard_grants.answer_consent(request, allow, locked);
        }
        for action in outcome.clipboard_actions {
            self.state.clipboard_history_action(action);
        }
        if let Some(secret) = self.secret_asked.take() {
            let until = Instant::now() + Duration::from_secs(secret.clear_after_secs.into());
            self.state.copy_secret(secret.text.into_text(), until);
        }
        self.advance_pending_clipboard_paste();
        self.sync_clipboard_dbus();
        if let Some(policy) = outcome.blur_windows {
            eprintln!(
                "tuna-compositor: blur behind windows: apps {:?} all {} except {:?}",
                policy.apps, policy.all, policy.except
            );
            self.blur_policy = policy;
        }
        if let Some((grayscale, fade)) = outcome.wellbeing_effects {
            self.wellbeing_effects.set(
                grayscale,
                fade,
                self.animation_clock.now(),
                self.input_settings.motion,
            );
        }
        if let Some((x, y)) = outcome.screenshot_pointer {
            self.move_screenshot_pointer(x, y);
        }
        if let Some(enabled) = outcome.screen_reader {
            // Only the session serving the KeyboardMonitor runs a reader.
            self.orca
                .set_enabled(enabled && self.a11y_keyboard.is_some());
        }
        let diagnostics_visible = !self.is_locked();
        let reader_changed = self.orca.poll(diagnostics_visible).is_some();
        crate::grid_trace::stage(&self.state, "orca_poll");
        if reader_changed || outcome.screen_reader.is_some() {
            self.control
                .queue_message(tuna_shell_control::Message::ScreenReader {
                    state: self.orca.status(),
                });
        }
        if let Some(list) = outcome.accelerators {
            self.manager.set_accelerator_grabs(list);
            self.manager.trace_media_accelerators(self.is_locked());
        }
        for (window, action) in outcome.window_actions {
            self.manager.window_action(&mut self.state, window, action);
        }
        for action in outcome.strip_actions {
            let changed = self.manager.strip_action(&mut self.state, action);
            eprintln!("tuna-compositor: strip action {action:?}: changed {changed}");
        }
        if let Some(thumbnails) = outcome.switcher_thumbnails {
            // A fade frame landing after the lock engaged draws nothing.
            self.switcher_thumbnails = if self.is_locked() {
                Vec::new()
            } else {
                thumbnails
            };
        }
        if let Some(keys) = outcome.switcher_keys {
            self.manager.set_switcher_keys(keys);
        }
        for backward in outcome.input_source_switches {
            self.switch_input_source_with_aid_reset(backward);
            // The peer's own step: nothing to report.
            self.manager.take_input_source_change(&mut self.state);
        }
        for index in outcome.input_sources {
            self.set_input_source_with_aid_reset(index);
        }
        // After the commands, which win over a toggle before them.
        if let Some(index) = self.manager.take_input_source_change(&mut self.state) {
            self.control.send_input_source_changed(index);
        }
        for input in outcome.osk_inputs {
            self.osk_input(input);
        }
        // Header-bar right clicks: GNOME's window menu, drawn by the shell.
        for (window, x, y) in self.manager.take_menu_requests() {
            self.control
                .queue_message(tuna_shell_control::Message::WindowMenu {
                    window,
                    x,
                    y,
                    maximized: self.manager.is_maximized(window),
                    above: self.manager.is_above(window),
                    sticky: self.manager.is_sticky(window),
                    workspace_left: self.manager.workspace_left_of(window),
                    workspace_right: self.manager.workspace_right_of(window),
                    mosaic_floated: self.manager.mosaic_floated(window),
                    mosaic_can_toggle: self.manager.mosaic_can_toggle(window),
                    capture_excluded: self.manager.capture_exclusion_of(window),
                    strip_floated: self.manager.strip_floated(window),
                });
        }
        self.tick_touch_overview(Instant::now());
        // Right clicks and long presses on the bare wallpaper: GNOME's
        // background menu, drawn by the shell.
        let locked = self.is_locked();
        for message in self
            .manager
            .take_background_menus(&self.state, Instant::now(), locked)
        {
            self.control.queue_message(message);
        }
        if !self.control.overview_open() {
            self.overview_search = false;
            self.overview_app_grid = false;
            self.overview_wheel.reset();
            self.overview_pan_wheel.reset();
        }
        // Administrative lockdown (#357): the live key arrives from its
        // settings watch, which wakes the loop when it changes; the shell
        // maps the same key onto its idle sender too.
        if let Some(disabled) = self.lockdown_settings.poll() {
            self.control.set_lock_screen_disabled(disabled);
        }
        if let Some(keys) = self.lock_shortcut.poll() {
            self.manager.set_lock_keys(keys);
        }
        // GNOME's remembered Num Lock (#346): apply the restore once it
        // lands and save every change, as mutter does.
        if let Some(on) = self.numlock.tick(self.manager.keyboard_num_lock()) {
            self.manager.set_num_lock(&mut self.state, on);
        }
        // Every other XKB state change (Num Lock restored, virtual and
        // on-screen keyboards, a new keymap) reaches the keyboard LEDs.
        self.sync_keyboard_leds();
        self.publish_modifiers();
        // GNOME's idle and lock settings, from the shell (#63).
        if let Some(ms) = outcome.idle_timeout {
            self.lock.set_timeout(if ms == 0 { u64::MAX } else { ms });
        }
        // The parental limit, before anything below can unlock (#1637).
        if let Some(locked) = outcome.parental_lock {
            self.parental_locked = locked;
            // The lockdown key is the user's own to set, so it can't keep a
            // session open whose time is up.
            if locked && !self.is_locked() {
                self.engage_lock();
            }
        }
        // Adopt a control-command lock (manual lock set path): the hub
        // flag flipped without the idle machine, so mirror it locally,
        // dismiss the overview, and raise the exclusive surface.
        if self.control.is_locked() && !self.lock.is_locked() {
            self.engage_lock();
            // The user asked for this lock (`screenShield.js` `lock(true)`):
            // GNOME's beat and short-lightbox fade follow its curtain.
            if self.is_locked() {
                self.transitions.lock_manually();
            }
        }
        // ext-session-lock-v1: only the supervised shell may lock, and
        // locking through the protocol engages the compositor's own
        // flag. Anyone else's locker is dropped, which tells it the
        // lock failed. Only the shell's request is ever pending (others
        // are refused on arrival), so there is at most one to judge.
        if let Some((locker, pid)) = self.state.take_lock_request() {
            use crate::session_lock::{lock_request_verdict, LockVerdict};
            let verdict = lock_request_verdict(
                pid,
                self.shell.child_pid(),
                self.control.lock_screen_allowed(),
                self.is_locked(),
            );
            match verdict {
                LockVerdict::Approved => {
                    if !self.is_locked() {
                        self.engage_lock();
                    }
                }
                LockVerdict::RefusedByPolicy => {
                    eprintln!("tuna-compositor: session lock refused by administrator policy");
                }
                LockVerdict::RefusedForeign => {
                    eprintln!("tuna-compositor: session lock refused for pinned pid {pid:?}");
                }
            }
            self.state
                .resolve_lock_request(locker, verdict == LockVerdict::Approved);
        }
        // A lock client's unlock_and_destroy never unlocks by itself:
        // only a verified password clears the flag.
        if self.state.take_client_unlock() && self.is_locked() {
            eprintln!("tuna-compositor: lock client left while locked; staying locked");
        }
        // A lock-screen password: verified off the loop (PAM may stall
        // for seconds on a failure), one attempt at a time.
        if let Some((origin, password)) = outcome.unlock {
            let password = crate::pam_backend::Credential::from_schema(password);
            let epoch = self
                .unlock_generation
                .load(std::sync::atomic::Ordering::Acquire);
            let attempt = self
                .is_locked()
                .then(|| self.unlock_slot.begin(Some(origin), epoch))
                .flatten();
            if let Some(attempt) = attempt {
                let cancel = crate::pam_cancel::Cancellation::default();
                let backend_cancel = cancel.clone();
                self.start_unlock_worker(attempt, cancel, false, move |pending| {
                    match crate::unlock::session_user() {
                        Some(user) => crate::unlock::verify_owned_credential(
                            &user,
                            password,
                            backend_cancel,
                            pending,
                        ),
                        None => crate::pam_backend::Verification::RejectedBeforeSpawn,
                    }
                });
            } else {
                self.control.finish_unlock(origin, false);
            }
        }
        // The lock screen's conversations (GDM's UserVerifier role): begun,
        // answered and cancelled here; advanced after the gates below.
        for (origin, service) in outcome.auth_begin {
            self.begin_verification(origin, service);
        }
        for (connection, service, sequence, answer) in outcome.auth_answers {
            self.answer_query(connection, service, sequence, answer);
        }
        for connection in outcome.auth_cancel {
            self.cancel_verification(connection);
        }
        crate::grid_trace::stage(&self.state, "control_outcome");
        self.idle_monitor.tick();
        if let Some(saver) = &self.login_screen_saver {
            saver.tick(Instant::now());
        }
        // Idle timeout from input timestamps: lock the untouched session.
        // An idle inhibitor on a surface the user sees (video,
        // presentation) counts as activity, and so does its end: the loop
        // may have slept through the inhibited stretch, so the idle clock
        // restarts when it ends instead of the session locking at once
        // (#503). An unmapped, hidden or occluded surface's inhibitor
        // lapses, as zwp_idle_inhibit_v1 says. An idle inhibitor held
        // through org.gnome.SessionManager (a portal or
        // org.freedesktop.ScreenSaver caller) counts the same way.
        let shown = if self.state.protocols.inhibitors.is_empty() {
            Vec::new()
        } else {
            self.shown_surfaces()
        };
        let inhibited = self.state.idle_inhibited(&shown) || self.session_manager.idle_inhibited();
        if self
            .lock
            .inhibitor_activity(self.idle_inhibited, inhibited, self.lock_now_ms())
        {
            self.idle_since = Instant::now();
        }
        self.idle_inhibited = inhibited;
        // ext-idle-notify honours the same inhibitors for its ordinary
        // notifications; input-only ones ignore them.
        self.state
            .protocols
            .idle_notifier
            .tick(Instant::now(), inhibited);
        if !self.is_locked() && self.lock.check_timeout(self.lock_now_ms()) {
            // Administrative lockdown (#357): a disabled lock screen
            // never engages on idle; restart the stretch instead so no
            // surprise lock fires when the policy lifts.
            if self.control.lock_screen_allowed() {
                self.engage_lock();
            } else {
                self.lock.unlock(self.lock_now_ms());
            }
        }
        // XIM is an X11 client itself: keep it off merely advertised sockets,
        // and retire the helper on server loss even while the session is locked.
        #[cfg(feature = "xwayland")]
        let ready_x11_display = self.x11_display.filter(|_| self.state.xwm.is_some());
        #[cfg(not(feature = "xwayland"))]
        let ready_x11_display = None;
        if let Some(ime) = &mut self.ime {
            ime.set_ready_x11_display(ready_x11_display);
        }
        // The frames client is an X11 client too, and X11 windows keep
        // their title bars while the session is locked.
        #[cfg(feature = "xwayland")]
        self.x11_frames_tick(ready_x11_display);
        // A session without an overview refuses its client's
        // ToggleOverview: the flag never stays up (#1442).
        if self.control.overview_open() && !overview_allowed(self.greeter, true) {
            self.control.set_overview(false);
        }
        // Overview focus follows the hub flag (shell commands and
        // runtime triggers converge here); the next reconcile parks
        // or restores keyboard focus.
        self.manager.set_overview_open(self.control.overview_open());
        // Reap and restart the supervised lock UI even while locked.
        // Supervision is nonblocking and cannot clear the lock flag.
        let shell_status = self.shell.poll(crate::state::monotonic_millis());
        self.shell_retry_ms = match shell_status {
            ShellStatus::Waiting { delay_ms } => Some(delay_ms),
            _ => None,
        };
        if let Some(broker) = &mut self.extension_broker {
            broker.poll(Instant::now());
        }
        crate::grid_trace::stage(&self.state, "shell_poll");
        // While locked the overlay stays up with its empty list no
        // matter what the shell does: a shell restart while locked
        // keeps the lock screen up.
        if self.is_locked() {
            if !self.overlay.visible {
                self.overlay.show(Vec::new());
            }
            self.state.resize_lock_surfaces();
            // Keyboard focus belongs to the lock screen from the moment
            // the session locks, not from the first key: an application
            // behind the lock must not go on believing it is focused.
            let lock_surface = self.state.lock_input_surface();
            self.manager
                .hold_lock_focus(&mut self.state, lock_surface.as_ref());
        } else {
            if let Some(ime) = &mut self.ime {
                ime.poll(crate::state::system_millis(), &mut self.display.handle());
            }
            match shell_status {
                ShellStatus::Running => {
                    if self.overlay.visible {
                        self.overlay.hide();
                    }
                }
                ShellStatus::Exhausted
                    if client_exhaustion_ends_session(self.greeter, self.initial_setup) =>
                {
                    // No graphical login without the greeter: end the
                    // session so GDM restarts the login screen (GDM's
                    // own greeter-failure recovery) instead of leaving
                    // an empty shield up.
                    if !self.stats.greeter_exhausted {
                        eprintln!(
                            "tuna-compositor: greeter restart budget exhausted; ending the login screen"
                        );
                    }
                    self.stats.greeter_exhausted = true;
                    self.exit = true;
                }
                ShellStatus::Waiting { .. } | ShellStatus::Fault(_) | ShellStatus::Exhausted
                    if !client_absence_covers_session(self.initial_setup) =>
                {
                    // gnome-initial-setup stays usable without its panel.
                    if self.overlay.visible {
                        self.overlay.hide();
                    }
                }
                ShellStatus::Waiting { .. } | ShellStatus::Fault(_) | ShellStatus::Exhausted => {
                    self.refresh_overlay()
                }
            }
        }
        crate::grid_trace::stage(&self.state, "ime_overlay");
        // Only the supervised shell may hold a control session (#30):
        // between restarts nobody may.
        self.control.set_auth_owner(
            self.shell
                .child_pid()
                .zip(self.shell.child_generation())
                .map(|(pid, generation)| crate::control::AuthOwner { pid, generation }),
        );
        self.control.set_peer_gate(match self.shell.child_pid() {
            Some(pid) => PeerGate::Pid(pid),
            None => PeerGate::Closed,
        });
        // The shell is known on the session bus only by the unique names its
        // current pinned control session declared (ADR 0010).
        self.capture_authority
            .publish(self.is_locked(), self.control.shell_bus_names());
        // Control EOF, manual/protocol/idle gates and shell PID gating are now current.
        // Never grant from a channel callback before those changes are observed.
        self.cancel_invalid_unlock();
        let completed = self
            .unlock_worker
            .as_ref()
            .and_then(|worker| worker.worker.is_finished().then_some(worker.attempt));
        if let Some(attempt) = completed {
            self.finish_unlock(attempt);
        }
        self.poll_conversations();
        crate::grid_trace::stage(&self.state, "conversations");

        for event in self.shell.drain_events() {
            eprintln!("tuna-compositor: shell supervision: {event:?}");
        }
        // XWayland supervision rides the same tick. Without the
        // feature there is no spawner and this stays a no-op;
        // native sessions never leave `Idle`.
        #[cfg(not(feature = "xwayland"))]
        self.xwayland.tick(crate::state::system_millis(), None);
        #[cfg(feature = "xwayland")]
        {
            let display = self.display.handle();
            let loop_handle = self.loop_handle.clone();
            let now = crate::state::system_millis();
            if self.x11_failed
                || self
                    .active_x11_client
                    .as_ref()
                    .is_some_and(|client| client.get_credentials(&display).is_err())
            {
                if let Some(token) = self.x11_source.take() {
                    loop_handle.remove(token);
                }
                self.active_x11_client = None;
                self.x11_failed = false;
                self.pending_x11_client = None;
                if self.state.drop_xwm(&loop_handle) {
                    crate::session_services::x11_display_closed();
                }
                if let Some(ime) = &mut self.ime {
                    ime.set_ready_x11_display(None);
                }
                self.x11_frames.set_ready_x11_display(None);
                self.manager.set_x11_frames_client(false);
                self.manager.clear_x11_windows(&mut self.state);
                self.x11_icon_reader.reset();
                self.xwayland.disconnected(now);
            }
            let pending = &mut self.pending_x11_client;
            let reserved = &mut self.x11_sockets;
            let watchers = &mut self.x11_watchers;
            let source = &mut self.x11_source;
            let client = &mut self.active_x11_client;
            let advertised = self.x11_display;
            let mut spawner = || {
                for token in watchers.drain(..) {
                    loop_handle.remove(token);
                }
                let sockets = match reserved.take() {
                    Some(sockets) => sockets,
                    None => smithay::xwayland::XWaylandSockets::prepare(advertised, true)
                        .map_err(|_| crate::xwayland::AbsentReason::SpawnFailed)?,
                };
                crate::xwayland::spawn_xwayland(
                    &display,
                    &loop_handle,
                    pending,
                    sockets,
                    source,
                    client,
                )
            };
            self.xwayland.tick(now, Some(&mut spawner));
        }
        crate::grid_trace::stage(&self.state, "xwayland");
        self.stats.shell_restarts = self.shell.restarts_used();
        self.proof_swipe_input();
        self.manager
            .retire_due_touch_capability(&mut self.state, std::time::Instant::now());
        self.animation_clock.poll();
        crate::grid_trace::stage(&self.state, "animation_clock");
        // GNOME completes a flashing screenshot reply when its feedback ends.
        // Locking or disabling animations also ends pending feedback promptly.
        let now = self.animation_clock.now();
        let ended = self.is_locked() || !self.input_settings.motion.allows_fades();
        self.screenshot_replies
            .retain_mut(|pending| !pending.settle(now, ended));
        let primary = self.state.primary_size();
        self.manager.reconcile_dynamic_workspaces(
            self.overview_drag.is_some(),
            now,
            (primary.w, primary.h),
            self.input_settings.motion,
        );
        crate::grid_trace::stage(&self.state, "dynamic_workspaces");
        self.publish_a11y_pointer();
        self.sync_top_bar();
        self.publish_state();
        crate::grid_trace::stage(&self.state, "publish_state");
        self.publish_cast_outputs();
        crate::grid_trace::stage(&self.state, "publish_cast_outputs");
        #[cfg(feature = "drm")]
        self.privacy_screen_tick();
        self.publish_display_state();
        crate::grid_trace::stage(&self.state, "publish_display_state");
        self.follow_overview_close_requests();
        self.publish_overview_previews();
        crate::grid_trace::stage(&self.state, "publish_overview_previews");
        self.publish_strip_view();
        self.publish_strip_minimap();
        self.publish_layout_events();
        self.control
            .set_floating_windows(self.manager.floating_windows());
        self.publish_mosaic_events();
        self.publish_panel_proximity();
        crate::grid_trace::stage(&self.state, "publish_panel_proximity");
        self.publish_resize_popup();
        self.publish_dock_overlap();
        self.control
            .set_strip_layout(self.manager.strip_layout_info(&self.state));
        let blurred = self.manager.blurred_windows(&self.blur_policy);
        self.state
            .protocols
            .background_effects
            .set_blurred_windows(blurred);
        let shell = self.state.shell_layer_surfaces();
        self.state
            .protocols
            .background_effects
            .set_shell_surfaces(shell);
        self.publish_window_attention();
        self.report_tick_holds(idle, arrived);
        if !idle
            || arrived
            || self.overlay.visible != overlay_shown
            || self.in_motion(Instant::now(), self.animation_clock.now())
        {
            let strip_was_animating = self.manager.strip_animating();
            let mosaic_was_animating = self.manager.mosaic_animating();
            let overview_was_fading = self.overview_motion.preview_opacity().is_some();
            self.render()?;
            // The state file says how this frame drew each blur, and the
            // loop may idle now.
            if std::mem::take(&mut self.blur_sources.changed) {
                self.publish_state();
            }
            // Rendering steps `overview_motion`: publish a held preview's
            // place, a running revert's or snap-back's opacity, and once it lands the restored
            // window-drag state and hover, before flushing this tick (#499).
            let dragged = self.overview_dragged();
            let pointer = self.manager.pointer_pos();
            if republish_after_overview_revert_into(
                overview_was_fading,
                &mut self.control,
                &self.overview_motion,
                OverviewShown {
                    search: self.overview_search,
                    app_grid: self.overview_app_grid,
                },
                || {
                    overview_base_for(
                        &self.state,
                        &self.manager,
                        &self.input_settings,
                        &self.overview_motion,
                        self.overview_app_grid,
                    )
                },
                dragged,
                pointer,
            ) {
                self.publish_state();
            }
            // Rendering stepped Mosaic's springs: the state file says where
            // this frame drew its windows. Once they landed, the pointer
            // resting on one hears where it is now, before the loop goes idle.
            if mosaic_was_animating {
                if !self.manager.mosaic_animating() && !self.is_locked() {
                    self.manager.repick_pointer_window(&mut self.state);
                }
                self.publish_state();
            }
            // Rendering advances the strip's springs. Publish the terminal
            // frame before the motion scheduler goes idle; the pre-render
            // snapshot can otherwise retain the previous frame's residual
            // indefinitely. With motion disabled, publish the instant
            // frame's actual render count too.
            let strip_lands_immediately = self.manager.session_mode()
                == crate::windows::SessionMode::Scroll
                && !self.input_settings.motion.allows_motion();
            if (strip_was_animating || strip_lands_immediately) && !self.manager.strip_animating() {
                self.publish_state();
            }
            self.screencast_tick();
        }
        // Send what this tick queued for the shell now, not at the next
        // wake, which may be far off (#503).
        self.control.flush(self.manager.model());
        // Rendering queues frame callbacks (and presentation/fifo events) for
        // the frame it produced. Send them now, on every backend: waiting for
        // the next tick's pre-dispatch flush delayed the nested shell's next
        // frame by a whole loop wake (#965). One flush per tick, no new wake.
        flush_rendered_events(&mut self.display, &self.state)?;
        Ok(!self.exit)
    }

    /// Serve the DRM device's pending events, and nothing else (#503).
    /// What they change is noted in `flip_changed`: commits a refresh
    /// cycle released, or an output freed for the frame the last render
    /// had to defer.
    #[cfg(feature = "drm")]
    fn dispatch_flips(&mut self) {
        let Some(mut flips) = self.flips.take() else {
            return;
        };
        let commits = self.state.commit_count;
        if let Err(error) = flips.events.dispatch(Some(Duration::ZERO), self) {
            eprintln!("tuna-compositor: drm: page flip dispatch: {error}");
            self.flip_changed = true;
        }
        self.flips = Some(flips);
        if self.state.commit_count != commits || self.frame_owed {
            self.flip_changed = true;
        }
    }

    /// Whether, of everything the main loop watches, only the DRM device
    /// has events ready (#503): the page flips can then be served alone.
    /// The flip loop's descriptor leaves the main loop's set for the check.
    #[cfg(feature = "drm")]
    fn flips_alone(&self, events: &EventLoop<'static, Runtime>) -> bool {
        let Some(flips) = &self.flips else {
            return false;
        };
        if !crate::wake::ready_within(&flips.events, Some(Duration::ZERO)).unwrap_or(false) {
            return false;
        }
        let handle = events.handle();
        if handle.disable(&flips.token).is_err() {
            return false;
        }
        let others = crate::wake::ready_within(events, Some(Duration::ZERO));
        if let Err(error) = handle.enable(&flips.token) {
            eprintln!("tuna-compositor: drm: page flips unwatched: {error}");
            return false;
        }
        matches!(others, Ok(false))
    }

    #[cfg(not(feature = "drm"))]
    fn dispatch_flips(&mut self) {}

    /// Whether, of everything the main loop watches, only input sources
    /// have events ready: the tick after them may then defer to the frame.
    fn input_alone(&self, events: &EventLoop<'static, Runtime>) -> bool {
        if self.input_sources.is_empty() {
            return false;
        }
        let handle = events.handle();
        let disabled = self
            .input_sources
            .iter()
            .take_while(|token| handle.disable(token).is_ok())
            .count();
        let others = (disabled == self.input_sources.len())
            .then(|| crate::wake::ready_within(events, Some(Duration::ZERO)));
        for token in &self.input_sources[..disabled] {
            if let Err(error) = handle.enable(token) {
                eprintln!("tuna-compositor: input source unwatched: {error}");
                return false;
            }
        }
        matches!(others, Some(Ok(false)))
    }

    #[cfg(not(feature = "drm"))]
    fn flips_alone(&self, _events: &EventLoop<'static, Runtime>) -> bool {
        false
    }

    /// A page flip completed (hardware): mark what the frame drew
    /// presented with the kernel's vblank time and sequence, advance fifo
    /// barriers and commit timers on the primary output (#89), and only
    /// then deliver the frame callbacks (`wl_surface.frame`) of the
    /// surfaces that flipped (#1843).
    #[cfg(feature = "drm")]
    fn page_flipped(&mut self, flip: crate::drm::PageFlip) {
        use smithay::utils::Monotonic;
        let tearing = flip.flip.as_ref().is_some_and(|flip| flip.tearing);
        let (time, flags) = crate::frame_timing::flip_presentation(
            flip.time,
            self.state.presentation_now(),
            tearing,
        );
        let mut callbacks = None;
        if let Some(mut queued) = flip.flip {
            queued.feedback.presented::<_, Monotonic>(
                time,
                crate::frame_timing::flip_refresh(flip.refresh, flip.varies),
                flip.sequence,
                flags,
            );
            callbacks = Some(queued.callbacks);
        }
        if flip.primary {
            self.performance_trace.presented(flip.time, flip.sequence);
        }
        if flip.primary || flip.varies {
            let roots = crate::frame_timing::frame_roots(&self.state, &self.manager);
            let varying = self.varying();
            self.state.output_refreshed(
                &roots,
                &varying,
                flip.primary,
                &flip.shows,
                time,
                flip.refresh,
            );
        }
        if let Some(callbacks) = callbacks {
            callbacks.send(&self.state, time);
        }
    }

    /// GNOME's tablet and stylus settings (P-IN-05): hand a completed
    /// read to the hardware tablets, which apply what changed.
    fn tablet_settings_tick(&mut self) {
        let now = Instant::now();
        let snapshot = self.tablet_settings.poll(now);
        let status = self.tablet_settings.status();
        if self.tablet_settings_status != Some(status) {
            if status == crate::night_light_settings::CacheStatus::Quarantined {
                eprintln!(
                    "tuna-compositor: tablet settings cache {status:?}; retaining the applied settings"
                );
            }
            self.tablet_settings_status = Some(status);
        }
        #[cfg(feature = "drm")]
        if let (Some(snapshot), Backend::Drm(drm)) = (snapshot, &mut self.backend) {
            drm.set_peripheral_settings(snapshot);
            self.pad_osd_tick();
        }
    }

    /// One tablet event (P-IN-05): activity like any input; the action
    /// mappers' effects are the compositor's own; while locked only the
    /// lock surface hears tools; a waking blank takes the event.
    fn on_tablet_input(&mut self, event: crate::tablet::TabletEvent) {
        use crate::tablet::TabletEvent;
        let mut waking_blank = false;
        self.flush_motion();
        self.power_save_input(crate::power_save::tablet_wakes(&event));
        if let Some(time) = event.time() {
            waking_blank = self.blank_alpha() > 0.0;
            self.lock.note_input(u64::from(time));
            self.idle_since = Instant::now();
            self.idle_monitor.activity();
            self.shield_activity();
            self.state.protocols.idle_notifier.activity(Instant::now());
            self.active_at = Instant::now();
        }
        let event = match event {
            TabletEvent::EmulateKeybinding {
                accel,
                pressed,
                time,
            } => {
                self.emulate_keybinding(&accel, pressed, time);
                return;
            }
            TabletEvent::SetOutput { path, output } => {
                self.tablet_settings.set_output(path, output);
                return;
            }
            TabletEvent::ShowOsd {
                connector,
                icon,
                label,
            } => {
                self.control
                    .queue_message(tuna_shell_control::Message::ShowOsd {
                        connector,
                        icon: icon.into(),
                        label,
                    });
                return;
            }
            TabletEvent::RequestPadOsd { pad, .. } => {
                self.request_pad_osd(pad, false);
                return;
            }
            TabletEvent::PadOsdInput { pad, event, .. } => {
                self.control
                    .queue_message(tuna_shell_control::Message::PadOsdInput { pad, event });
                return;
            }
            TabletEvent::ClosePadOsd { pad } => {
                self.pad_osd_labels_sent = None;
                self.control
                    .queue_message(tuna_shell_control::Message::ClosePadOsd { pad });
                return;
            }
            event => event,
        };
        if waking_blank && !matches!(event, TabletEvent::ProximityOut { .. }) {
            return;
        }
        if self.is_locked() {
            let surface = self.state.lock_input_surface();
            let hotplug = event.time().is_none();
            match surface {
                Some(surface) => self
                    .manager
                    .tablet_input(&mut self.state, event, Some(&surface)),
                // No lock surface: devices still come and go, nothing else lands.
                None if hotplug => self.manager.tablet_input(&mut self.state, event, None),
                None => {}
            }
            return;
        }
        self.manager.tablet_input(&mut self.state, event, None);
    }

    /// `meta_tablet_action_mapper_emulate_keybinding`: the accelerator's
    /// modifiers and key on the tablet's virtual keyboard, through the
    /// same path as a physical key (shortcuts first, then the focus).
    fn emulate_keybinding(&mut self, accel: &str, pressed: bool, time: u32) {
        let Some(steps) = crate::tablet_actions::keybinding_steps(accel, pressed) else {
            eprintln!("tuna-compositor: tablet: \"{accel}\" is not a valid accelerator");
            return;
        };
        eprintln!(
            "tuna-compositor: tablet: keybinding {accel} {}",
            if pressed { "press" } else { "release" }
        );
        for step in steps {
            self.notify_keyval(step.keysym, step.pressed, time);
        }
    }

    /// `notify_keyval_in_impl`: the key typing `keysym` in the current
    /// layout, with Shift or Level 3 held around it for a higher level;
    /// a duplicate press or unmatched release is ignored.
    fn notify_keyval(&mut self, keysym: u32, pressed: bool, time: u32) {
        let Some((keycode, level)) = self.manager.keycode_for_keysym(&mut self.state, keysym)
        else {
            eprintln!(
                "tuna-compositor: tablet: no keycode found for keyval {keysym:x} in current group"
            );
            return;
        };
        let admitted = if pressed {
            self.tablet_virtual_keys.insert(keycode)
        } else {
            self.tablet_virtual_keys.remove(&keycode)
        };
        if !admitted {
            eprintln!("tuna-compositor: tablet: ignoring repeated virtual key {keycode:#x}");
            return;
        }
        let level_key = crate::tablet_actions::level_modifier(level)
            .and_then(|modifier| self.manager.keycode_for_keysym(&mut self.state, modifier))
            .map(|(keycode, _)| keycode);
        let key = |rt: &mut Self, keycode: u32, pressed: bool| {
            rt.on_manager_input(ManagerInput::Key {
                keycode,
                pressed,
                time,
            });
        };
        if let (true, Some(modifier)) = (pressed, level_key) {
            key(self, modifier, true);
        }
        key(self, keycode, pressed);
        if let (false, Some(modifier)) = (pressed, level_key) {
            key(self, modifier, false);
        }
    }

    /// `meta_display_request_pad_osd`: hand the shell the pad's OSD. Like
    /// Mutter, nothing happens while one is shown or without a layout.
    fn request_pad_osd(&mut self, pad: u32, edition_mode: bool) {
        #[cfg(feature = "drm")]
        {
            if !self.control.pad_osd_capable() {
                return;
            }
            let Backend::Drm(drm) = &mut self.backend else {
                return;
            };
            let Some((desc, mut osd)) = drm.tablets().pad_osd(pad, edition_mode) else {
                return;
            };
            drm.tablets().set_pad_osd_shown(Some(pad));
            self.fill_pad_feedback(&desc, &mut osd.labels);
            self.pad_osd_labels_sent = Some(osd.labels.clone());
            eprintln!(
                "tuna-compositor: tablet: pad OSD for {} ({}) edition={edition_mode}",
                osd.name, osd.layout_path
            );
            self.control
                .queue_message(tuna_shell_control::Message::ShowPadOsd(Box::new(osd)));
        }
        #[cfg(not(feature = "drm"))]
        let _ = (pad, edition_mode);
    }

    /// The shell closed the pad OSD: pad events go back to clients.
    fn pad_osd_closed(&mut self, pad: u32) {
        #[cfg(feature = "drm")]
        if let Backend::Drm(drm) = &mut self.backend {
            if drm.tablets().pad_osd_shown() == Some(pad) {
                drm.tablets().set_pad_osd_shown(None);
                self.pad_osd_labels_sent = None;
                eprintln!("tuna-compositor: tablet: pad OSD closed");
            }
        }
        #[cfg(not(feature = "drm"))]
        let _ = pad;
    }

    /// Labels no action gives come from the focused client's
    /// `set_feedback` (`meta_display_get_pad_button_label`'s second half).
    fn fill_pad_feedback(
        &self,
        desc: &smithay::wayland::tablet_manager::TabletPadDescriptor,
        labels: &mut tuna_shell_control::PadOsdLabels,
    ) {
        use smithay::wayland::tablet_manager::TabletSeatTrait;
        let Some(handle) = self.state.seat.tablet_seat().get_pad(desc) else {
            return;
        };
        for (button, slot) in labels.buttons.iter_mut().enumerate() {
            if slot.label.is_none() {
                slot.label = handle.button_label(button as u32);
            }
        }
        for (ring, pair) in labels.rings.iter_mut().enumerate() {
            for label in pair.iter_mut().filter(|l| l.is_none()) {
                *label = handle.ring_label(ring as u32);
            }
        }
        for (strip, pair) in labels.strips.iter_mut().enumerate() {
            for label in pair.iter_mut().filter(|l| l.is_none()) {
                *label = handle.strip_label(strip as u32);
            }
        }
    }

    /// After each tablet dispatch and settings read: the shell's pad
    /// targets, and the shown OSD's labels when a mode or setting changed
    /// them. A shell that went away takes its OSD with it.
    fn pad_osd_tick(&mut self) {
        #[cfg(feature = "drm")]
        {
            let Backend::Drm(drm) = &mut self.backend else {
                return;
            };
            self.control.set_pad_targets(drm.tablets().pad_targets());
            let Some(pad) = drm.tablets().pad_osd_shown() else {
                return;
            };
            if !self.control.pad_osd_capable() {
                drm.tablets().set_pad_osd_shown(None);
                self.pad_osd_labels_sent = None;
                return;
            }
            let Some((desc, mut labels)) = drm.tablets().pad_osd_labels(pad) else {
                return;
            };
            self.fill_pad_feedback(&desc, &mut labels);
            if self.pad_osd_labels_sent.as_ref() != Some(&labels) {
                self.pad_osd_labels_sent = Some(labels.clone());
                self.control
                    .queue_message(tuna_shell_control::Message::PadOsdLabels { pad, labels });
            }
        }
    }

    /// Supervise the X11 frames client (P-WM-10) and serve it: publish the
    /// title-bar settings its header bars read as XSETTINGS, and offer it
    /// the windows that still want a frame (see [`crate::x11_frames`]).
    #[cfg(feature = "xwayland")]
    fn x11_frames_tick(&mut self, ready_x11_display: Option<u32>) {
        let now_ms = crate::state::system_millis();
        self.x11_frames.set_ready_x11_display(ready_x11_display);
        self.x11_frames.poll(now_ms);
        self.manager
            .set_x11_frames_client(self.x11_frames.running());
        let Some(xwm) = self.state.xwm.as_ref() else {
            return;
        };
        let window_waits = self.manager.x11_frame_deadline().is_some();
        if self.x11_frames.offer_due(now_ms, window_waits) {
            if let Err(error) = xwm.request_frames() {
                eprintln!("tuna-compositor: x11 frames: offer refused: {error}");
            }
        }
    }

    /// GNOME's focus policy (P-WM-09): install a completed settings read,
    /// then repick the pointer window (a crossing without motion) and run
    /// the pointer-rest and auto-raise timers. The same read carries the
    /// Xwayland grab access rules. Native reads stay on the owned GIO
    /// worker; a missing schema keeps GNOME 51's defaults.
    fn focus_policy_tick(&mut self) {
        let now = Instant::now();
        let raw = self.wm_preferences.poll(now);
        let status = self.wm_preferences.status();
        if self.wm_preferences_status != Some(status) {
            if matches!(
                status,
                crate::night_light_settings::CacheStatus::Unavailable
                    | crate::night_light_settings::CacheStatus::Quarantined
            ) {
                eprintln!(
                    "tuna-compositor: wm preferences cache {status:?}; retaining the prior focus policy"
                );
            }
            self.wm_preferences_status = Some(status);
        }
        if let Some(raw) = raw {
            let mut policy = self.manager.focus_policy();
            policy.apply(&raw.focus);
            self.manager.set_focus_policy(policy);
            if let Some(ms) = raw.focus.check_alive_timeout_ms {
                self.manager.set_check_alive_timeout(ms);
            }
            #[cfg(feature = "xwayland")]
            self.state
                .set_xwayland_allow_grabs(raw.xwayland_allow_grabs.unwrap_or(false));
            #[cfg(feature = "xwayland")]
            self.state
                .set_xwayland_grab_access_rules(crate::xwayland_grab::AccessRules::new(
                    raw.xwayland_grab_access_rules
                        .as_deref()
                        .unwrap_or_default(),
                ));
            let look = (
                self.manager.focus_indicator(),
                self.manager.selection_style(),
                self.manager.focus_ring(),
                self.manager.strip_border(),
                self.manager.high_contrast(),
            );
            self.manager
                .set_high_contrast(raw.high_contrast.unwrap_or(false));
            if self.manager.set_strip_keybindings(&raw.strip_keybindings) {
                self.publish_state();
            }
            self.strip_scripting = raw.strip_scripting();
            if let Some(strip) = &raw.strip {
                self.manager
                    .set_focus_indicator(crate::windows::FocusIndicator::from_nick(
                        &strip.focus_indicator,
                    ));
                self.manager.set_selection_style(
                    strip
                        .selection_style
                        .as_ref()
                        .map(crate::windows::SelectionStyle::from)
                        .unwrap_or_default(),
                );
                self.manager.set_focus_ring(
                    strip
                        .focus_ring
                        .as_ref()
                        .map(crate::windows::FocusRing::from)
                        .unwrap_or_default(),
                );
                let center = follow_centering(
                    strip.center_focused_column.as_deref(),
                    self.manager.centering_mode(),
                    &mut self.centering_setting,
                    &mut self.centering_written,
                    now,
                );
                let presets = strip
                    .preset_column_widths
                    .clone()
                    .unwrap_or_else(|| vec![0.3333333333, 0.5, 0.6666666667]);
                self.manager
                    .set_strip_default_width(strip.default_column_width.unwrap_or(0.5));
                self.manager.set_strip_hover_max_scroll(
                    strip.focus_follows_mouse_max_scroll.unwrap_or(0.0),
                );
                if self.manager.set_strip_preferences(
                    &mut self.state,
                    strip.gaps.unwrap_or(16),
                    presets,
                    center,
                ) {
                    self.active_at = now;
                }
                if self
                    .manager
                    .set_strip_struts(&mut self.state, strip.struts.unwrap_or_default())
                {
                    self.active_at = now;
                }
                let border = strip.border.as_ref().map_or_else(
                    crate::windows::FocusRing::border_default,
                    crate::wm_preferences::RawFocusRing::border,
                );
                if self.manager.set_strip_border(&mut self.state, border) {
                    self.active_at = now;
                }
                if self
                    .manager
                    .set_insert_hint(strip.insert_hint.unwrap_or(true))
                {
                    self.active_at = now;
                }
                // Read when the next strip move starts: nothing to redraw.
                self.manager
                    .set_move_leaves_layout(strip.move_leaves_layout.unwrap_or(true));
                let rules = strip.window_rules.clone().unwrap_or_default();
                if self.window_rules != rules {
                    let (parsed, skipped) = crate::window_rules::WindowRules::from_raw(&rules);
                    let skipped_count = skipped.len();
                    for reason in skipped {
                        eprintln!(
                            "tuna-compositor: org.tuna.shell.strip window-rules: skipped {reason}"
                        );
                    }
                    eprintln!(
                        "tuna-compositor: {}",
                        crate::wm_preferences::window_rules_loaded(rules.len(), skipped_count)
                    );
                    self.manager.set_window_rules(parsed);
                    self.window_rules = rules;
                }
                if self
                    .manager
                    .set_edge_previews(strip.edge_previews.unwrap_or_default())
                {
                    self.active_at = now;
                }
                // The next tick reconciles the workspaces.
                if self.manager.set_kept_workspaces(raw.kept_workspaces()) {
                    self.active_at = now;
                }
                let top_bar_hidden = self.manager.top_bar_hidden();
                self.manager.set_open_on_workspace(
                    strip.open_on_workspace.clone().unwrap_or_default(),
                    raw.workspace_names.clone().unwrap_or_default(),
                );
                self.manager.set_workspaces_without_top_bar(
                    strip
                        .workspaces_without_top_bar
                        .as_deref()
                        .unwrap_or_default(),
                );
                // The list or the names changed: the next tick syncs the bar.
                if self.manager.top_bar_hidden() != top_bar_hidden {
                    self.active_at = now;
                }
                self.manager.set_strip_drift_speed(
                    strip
                        .drift_speed
                        .unwrap_or(crate::windows::WindowManager::STRIP_DRIFT_SPEED),
                );
                let keys = strip.animations.clone().unwrap_or_default();
                if self.animation_keys.as_ref() != Some(&keys) {
                    let (settings, invalid) =
                        crate::animation_settings::AnimationSettings::from_keys(&keys);
                    for key in invalid {
                        eprintln!(
                            "tuna-compositor: org.tuna.shell.strip {key} is not valid; using its default"
                        );
                    }
                    self.manager.set_animation_settings(settings);
                    let mode_settings = self.manager.mode_animation_settings();
                    self.manager
                        .workspace_slide_mut()
                        .set_switch_animation(mode_settings.workspace_switch, mode_settings.time);
                    self.animation_keys = Some(keys);
                    self.publish_state();
                }
                self.strip_swipe_niri = strip.touchpad_swipe.as_deref() != Some("gnome");
                let fingers = strip
                    .strip_swipe_fingers
                    .as_deref()
                    .map(crate::touchpad_swipe::StripSwipeFingers::from_nick)
                    .unwrap_or_default();
                if fingers != self.strip_swipe_fingers {
                    self.strip_swipe_fingers = fingers;
                    self.publish_state();
                }
                let fingers = strip
                    .workspace_swipe_fingers
                    .as_deref()
                    .map(crate::touchpad_swipe::StripSwipeFingers::from_nick)
                    .unwrap_or_default();
                if fingers != self.workspace_swipe_fingers {
                    self.workspace_swipe_fingers = fingers;
                    self.publish_state();
                }
                let tuning = crate::strip_swipe::SwipeTuning {
                    sensitivity: strip.strip_swipe_sensitivity.unwrap_or(1.0),
                    friction: strip.strip_swipe_friction.unwrap_or(1.0),
                };
                if tuning != self.strip_swipe_tuning {
                    self.strip_swipe_tuning = tuning;
                    self.publish_state();
                }
                if let Some(nick) = &strip.open_window_position {
                    let key = crate::windows::OpenWindowPosition::from_nick(nick);
                    let (apply, written) =
                        follow_written_key(key, self.position_setting, self.position_written, now);
                    self.position_written = written;
                    if apply {
                        self.position_setting = Some(key);
                        self.manager.set_open_window_position(key);
                    }
                }
            }
            // The layout follows its key (Quick Settings, gsettings, the
            // saved choice at login) when the key changes.
            if let Some(layout) = &raw.layout {
                self.follow_layout_mode(layout, now);
            }
            let overflow = raw
                .mosaic_overflow
                .as_deref()
                .map(crate::windows::MosaicOverflow::from_nick)
                .unwrap_or_default();
            if overflow != self.manager.mosaic_overflow() {
                self.manager.set_mosaic_overflow(overflow);
                self.active_at = now;
                self.publish_state();
            }
            // Bump at the first and last workspace (#1726).
            self.manager
                .workspace_slide_mut()
                .set_edge_feedback(raw.edge_feedback.unwrap_or(false));
            // Apps clipped to rounded corners (`round-corner-app-ids`, #3511);
            // the shipped Zen Browser default stands without the schema.
            if let Some(ids) = &raw.round_corner_app_ids {
                self.manager.set_round_corner_app_ids(ids);
            }
            self.manager
                .set_round_all_corners(raw.round_all_corners.unwrap_or(false));
            // Verified launcher app ids (`org.tuna.shell.launcher app-ids`, #1686).
            self.manager.set_launcher_app_ids(
                &mut self.state,
                raw.launcher_app_ids.as_deref().unwrap_or_default(),
            );
            // Scratch overlay windows stay floating, above, and sticky.
            let scratch_rules =
                crate::scratch::OverlayRules::from_settings(raw.scratch_overlay_windows.as_deref());
            if self
                .manager
                .set_scratch_overlay_windows(&mut self.state, scratch_rules)
            {
                self.active_at = now;
                self.publish_state();
            }
            // A new look repaints at once, even with nothing else moving.
            if look
                != (
                    self.manager.focus_indicator(),
                    self.manager.selection_style(),
                    self.manager.focus_ring(),
                    self.manager.strip_border(),
                    self.manager.high_contrast(),
                )
            {
                self.active_at = now;
            }
        }
        // Super+Shift+T switches are written back so the choice persists.
        for mode in self.manager.take_mode_writes() {
            self.layout_setting = Some(mode);
            if mode == crate::windows::LayoutMode::Scrolling {
                self.wm_preferences
                    .write_previous_layout_mode(self.manager.previous_layout_mode());
            }
            self.layout_written = self.wm_preferences.write_layout_mode(mode);
        }
        // Super+Shift+W cycles are written back the same way.
        for position in self.manager.take_position_writes() {
            self.position_setting = Some(position);
            self.position_written = Some((position, now));
            // Greppable end-to-end signal for the CI proof.
            eprintln!(
                "tuna-compositor: open-window-position written {}",
                position.nick()
            );
            self.wm_preferences
                .write_open_window_position(position.nick());
        }
        // And Super+Shift+C cycles.
        for mode in self.manager.take_centering_writes() {
            self.centering_setting = Some(mode);
            self.centering_written = Some((mode, now));
            // Greppable end-to-end signal for the CI proof.
            eprintln!(
                "tuna-compositor: center-focused-column written {}",
                mode.nick()
            );
            self.wm_preferences.write_center_focused_column(mode.nick());
        }
        if !self.is_locked() {
            self.manager.repick_pointer_window(&mut self.state);
            if self.manager.run_focus_timers(&mut self.state, now) {
                self.active_at = now;
            }
        } else {
            // Or it would activate as the session unlocks.
            self.manager.cancel_edge_dwell();
        }
    }

    /// Apply a read `layout-mode` that changed. The compositor alone keeps
    /// `previous-layout-mode`: read once, for a login straight into scroll
    /// mode, and written whenever scroll mode starts.
    fn follow_layout_mode(&mut self, raw: &crate::wm_preferences::RawLayout, now: Instant) {
        use crate::windows::LayoutMode;
        if raw.predates(self.layout_written) || self.layout_setting == Some(raw.mode) {
            return;
        }
        let login = self.layout_setting.replace(raw.mode).is_none();
        if raw.mode != self.manager.layout_mode() {
            if login && raw.mode == LayoutMode::Scrolling {
                self.manager.set_mosaic(raw.previous == LayoutMode::Mosaic);
            }
            self.manager.set_layout_mode(&mut self.state, raw.mode);
            let mode_settings = self.manager.mode_animation_settings();
            self.manager
                .workspace_slide_mut()
                .set_switch_animation(mode_settings.workspace_switch, mode_settings.time);
            self.active_at = now;
            self.publish_state();
        }
        let previous = self.manager.previous_layout_mode();
        if raw.mode == LayoutMode::Scrolling && raw.previous != previous {
            self.wm_preferences.write_previous_layout_mode(previous);
        }
    }

    /// `PointerLocator`'s view of the pointer, copied for the D-Bus thread
    /// while a reader is admitted.
    fn publish_a11y_pointer(&self) {
        let Some(monitor) = self
            .a11y_keyboard
            .as_ref()
            .filter(|monitor| monitor.wants_pointer())
        else {
            return;
        };
        let pos = self.manager.pointer_pos();
        monitor.publish_pointer(
            (pos.x, pos.y),
            self.manager.pointer_under(&self.state, self.is_locked()),
        );
    }

    /// Mutter's alive checks (#1035): pongs, ping timeouts and the close
    /// dialog's timers; nothing pings or shows while locked, and the
    /// supervised shell is never pinged.
    fn alive_checks_tick(&mut self) {
        let locked = self.is_locked();
        self.manager.set_shell_pid(self.shell.child_pid());
        self.manager
            .run_alive_checks(&mut self.state, Instant::now(), locked);
        self.queue_close_dialogs();
    }

    /// Hand the manager's close-dialog messages to the shell.
    fn queue_close_dialogs(&mut self) {
        for message in self.manager.take_close_dialogs() {
            self.control.queue_message(message);
        }
    }

    /// Consume the bounded settings cache and evaluate the schedule for
    /// this frame (#339). Native reads stay on the owned GIO worker.
    /// Every wall-clock outcome still consumes monotonic preview expiry.
    fn night_light_tick(&mut self) -> Option<crate::night_light::ColorGains> {
        if self.night_light.poll_settings(Instant::now()) {
            self.manager
                .model_mut()
                .set_night_light(self.night_light.config().clone());
        }
        self.night_light
            .tick_at_system_time(SystemTime::now(), Instant::now())
    }

    /// Render all mapped toplevels stacked at the origin, then send frame
    /// callbacks. While the recovery overlay is visible the background
    /// shifts to a deep red (provisional overlay visual; full overlay
    /// text rendering is deferred) so the shell-absent state is
    /// unmistakable. While locked nothing beneath the lock surface may
    /// show — no windows, no layer-shell chrome (panel, notifications),
    /// no wallpaper — over a dark lock background.
    /// The overview blur to draw this frame with the overview's progress
    /// as its fade, when the overview shows (`shown`) and the shell asked
    /// for it.
    fn overview_blur_frame(&self, shown: bool) -> Option<(OverviewBlur, f32)> {
        let blur = self.overview_blur.filter(|_| shown)?;
        Some((blur, self.overview_motion.progress().clamp(0.0, 1.0) as f32))
    }

    fn render(&mut self) -> Result<(), RuntimeError> {
        #[cfg(feature = "drm")]
        let result = crate::gpu_reset::render_with_recovery(
            self,
            Self::render_frame,
            Self::take_gpu_reset,
            Self::recover_gpu,
        );
        #[cfg(not(feature = "drm"))]
        let result = self.render_frame();
        if result.is_err() {
            // A failed render cannot keep promising a working effect. In
            // particular shader/FBO/copy failures are never a silent no-op.
            self.state
                .protocols
                .background_effects
                .set_blur_supported(false);
            let _ = self.display.flush_clients();
        }
        result
    }

    #[cfg(feature = "drm")]
    fn take_gpu_reset(
        &mut self,
        result: &Result<(), RuntimeError>,
    ) -> Option<crate::gpu_reset::ResetStatus> {
        match &mut self.backend {
            Backend::Drm(drm) => {
                drm.take_gpu_reset(result.as_ref().err().map(runtime_error_is_context_lost))
            }
            Backend::Winit(_) => None,
        }
    }

    /// Replace the renderer and everything made with it. The pending flips
    /// were discarded, so the caller repaints at once (lock-only while
    /// locked).
    #[cfg(feature = "drm")]
    fn recover_gpu(&mut self, status: crate::gpu_reset::ResetStatus) -> Result<(), RuntimeError> {
        let released = self.invalidate_gpu_resources();
        if let Backend::Drm(drm) = &mut self.backend {
            // Every CRTC is reset and every surface made again, those of
            // monitors for lease too.
            if let Some(lease) = self.state.protocols.drm_lease.as_mut() {
                lease.pause();
            }
            drm.recover_gpu(status).map_err(RuntimeError::Dispatch)?;
            if let Some(lease) = self
                .state
                .protocols
                .drm_lease
                .as_mut()
                .filter(|_| drm.active)
            {
                lease.resume();
            }
            let blank =
                crate::buffer_upload::restore_released(drm.renderer_mut(), &self.state, &released);
            if blank > 0 {
                eprintln!(
                    "tuna-compositor: drm: gpu reset: {blank} surfaces stay blank until their clients draw again"
                );
            }
        }
        self.recovery_frame_gate.recovered(self.is_locked());
        self.frame_owed = true;
        send_frame_callbacks_with_tab_hidden(&self.state, &self.manager, &[], &[]);
        Ok(())
    }

    #[cfg(feature = "drm")]
    fn invalidate_gpu_resources(
        &mut self,
    ) -> Vec<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> {
        use crate::buffer_upload::invalidate_tree;
        let mut released = Vec::new();
        self.mipmaps = Default::default();
        self.menu_close = Default::default();
        self.zoom_targets.clear();
        self.manager.size_changes_mut().clear();
        self.manager.window_lifecycle_mut().invalidate_textures();
        self.capture_hdr.clear();
        for toplevel in self.state.toplevels() {
            invalidate_tree(toplevel.wl_surface(), &mut released);
        }
        // Every one, also those the layout leaves out (the top bar under a
        // fullscreen window): they show again without a commit.
        for layer in self.state.layer_surfaces() {
            invalidate_tree(layer.wl_surface(), &mut released);
        }
        if let Some(surface) = self.state.dnd_icon() {
            invalidate_tree(&surface, &mut released);
        }
        for surface in self.state.lock_surfaces() {
            invalidate_tree(&surface, &mut released);
        }
        if let smithay::input::pointer::CursorImageStatus::Surface(surface) =
            &self.state.cursor_image
        {
            invalidate_tree(surface, &mut released);
        }
        for image in self.state.tablet_cursor_images.values() {
            if let smithay::input::pointer::CursorImageStatus::Surface(surface) = image {
                invalidate_tree(surface, &mut released);
            }
        }
        #[cfg(feature = "xwayland")]
        for surface in self.manager.x11_surfaces() {
            invalidate_tree(&surface, &mut released);
        }
        released
    }

    fn render_frame(&mut self) -> Result<(), RuntimeError> {
        crate::grid_trace::event(&self.state, "render_begin", format_args!(""));
        // Free the mipmaps of windows no longer drawn shrunk.
        self.mipmaps.trim();
        let locked = self.recovery_frame_gate.is_locked(self.is_locked());
        #[cfg(feature = "drm")]
        if locked {
            self.performance_trace.cancel();
        }
        let night_gains = self.night_light_tick();
        let show_content = content_visible(locked);
        let lock_ready = locked
            && self
                .state
                .primary_output_name()
                .and_then(|name| self.state.lock_surface_for(&name))
                .is_some();
        let shell_ready = !crate::layer::layer_layout(&self.state).is_empty();
        if greeter_ready_due(self.greeter, shell_ready, self.greeter_ready_sent) {
            // The login screen is up: `tuna-greeter.service` is ready.
            self.greeter_ready_sent = true;
            crate::session_services::notify_ready();
            eprintln!("tuna-compositor: greeter mapped; READY=1");
        }
        // Animation time, so proofs can sample transitions at exact delays.
        let now = self.animation_clock.now();
        if self.animation_clock.is_manual() {
            self.transitions.skip_startup();
        }
        self.wallpaper.set_time(now);
        self.transitions
            .advance(now, locked, lock_ready, shell_ready);
        // An idle shield gone black over the lock activates the screen
        // saver, even after input stopped a manual lock's fade.
        if locked && self.blank_alpha() >= 1.0 {
            self.transitions.idle_shield_lit();
        }
        // The shell reports the screen saver active only once the
        // curtain has landed: gnome-settings-daemon blanks on it.
        self.control
            .set_lock_screen_shown(self.transitions.lock_shown());
        // A manual lock's short lightbox darkens the landed lock screen
        // with the idle shield's black.
        let blank_alpha = self.blank_alpha().max(self.transitions.manual_fade_alpha());
        // While locked the curtain carries the lock surface and its
        // background; it never uncovers content (`show_content`).
        let lock_curtain = self.transitions.curtain().filter(|_| locked);
        let overlay_visible = self.overlay.visible;
        let background = if locked {
            // GNOME's lock screen dims the desktop to 65% (Blur my
            // Shell's pipeline may dim it more); without a picture that
            // is the dimmed primary-color.
            let c = self.desktop_color();
            let k = lock_brightness(self.lock_blur);
            Color32F::new(c.r() * k, c.g() * k, c.b() * k, 1.0)
        } else if overlay_visible {
            Color32F::new(0.20, 0.08, 0.10, 1.0)
        } else {
            self.desktop_color()
        };
        let drawn = self.step_overview_transition();
        self.step_strip_view();
        // The slide first: size changes read this frame's slide offsets.
        self.step_workspace_slide();
        self.step_size_changes();
        let now = self.animation_clock.now();
        if locked || !self.input_settings.motion.allows_fades() {
            self.screenshot_flashes.clear();
        }
        self.screenshot_flashes.expire(now);
        let flashes = self.screenshot_flashes.samples(now);
        let allowed = crate::window_lifecycle::effects_allowed(
            self.control.overview_open(),
            self.shell_swipe.active(),
            self.manager.workspace_slide().running(),
            locked,
        );
        let wellbeing = self.wellbeing_effects.sample(self.animation_clock.now());
        // Shake to find (#1647): the enlarged pointer shrinks after its hold.
        self.cursor
            .shake
            .tick(self.animation_clock.now(), self.input_settings.motion);
        // Hardware outputs take the assigned profile's calibration and, in
        // SDR, Night Light as the CRTC white point (P-DS-03); the renderer
        // tints BT.2100 outputs and those without a white point.
        let tint_needed = self.update_white_points(self.night_light.applied_kelvin());
        let renderer = match &mut self.backend {
            Backend::Winit(backend) => backend.renderer(),
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => drm.renderer_mut(),
        };
        // Before anything is drawn or skipped: this tick's commits reach
        // their textures, and their shm buffers go back to the clients.
        crate::buffer_upload::upload_committed(renderer, &mut self.state);
        self.manager.step_modal_dim(
            now,
            self.input_settings.motion,
            allowed,
            self.input_settings.attach_modal_dialogs,
        );
        crate::window_lifecycle::step_frame(
            &mut self.manager,
            renderer,
            &self.state,
            now,
            self.input_settings.motion,
            allowed,
            crate::minimize::TargetContext {
                right_to_left: self.input_settings.right_to_left,
                dash_visible: self.control.overview_open(),
            },
        );
        self.menu_close.step(
            renderer,
            &self.state,
            now,
            self.input_settings.motion,
            allowed,
            self.greeter,
        );
        // The tint program is compiled once per renderer and cached;
        // a compile failure draws this frame untinted.
        let night_tint = crate::wellbeing_effects::FrameColor::new(
            renderer,
            wellbeing,
            night_gains.filter(|_| tint_needed),
        );
        // On outputs without a CRTC white point, the pointer cursor and
        // locate ripples take Night Light's gains without wellbeing effects.
        let cursor_night_tint = crate::wellbeing_effects::FrameColor::night_light(
            renderer,
            night_gains.filter(|_| tint_needed),
        );
        // Outputs whose CRTC carries the white point draw untinted.
        #[cfg(feature = "drm")]
        let plain_tint = match night_gains {
            Some(_) => crate::wellbeing_effects::FrameColor::new(renderer, wellbeing, None),
            None => night_tint.clone(),
        };
        let overview = (show_content && !overlay_visible && drawn).then(|| self.overview_layout());
        let overview_blur = self.overview_blur_frame(overview.is_some());
        let lock_blur = self.lock_blur.map(|blur| (blur.sigma, blur.brightness));
        // While search shows results, the workspace view steps aside.
        let cards = overview
            .as_ref()
            .filter(|_| !self.overview_motion.search_covers());
        // GNOME's tile preview while a dragged window is over a snap edge.
        let tile = (show_content && overview.is_none())
            .then(|| self.manager.tile_preview(&self.state))
            .flatten();
        let tile = self.animated_tile_preview(tile);
        let accent = self.wallpaper.accent();
        let mut decor_global = cards
            .map(|layout| overview_decor(layout, accent))
            .unwrap_or_default();
        let background = if overview.is_some() {
            OVERVIEW_BACKGROUND
        } else {
            background
        };
        let show_paper = show_content && !overlay_visible && overview.is_none();
        let slides = if show_paper {
            self.manager.slide_pages()
        } else {
            Vec::new()
        };
        decor_global.push(slide_gap_decor(&slides));
        #[cfg(feature = "drm")]
        let overview_requested = self.control.overview_open();
        #[cfg(feature = "drm")]
        let timing_roots = {
            let mut roots = crate::frame_timing::frame_roots(&self.state, &self.manager);
            // Cursor refresh obligations are output-local: only visible cursor
            // geometry below joins that output's drawn/timing roots.
            if let smithay::input::pointer::CursorImageStatus::Surface(surface) =
                &self.state.cursor_image
            {
                roots.retain(|root| root != surface);
            }
            roots
        };
        let desktop = self.background_desktop();
        let bell = self.bell_frame();
        // Window clones (overview, switcher) and casts show windows the
        // scene hides: their frame callbacks keep full rate then.
        let clones_shown =
            overview.is_some() || !self.switcher_thumbnails.is_empty() || !self.casts.is_empty();
        // Mutter's suspend state (#503): a window this frame is about to
        // show (a workspace slide or the overview starting, unminimized,
        // unlocked) resumes before the frame draws it. Culling is the
        // last frame's; the update after drawing catches what it changed.
        let shown = shown_ids(&self.manager, &self.frame_costs, clones_shown, locked);
        self.manager.update_suspended(&shown, Instant::now());
        // The pointer is the compositor's to draw (#342): hidden while
        // blanked, and while locked until a lock surface is up to point
        // at (#1879). While an InputCapture session holds the input the
        // pointer is on the other machine, so it is hidden here too
        // (#1040).
        let cursor_shown = pointer_drawn(
            locked,
            self.state.has_lock_surfaces(),
            blank_alpha,
            self.input_capture.is_capturing(),
        ) && (!self.touch.hides_pointer() || self.state.tablet_cursor.is_some());
        // A pending app launch shows the busy cursor (#1193).
        let busy = self.state.startup.pending(Instant::now());
        let (cursor_what, cursor_pos_override) = frame_pointer(
            &self.state,
            &self.manager,
            locked,
            cursor_shown,
            busy,
            self.input_aids.gesture_active(),
        );
        let cursor_now = self.animation_clock.now();
        // Hidden windows' frame callbacks wait for the hidden beat; by
        // themselves they never make an unchanged output repaint. While
        // locked every window is hidden (#1122).
        let throttled = throttled_surfaces(&self.state, &hidden_surfaces(&self.manager, &shown));
        // DisplayConfig PowerSaveMode (#355): the scene advanced above as
        // Mutter's stage does, but nothing is scanned out; frames complete
        // on the slow dummy page flip instead.
        if !self.power_save.is_on() {
            #[cfg(feature = "drm")]
            self.performance_trace.cancel();
            self.power_save_frame_beat(&throttled);
            crate::grid_trace::event(&self.state, "render_end", format_args!("reason=power_save"));
            return Ok(());
        }
        // Screen magnifier (#349): this frame's tracking points; the
        // offscreen textures go away while it is off.
        let zoom_inputs = self.magnifier_inputs();
        if !self.magnifier.config().active() {
            self.zoom_targets.clear();
        }
        let queued = match &mut self.backend {
            Backend::Winit(backend) => {
                crate::grid_trace::event(&self.state, "nested_repaint_begin", format_args!(""));
                let colors =
                    crate::color_render::ColorFrame::new(backend.renderer(), &mut self.state, None);
                backend.window().set_cursor_visible(false);
                let size = backend.window_size();
                let age = self.winit_age;
                let mut presented: PresentedFrame = None;
                {
                    crate::grid_trace::event(&self.state, "nested_bind_begin", format_args!(""));
                    let bound = backend.bind();
                    crate::grid_trace::event(
                        &self.state,
                        "nested_bind_end",
                        format_args!("ok={}", bound.is_ok()),
                    );
                    let (renderer, mut framebuffer) = bound.map_err(runtime_swap_buffers_error)?;
                    let view = View {
                        offset: (0, 0),
                        scale: self.scale,
                    };
                    let lock_surface = locked
                        .then(|| self.state.primary_output_name())
                        .flatten()
                        .and_then(|name| self.state.lock_surface_for(&name));
                    let mut elements = scene_elements(
                        renderer,
                        &self.manager,
                        &mut self.mipmaps,
                        &self.menu_close,
                        &self.state,
                        view,
                        show_content,
                        overview.as_ref(),
                        lock_surface
                            .as_ref()
                            .zip(lock_curtain)
                            .map(|(surface, curtain)| (surface, curtain, size.h)),
                        tile.as_ref()
                            .and_then(|(id, _)| self.manager.surface_of(*id))
                            .as_ref(),
                        Ghosts::Drawn,
                        &HashSet::new(),
                    );
                    if let Some((_, rect)) = tile {
                        elements.tile = tile_elements(rect, view, accent);
                    }
                    if overview.is_none() && show_content {
                        elements.tile.extend(tab_indicator_elements(
                            &self.manager,
                            view,
                            accent,
                            &HashSet::new(),
                        ));
                        elements.tile.extend(focus_ring_elements(
                            &self.manager,
                            &self.state,
                            view,
                            accent,
                            &HashSet::new(),
                        ));
                    }
                    elements.top = switcher_elements(
                        renderer,
                        &mut self.mipmaps,
                        &self.state,
                        &self.manager,
                        view,
                        &self.switcher_thumbnails,
                        &HashSet::new(),
                    );
                    if !locked {
                        elements.top.extend(
                            dnd_icon_elements(
                                renderer,
                                &self.state,
                                view,
                                self.manager.client_dnd_pos(&self.state),
                            )
                            .into_iter()
                            .map(crate::scaled_surface::ScaledSurface::flat),
                        );
                    }
                    elements.flashes = screenshot_flash_elements(&flashes, view);
                    install_bell(&mut elements, view, bell, desktop);
                    let decor = decor_for_output(&decor_global, view, size);
                    let previews = preview_elements(
                        renderer,
                        &mut self.mipmaps,
                        &self.manager,
                        view,
                        cards,
                        &HashSet::new(),
                    );
                    elements.blur_clones(&self.state, &previews, view.scale);
                    let paper = backdrop(
                        &mut self.wallpaper,
                        renderer,
                        background_geometry(size, view, desktop),
                        view,
                        show_paper,
                        &paper_offsets(&slides, view),
                        cards,
                        lock_curtain,
                        lock_blur,
                        overview_blur,
                    );
                    elements.use_stills(
                        &mut self.wallpaper,
                        renderer,
                        &self.state.protocols.background_effects,
                        StillOutput {
                            name: "tuna-0",
                            size,
                            scale: view.scale,
                            paper: show_paper,
                        },
                    );
                    elements.effects = self.transitions.overlay(
                        renderer,
                        &mut self.wallpaper,
                        view,
                        size,
                        background_geometry(size, view, desktop),
                        None,
                        locked,
                        lock_blur,
                    );
                    let cursor = self.cursor.elements(
                        renderer,
                        &cursor_what,
                        cursor_pos_override.unwrap_or_else(|| self.manager.pointer_pos()),
                        Rectangle::from_size(size.to_f64().to_logical(view.scale).to_i32_round()),
                        view.scale,
                        cursor_now,
                        accent,
                    );
                    // Screen magnifier (#349): the zoom region drawn
                    // over this output, locked or not.
                    let zoom_plan = self.magnifier.plan_for(
                        crate::magnifier::OutputFrame {
                            name: "tuna-0",
                            size: (size.w, size.h),
                            scale: view.scale,
                            offset: (0, 0),
                        },
                        zoom_inputs,
                        accent,
                    );
                    let presented_cursor = crate::cursor::presented_surface(
                        &cursor,
                        &cursor_what,
                        view.scale,
                        Rectangle::from_size(size),
                    );
                    use crate::native_repaint::{Cover, FrameSignature, Tracked};
                    // Tracked damage, like the native path: one damage
                    // computation over front-to-back passes, then draw
                    // and submit only that region. An unchanged
                    // signature submits nothing, so idle clients keep
                    // their cadence instead of repainting every tick.
                    let [cursor_images, cursor_surface] =
                        crate::cursor::tracked(&cursor, view.scale, Rectangle::from_size(size));
                    let cover = Cover::new(&elements.elements, view.scale);
                    let passes = [
                        Tracked::pass(&paper, 1.0),
                        Tracked::pass(&previews, view.scale),
                        // A live blur reads what lies under the windows in
                        // front of it, so with one in the frame nothing is
                        // culled (#503's cover only when none does).
                        if !elements.blurs_live() {
                            Tracked::covered_pass(&elements.elements, view.scale, &cover)
                        } else {
                            Tracked::pass(&elements.elements, view.scale)
                        },
                        Tracked::pass(&elements.blur_markers, 1.0),
                        Tracked::pass(&elements.tile, 1.0),
                        Tracked::pass(&elements.top, view.scale),
                        elements
                            .bell
                            .iter()
                            .rev()
                            .map(|(_, e)| Tracked::new(e, 1.0))
                            .collect(),
                        elements
                            .snapshots
                            .iter()
                            .rev()
                            .map(|(_, e, _)| Tracked::new(e, 1.0))
                            .collect(),
                        Tracked::pass(&elements.flashes, 1.0),
                        Tracked::pass(&elements.effects.textures, 1.0),
                        Tracked::pass(&elements.effects.solids, 1.0),
                        cursor_images,
                        cursor_surface,
                    ];
                    let signature = FrameSignature {
                        size: (size.w, size.h),
                        location: (0, 0),
                        scale: view.scale,
                        transform: 0,
                        locked,
                        background,
                        blank_alpha,
                        accent,
                        decor: decor.clone(),
                        under_tile: elements.under_tile(),
                        dimmed: elements.dimmed(&previews),
                        effects: self
                            .night_light
                            .effect_bits()
                            .into_iter()
                            .chain([self.manager.round_corner_generation()])
                            .chain(wellbeing.bits())
                            .chain(zoom_plan.iter().flat_map(|plan| plan.signature_bits()))
                            .collect(),
                        groups: FrameSignature::groups(&passes, Rectangle::from_size(size)),
                    };
                    let mut roots: Vec<_> =
                        crate::frame_timing::drawn_roots(&self.state, &self.manager, locked)
                            .into_iter()
                            .map(|(surface, _)| surface)
                            .collect();
                    roots.extend(lock_surface.clone());
                    roots.extend(presented_cursor.clone());
                    let timing = crate::frame_timing::pending_callbacks(&roots);
                    // Proof harnesses drive time manually and count
                    // presented frames for liveness; a manually-stepped
                    // clock presents every tick, like before.
                    let present = self.animation_clock.is_manual()
                        || crate::native_repaint::needs_repaint(
                            self.winit_signature.as_ref(),
                            &signature,
                            timing,
                        );
                    let reset = self
                        .winit_signature
                        .as_ref()
                        .is_none_or(|old| !signature.same_global_drawing(old));
                    if reset {
                        self.winit_tracker = None;
                    }
                    crate::grid_trace::event(
                        &self.state,
                        "nested_repaint_decision",
                        format_args!("present={present} pending_callbacks={timing} reset={reset}"),
                    );
                    if present {
                        let tracker = self.winit_tracker.get_or_insert_with(|| {
                            smithay::backend::renderer::damage::OutputDamageTracker::new(
                                size,
                                1.0,
                                Transform::Normal,
                            )
                        });
                        let frame_age = if reset { 0 } else { age };
                        let damage =
                            crate::native_repaint::damage_region(tracker, frame_age, &passes)
                                .map_err(|e| RuntimeError::Dispatch(e.to_string()))?;
                        let beneath = elements.beneath_blurs(
                            &mut self.winit_beneath,
                            &passes,
                            frame_age,
                            crate::blur_beneath::Output {
                                size,
                                transform: Transform::Normal,
                                scale: view.scale,
                            },
                            renderer,
                        );
                        // A magnified frame repaints whole: any change
                        // moves under the zoom.
                        let damage = if zoom_plan.is_some() {
                            elements.retain_blurs(&[]);
                            vec![Rectangle::from_size(size)]
                        } else {
                            elements.retain_blurs(&beneath);
                            elements.blur_damage(damage, Rectangle::from_size(size), &beneath)
                        };
                        self.winit_signature = Some(signature);
                        let zoom_program = zoom_plan
                            .as_ref()
                            .filter(|plan| !plan.effects.identity)
                            .and_then(|_| crate::magnifier::effects_program(renderer));
                        let zoomed = match zoom_plan.as_ref() {
                            Some(plan) => Some(zoom_passes(
                                renderer,
                                &mut self.zoom_targets,
                                &mut self.cursor,
                                "tuna-0",
                                plan,
                                &cursor_what,
                                view.scale,
                                cursor_now,
                                &cursor,
                                cursor_night_tint.as_ref(),
                                |frame, damage| {
                                    draw_scene(
                                        frame,
                                        background,
                                        &paper,
                                        &elements,
                                        Target {
                                            output: Rectangle::from_size(size),
                                            damage,
                                            scale: view.scale,
                                            blank_alpha,
                                            tint: night_tint.as_ref(),
                                            colors: &colors,
                                            opaque: false,
                                        },
                                        &decor,
                                        &previews,
                                    )
                                },
                            )?),
                            None => None,
                        };
                        // The winit EGL surface presents bottom-up (see the
                        // Y-flip in the backend's own damage path), so the
                        // output transform mirrors vertically; placements
                        // stay top-down.
                        let mut frame = renderer
                            .render(&mut framebuffer, size, Transform::Flipped180)
                            .map_err(runtime_gles_error)?;
                        if !admit_background_blur(
                            &mut frame,
                            &mut self.state.protocols.background_effects,
                            &self.wake,
                        ) {
                            elements.clear_blur();
                        }
                        let drew = match (zoom_plan.as_ref(), zoomed) {
                            (Some(plan), Some((scene, zoom, drew))) => {
                                crate::magnifier::present(
                                    &mut frame,
                                    &scene,
                                    &zoom,
                                    plan,
                                    zoom_program.as_ref(),
                                    Some((&cursor, view.scale)),
                                    cursor_night_tint.as_ref(),
                                )
                                .map_err(runtime_gles_error)?;
                                drew
                            }
                            _ => {
                                let drew = draw_scene(
                                    &mut frame,
                                    background,
                                    &paper,
                                    &elements,
                                    Target {
                                        output: Rectangle::from_size(size),
                                        damage: &damage,
                                        scale: view.scale,
                                        blank_alpha,
                                        tint: night_tint.as_ref(),
                                        colors: &colors,
                                        opaque: false,
                                    },
                                    &decor,
                                    &previews,
                                )?;
                                crate::cursor::draw(
                                    &mut frame,
                                    &cursor,
                                    view.scale,
                                    &damage,
                                    cursor_night_tint.as_ref(),
                                )
                                .map_err(runtime_gles_error)?;
                                drew
                            }
                        };
                        crate::grid_trace::event(
                            &self.state,
                            "nested_finish_begin",
                            format_args!(""),
                        );
                        self.blur_sources
                            .drew("tuna-0", elements.blur_sources(Rectangle::from_size(size)));
                        let finished = frame.finish();
                        crate::grid_trace::event(
                            &self.state,
                            "nested_finish_end",
                            format_args!("ok={}", finished.is_ok()),
                        );
                        let _ = finished.map_err(runtime_gles_error)?;
                        let content_roots = roots.len()
                            - usize::from(lock_surface.is_some())
                            - usize::from(presented_cursor.is_some());
                        let cost = FrameCost::new(&drew, &elements.owners, &damage, size)
                            .with_roots(locked, lock_surface.is_some(), content_roots);
                        presented = Some((damage, cost, presented_cursor));
                    }
                }
                if let Some((damage, drawn, presented_cursor)) = presented {
                    self.frame_costs.insert("winit".to_owned(), drawn);
                    send_surface_scales(&self.state, &self.manager);
                    // Unknown until the swap succeeds: a failed one leaves
                    // the back buffer's contents unknown.
                    self.winit_age = 0;
                    crate::grid_trace::event(&self.state, "nested_submit_begin", format_args!(""));
                    let submitted = backend.submit(Some(&damage));
                    crate::grid_trace::event(
                        &self.state,
                        "nested_submit_end",
                        format_args!("ok={}", submitted.is_ok()),
                    );
                    submitted.map_err(|e| RuntimeError::Dispatch(e.to_string()))?;
                    self.winit_age = backend.buffer_age().unwrap_or(0);
                    if let Some(surface) = &presented_cursor {
                        crate::cursor::Cursor::frame_done(
                            &crate::cursor::Pointer::Surface(surface.clone()),
                            cursor_now,
                        );
                    }
                    // The host took the frame: presentation feedback,
                    // fifo barriers and commit timers (#89).
                    crate::frame_timing::present_nested_frame_with_cursor(
                        &mut self.state,
                        &self.manager,
                        locked,
                        self.stats.frames,
                        presented_cursor,
                    );
                    self.stats.frames += 1;
                    true
                } else {
                    crate::grid_trace::event(
                        &self.state,
                        "nested_repaint_skipped",
                        format_args!("reason=no_repaint_required"),
                    );
                    false
                }
            }
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => {
                if !drm.scanout_ready() {
                    self.performance_trace.cancel();
                    return Ok(());
                }
                let pointer = drm.pointer();
                let varying = drm.varying();
                let crate::drm::DrmBackend {
                    renderer,
                    outputs,
                    reset_monitor,
                    reset_injection,
                    pending_gpu_reset,
                    gbm,
                    ..
                } = &mut **drm;
                let renderer = renderer
                    .as_mut()
                    .expect("DRM renderer is unavailable during GPU recovery");
                let lit = |name: &str| outputs.iter().any(|o| o.enabled && o.name == name);
                self.wallpaper.keep_still_outputs(lit);
                // What each output's frame draws, for presentation
                // feedback at its page flip (#89): a surface belongs to
                // the output under its center, else the primary.
                let drawn = crate::frame_timing::drawn_roots(&self.state, &self.manager, locked);
                // Clones and switched-off outputs own no surface: what a
                // mirrored logical monitor draws presents on its leader.
                let rects: Vec<Rectangle<i32, Logical>> = outputs
                    .iter()
                    .map(|o| {
                        if o.is_leader() {
                            Rectangle::new(o.loc.into(), o.logical_size().into())
                        } else {
                            Rectangle::default()
                        }
                    })
                    .collect();
                // Mirrored outputs composite the pointer: one plane cannot
                // show it on every clone (#1931).
                let mirrored: Vec<bool> = outputs
                    .iter()
                    .map(|out| {
                        out.mirror_of.is_some()
                            || outputs.iter().any(|other| {
                                other.enabled
                                    && other.mirror_of.as_deref() == Some(out.name.as_str())
                            })
                    })
                    .collect();
                let owner = |at: &smithay::utils::Point<i32, Logical>| {
                    rects.iter().position(|r| r.contains(*at)).unwrap_or(0)
                };
                // What clients are owed counts per output: a frame request
                // repaints the output drawing its surface, not every one.
                let mut drawn_anywhere: Vec<_> =
                    drawn.iter().map(|(surface, _)| surface.clone()).collect();
                if locked {
                    drawn_anywhere.extend(self.state.lock_surfaces());
                }
                let refresh_work = crate::frame_timing::RefreshWork {
                    roots: &timing_roots,
                    drawn: &drawn_anywhere,
                    throttled: &throttled,
                    varying: &varying,
                };
                let mut queued = false;
                let mut timing_skipped = false;
                let skip_timing = self.skip_timing_flips && !self.animation_clock.is_manual();
                let mut owed = false;
                for (index, out) in outputs.iter_mut().enumerate() {
                    // Display-paced: one frame in flight per output; a
                    // switched-off CRTC gets none (#340). Its flip lets
                    // the next render look again.
                    if out.pending || !out.enabled {
                        owed |= out.pending && out.enabled;
                        continue;
                    }
                    // A device that flipped at once waits for the display
                    // rate (#1542); `producer_wake` wakes the loop then.
                    let render_now = Instant::now();
                    if out.paced_until.is_some_and(|due| due > render_now) {
                        owed = true;
                        continue;
                    }
                    out.paced_until = None;
                    out.render_started = Some(render_now);
                    let size = out.size;
                    let hdr = out.color_mode == crate::display_config::ColorMode::Bt2100;
                    self.zoom_targets.set_hdr(&out.name, hdr);
                    let sdr_gain = (hdr && crate::orientation::is_builtin_panel(&out.name))
                        .then(crate::hdr_brightness::current)
                        .flatten();
                    if let Some(buffer) = out.hdr_buffer.as_mut() {
                        buffer.sdr_gain = sdr_gain;
                    }
                    let colors = if hdr {
                        let buffer = out
                            .hdr_buffer
                            .as_ref()
                            .expect("HDR admission requires FP16 target");
                        crate::color_render::ColorFrame::for_target(
                            renderer,
                            &mut self.state,
                            buffer.blending.clone(),
                        )
                    } else {
                        crate::color_render::ColorFrame::new(
                            renderer,
                            &mut self.state,
                            Some(&out.name),
                        )
                    };
                    // BT.2100 outputs blend in gamma-2.2 extended sRGB and
                    // apply Night Light, cursor included, in linear light
                    // during HdrBuffer::present_with_night_light, never in
                    // draw_scene.
                    let (output_tint, cursor_tint) = if hdr {
                        (plain_tint.as_ref(), None)
                    } else if out.tint_fallback {
                        (night_tint.as_ref(), cursor_night_tint.as_ref())
                    } else {
                        (plain_tint.as_ref(), None)
                    };
                    // Per-output scale from GNOME's monitors.xml (#59).
                    let view = View {
                        offset: out.loc,
                        scale: out.scale,
                    };
                    let lock_surface = locked
                        .then(|| self.state.lock_surface_for(out.logical_name()))
                        .flatten();
                    // Rotation (#345): the tracker holds the output
                    // transform while Smithay renders inverted (see
                    // `orientation::render_transform`); layout, damage
                    // and the wallpaper all work in the pre-transform
                    // frame, whose physical size swaps at 90°/270°.
                    let output_transform = crate::orientation::smithay_transform(out.transform);
                    let logical = output_transform.transform_size(size);
                    let mut elements = scene_elements(
                        renderer,
                        &self.manager,
                        &mut self.mipmaps,
                        &self.menu_close,
                        &self.state,
                        view,
                        show_content,
                        overview.as_ref(),
                        lock_surface
                            .as_ref()
                            .zip(lock_curtain)
                            .map(|(surface, curtain)| (surface, curtain, logical.h)),
                        tile.as_ref()
                            .and_then(|(id, _)| self.manager.surface_of(*id))
                            .as_ref(),
                        Ghosts::Drawn,
                        &HashSet::new(),
                    );
                    if let Some((_, rect)) = tile {
                        elements.tile = tile_elements(rect, view, accent);
                    }
                    if overview.is_none() && show_content {
                        elements.tile.extend(tab_indicator_elements(
                            &self.manager,
                            view,
                            accent,
                            &HashSet::new(),
                        ));
                        elements.tile.extend(focus_ring_elements(
                            &self.manager,
                            &self.state,
                            view,
                            accent,
                            &HashSet::new(),
                        ));
                    }
                    elements.top = switcher_elements(
                        renderer,
                        &mut self.mipmaps,
                        &self.state,
                        &self.manager,
                        view,
                        &self.switcher_thumbnails,
                        &HashSet::new(),
                    );
                    if !locked {
                        elements.top.extend(
                            dnd_icon_elements(
                                renderer,
                                &self.state,
                                view,
                                self.manager.client_dnd_pos(&self.state),
                            )
                            .into_iter()
                            .map(crate::scaled_surface::ScaledSurface::flat),
                        );
                    }
                    elements.flashes = screenshot_flash_elements(&flashes, view);
                    install_bell(&mut elements, view, bell, desktop);
                    let decor = decor_for_output(&decor_global, view, logical);
                    let previews = preview_elements(
                        renderer,
                        &mut self.mipmaps,
                        &self.manager,
                        view,
                        cards,
                        &HashSet::new(),
                    );
                    elements.blur_clones(&self.state, &previews, view.scale);
                    let paper = backdrop(
                        &mut self.wallpaper,
                        renderer,
                        background_geometry(logical, view, desktop),
                        view,
                        show_paper,
                        &paper_offsets(&slides, view),
                        cards,
                        lock_curtain,
                        lock_blur,
                        overview_blur,
                    );
                    elements.use_stills(
                        &mut self.wallpaper,
                        renderer,
                        &self.state.protocols.background_effects,
                        StillOutput {
                            name: &out.name,
                            size: logical,
                            scale: view.scale,
                            paper: show_paper,
                        },
                    );
                    elements.effects = self.transitions.overlay(
                        renderer,
                        &mut self.wallpaper,
                        view,
                        logical,
                        background_geometry(logical, view, desktop),
                        Some(out.name.as_str()),
                        locked,
                        lock_blur,
                    );
                    let mut cursor = self.cursor.elements(
                        renderer,
                        &cursor_what,
                        cursor_pos_override.unwrap_or(pointer),
                        Rectangle::new(out.loc.into(), out.logical_size().into()),
                        out.scale,
                        cursor_now,
                        accent,
                    );
                    // Screen magnifier (#349): this output's zoom
                    // region, in the pre-transform frame.
                    let zoom_plan = self.magnifier.plan_for(
                        crate::magnifier::OutputFrame {
                            name: &out.name,
                            size: (logical.w, logical.h),
                            scale: out.scale,
                            offset: out.loc,
                        },
                        zoom_inputs,
                        accent,
                    );
                    // The cursor plane shows the pointer (#1931): the frame
                    // leaves the sprite out, so a pure move changes nothing
                    // in it and queues no flip.
                    let output = Rectangle::new(out.loc.into(), out.logical_size().into());
                    if let Some(plane) = &mut out.cursor_plane {
                        let magnification = self.cursor.shake.magnification(cursor_now);
                        let candidate = crate::drm::cursor_plane::Candidate {
                            output,
                            crtc_lit: out.last_frame.is_some(),
                            over_output: output.to_f64().contains(pointer),
                            locked,
                            tablet_tool: cursor_pos_override.is_some(),
                            image: self.cursor.plane_image(&cursor_what, out.scale),
                            magnification,
                            magnifier: zoom_plan.is_some(),
                            hdr,
                            tinted: cursor_tint.is_some(),
                            scale: out.scale,
                            transform: out.transform,
                            mirrored: mirrored[index],
                        };
                        let drawn =
                            cursor.sprite_visible(view.scale, Rectangle::from_size(logical));
                        if plane.present(&candidate, pointer, drawn) {
                            cursor.remove_sprite();
                        }
                    }
                    use crate::native_repaint::{Cover, FrameSignature};
                    let [cursor_images, cursor_surface] =
                        crate::cursor::tracked(&cursor, view.scale, Rectangle::from_size(logical));
                    // Which of `passes` holds the windows and layers.
                    const SCENE_PASS: usize = 2;
                    let signature = {
                        // Windows and layers damage only what shows (#503).
                        let cover = Cover::new(&elements.elements, view.scale);
                        // Bottom to top, each pass at the scale it draws with.
                        let passes = scene_passes(
                            &paper,
                            &previews,
                            &elements,
                            &cover,
                            &cursor_images,
                            &cursor_surface,
                            view.scale,
                        );
                        FrameSignature {
                            size: (size.w, size.h),
                            location: out.loc,
                            scale: out.scale,
                            transform: out.transform,
                            locked,
                            background,
                            blank_alpha,
                            accent,
                            decor: decor.clone(),
                            under_tile: elements.under_tile(),
                            dimmed: elements.dimmed(&previews),
                            // Night Light gains: a temperature step
                            // repaints, an unchanged filter sleeps.
                            effects: self
                                .night_light
                                .effect_bits()
                                .into_iter()
                                // A calibration session suspends the
                                // renderer's Night Light on its output alone.
                                .chain([u32::from(out.tint_fallback)])
                                // A brightness step repaints in HDR mode.
                                .chain(sdr_gain.map(f32::to_bits))
                                .chain([self.manager.round_corner_generation()])
                                .chain(wellbeing.bits())
                                .chain(zoom_plan.iter().flat_map(|plan| plan.signature_bits()))
                                .collect(),
                            groups: FrameSignature::groups(&passes, Rectangle::from_size(logical)),
                        }
                    };
                    let presented_cursor = crate::cursor::presented_surface(
                        &cursor,
                        &cursor_what,
                        view.scale,
                        Rectangle::from_size(logical),
                    );
                    let mine: Vec<_> = drawn
                        .iter()
                        .filter(|(_, at)| owner(at) == index)
                        .map(|(surface, _)| surface.clone())
                        .chain(lock_surface.clone())
                        .chain(presented_cursor.clone())
                        .collect();
                    let timing_work = refresh_work.owed_by(&mine, index == 0);
                    if !crate::native_repaint::needs_repaint(
                        out.last_frame.as_ref(),
                        &signature,
                        timing_work,
                    ) {
                        // This very image is on screen already.
                        if let Some(plane) = &mut out.cursor_plane {
                            plane.scanned_out();
                        }
                        continue;
                    }
                    // Timing-only frame (#1180): same image, callbacks or
                    // barriers owed, no presentation feedback asked. Skip
                    // the flip, as Mutter's IDLE frame does; the timing
                    // beat dispatches the callbacks.
                    if crate::native_repaint::skips_flip(
                        skip_timing,
                        out.last_frame.as_ref(),
                        &signature,
                        crate::frame_timing::pending_presentation(&mine),
                    ) {
                        timing_skipped = true;
                        if let Some(plane) = &mut out.cursor_plane {
                            plane.scanned_out();
                        }
                        continue;
                    }
                    // What the clients this frame shows get at its page flip.
                    let take_flip = |output: &smithay::output::Output| {
                        let feedback = crate::frame_timing::take_feedback(&mine, output);
                        let mut callback_roots: Vec<_> = mine
                            .iter()
                            .filter(|root| !throttled.contains(root))
                            .cloned()
                            .collect();
                        if index == 0 {
                            for root in &timing_roots {
                                if !throttled.contains(root)
                                    && !drawn_anywhere.contains(root)
                                    && !callback_roots.contains(root)
                                {
                                    callback_roots.push(root.clone());
                                }
                            }
                        }
                        let callbacks = crate::frame_timing::take_frame_callbacks(&callback_roots);
                        crate::frame_timing::QueuedFlip {
                            feedback,
                            callbacks,
                            tearing: false,
                        }
                    };
                    // Before the frame is tested or queued: its commit
                    // carries the change (#2659).
                    if out.vrr.is_some() {
                        let window = crate::drm::vrr::sole_window(
                            &elements.elements,
                            &elements.owners,
                            view.scale,
                            Rectangle::from_size(logical),
                        )
                        .filter(|id| self.manager.is_fullscreen(*id));
                        out.vrr_frame(zoom_plan.is_some(), &signature, SCENE_PASS, window);
                    }
                    // One opaque client buffer is all there is to show (#1045):
                    // the plane reads it itself.
                    let client_frame = out.client_frame(
                        gbm,
                        renderer,
                        zoom_plan.is_some(),
                        output_tint.is_some(),
                        crate::drm::direct_scanout::SceneView {
                            signature: &signature,
                            pass: SCENE_PASS,
                            elements: &elements.elements,
                            scale: view.scale,
                            colors: &colors,
                            roots: &mine,
                        },
                    );
                    if let Some(client) = client_frame {
                        // No GLES frame frees the textures of buffers the
                        // clients destroyed meanwhile.
                        if let Err(e) = renderer.cleanup_texture_cache() {
                            eprintln!("tuna-compositor: drm: texture cache: {e}");
                        }
                        let cost = FrameCost::scanned_out(client.index, &elements.owners, size);
                        let format = client.format;
                        let flip = take_flip(&out.output);
                        let wanted = crate::drm::async_flip::choose(
                            self.state.protocols.tearing_control.is_some(),
                            crate::tearing_control::hint_of_element(&mine, &client.element),
                        );
                        let used = match crate::drm::async_flip::queue(
                            out.surface_mut(),
                            wanted,
                            client.fb,
                            client.buffer,
                            flip,
                        ) {
                            Ok(used) => used,
                            Err(e) => {
                                // Composite the frame instead.
                                if let Some(direct) = &mut out.direct_scanout {
                                    direct.commit_failed(format, &e);
                                }
                                out.vrr_commit_failed(&e.to_string());
                                out.last_frame = None;
                                out.damage_tracker = None;
                                owed = true;
                                let mut probe = crate::gpu_reset::RendererResetProbe::new(
                                    renderer,
                                    reset_injection,
                                );
                                if let Some(status) = reset_monitor.after_error(
                                    crate::gpu_reset::error_is_context_lost(&e),
                                    &mut probe,
                                ) {
                                    *pending_gpu_reset = Some(status);
                                    break;
                                }
                                continue;
                            }
                        };
                        if let Some(direct) = &mut out.direct_scanout {
                            direct.queued(true);
                            direct.flipped(wanted, used);
                        }
                        if let Some(overlays) = &mut out.overlay_planes {
                            overlays.direct_scanout();
                        }
                        out.vrr_queued(&mine);
                        out.trace_wake_submission();
                        out.pending = true;
                        out.scanout_lock.queued(locked);
                        out.last_frame = Some(signature);
                        let content_roots = mine.len() - usize::from(presented_cursor.is_some());
                        self.frame_costs.insert(
                            out.name.clone(),
                            cost.with_roots(locked, false, content_roots),
                        );
                        if index == 0 {
                            self.performance_trace.queued(
                                Duration::from(self.state.presentation_now()),
                                crate::performance_trace::CardReadiness {
                                    expected: (!overview_requested && overview.is_none())
                                        .then_some(0),
                                    rendered: 0,
                                    cached: self.wallpaper.card_counts().0,
                                    pending: self.wallpaper.card_counts().1,
                                },
                            );
                        }
                        queued = true;
                        continue;
                    }
                    // Account for changes since this particular swapchain buffer
                    // was submitted, including intervening frames.
                    let (mut dmabuf, age) = match out.surface_mut().next_buffer() {
                        Ok(buffer) => buffer,
                        Err(e) => {
                            eprintln!("tuna-compositor: drm: next_buffer {}: {e}", out.name);
                            let mut probe = crate::gpu_reset::RendererResetProbe::new(
                                renderer,
                                reset_injection,
                            );
                            if let Some(status) = reset_monitor.after_error(
                                crate::gpu_reset::error_is_context_lost(&e),
                                &mut probe,
                            ) {
                                *pending_gpu_reset = Some(status);
                                break;
                            }
                            continue;
                        }
                    };
                    let overlay_plan = out.overlay_planes_frame(
                        gbm,
                        renderer,
                        zoom_plan.is_some(),
                        output_tint.is_some(),
                        &signature,
                        SCENE_PASS,
                        &elements.elements,
                        view.scale,
                        &colors,
                        &elements.blur,
                    );
                    let placed_owners = apply_overlay_plan(
                        overlay_plan.as_ref().map_or(&[], |plan| &plan.placed),
                        &mut elements,
                    );
                    let reset = out
                        .last_frame
                        .as_ref()
                        .is_none_or(|old| !signature.same_global_drawing(old))
                        // A client's buffer is on screen: no swapchain
                        // buffer's age counts from it.
                        || out.direct_scanout.as_ref().is_some_and(|d| d.active());
                    if reset {
                        out.damage_tracker = None;
                    }
                    // A transform change resets the tracker through the
                    // signature above; the tracker holds the output
                    // transform while the frame renders inverted.
                    let tracker = out.damage_tracker.get_or_insert_with(|| {
                        smithay::backend::renderer::damage::OutputDamageTracker::new(
                            size,
                            1.0,
                            output_transform,
                        )
                    });
                    let frame_age = if reset { 0 } else { usize::from(age) };
                    let (damage, beneath) = {
                        let primary_cover = Cover::new(&elements.elements, view.scale);
                        let primary_passes = scene_passes(
                            &paper,
                            &previews,
                            &elements,
                            &primary_cover,
                            &cursor_images,
                            &cursor_surface,
                            view.scale,
                        );
                        let damage = crate::native_repaint::damage_region(
                            tracker,
                            frame_age,
                            &primary_passes,
                        )
                        .map_err(|e| RuntimeError::Dispatch(e.to_string()))?;
                        let beneath = elements.beneath_blurs(
                            &mut out.beneath,
                            &primary_passes,
                            frame_age,
                            crate::blur_beneath::Output {
                                size,
                                transform: output_transform,
                                scale: view.scale,
                            },
                            renderer,
                        );
                        (damage, beneath)
                    };
                    // A magnified frame repaints whole.
                    let damage = if zoom_plan.is_some() || hdr {
                        elements.retain_blurs(&[]);
                        vec![Rectangle::from_size(logical)]
                    } else {
                        elements.retain_blurs(&beneath);
                        elements.blur_damage(damage, Rectangle::from_size(logical), &beneath)
                    };
                    let zoom_program = zoom_plan
                        .as_ref()
                        .filter(|plan| !plan.effects.identity)
                        .and_then(|_| crate::magnifier::effects_program(renderer));
                    let zoomed = match zoom_plan.as_ref() {
                        Some(plan) => Some(zoom_passes(
                            renderer,
                            &mut self.zoom_targets,
                            &mut self.cursor,
                            &out.name,
                            plan,
                            &cursor_what,
                            view.scale,
                            cursor_now,
                            &cursor,
                            cursor_tint,
                            |frame, damage| {
                                draw_scene(
                                    frame,
                                    background,
                                    &paper,
                                    &elements,
                                    Target {
                                        output: Rectangle::from_size(logical),
                                        damage,
                                        scale: view.scale,
                                        blank_alpha,
                                        tint: output_tint,
                                        colors: &colors,
                                        opaque: false,
                                    },
                                    &decor,
                                    &previews,
                                )
                            },
                        )?),
                        None => None,
                    };
                    let cost;
                    let sync = {
                        let mut target = if hdr {
                            renderer.bind(&mut out.hdr_buffer.as_mut().expect("HDR target").texture)
                        } else {
                            renderer.bind(&mut dmabuf)
                        }
                        .map_err(runtime_gles_error)?;
                        let mut frame = renderer
                            .render(
                                &mut target,
                                size,
                                crate::orientation::render_transform(out.transform),
                            )
                            .map_err(runtime_gles_error)?;
                        if !admit_background_blur(
                            &mut frame,
                            &mut self.state.protocols.background_effects,
                            &self.wake,
                        ) {
                            elements.clear_blur();
                        }
                        let drew = match (zoom_plan.as_ref(), zoomed) {
                            (Some(plan), Some((scene, zoom, drew))) => {
                                crate::magnifier::present(
                                    &mut frame,
                                    &scene,
                                    &zoom,
                                    plan,
                                    zoom_program.as_ref(),
                                    Some((&cursor, view.scale)),
                                    cursor_tint,
                                )
                                .map_err(runtime_gles_error)?;
                                drew
                            }
                            _ => {
                                let drew = draw_scene(
                                    &mut frame,
                                    background,
                                    &paper,
                                    &elements,
                                    Target {
                                        output: Rectangle::from_size(logical),
                                        damage: &damage,
                                        scale: view.scale,
                                        blank_alpha,
                                        tint: output_tint,
                                        colors: &colors,
                                        // GLES places opaque regions right only without a transform.
                                        opaque: crate::orientation::render_transform(out.transform)
                                            == Transform::Normal,
                                    },
                                    &decor,
                                    &previews,
                                )?;
                                // The pointer on top (no host cursor on bare
                                // hardware); hidden while locked (#342).
                                crate::cursor::draw(
                                    &mut frame,
                                    &cursor,
                                    view.scale,
                                    &damage,
                                    cursor_tint,
                                )
                                .map_err(runtime_gles_error)?;
                                drew
                            }
                        };
                        let mut frame_cost = FrameCost::new(&drew, &elements.owners, &damage, size);
                        frame_cost.mark_shown(placed_owners);
                        cost = frame_cost;
                        self.blur_sources.drew(
                            &out.name,
                            elements.blur_sources(Rectangle::from_size(logical)),
                        );
                        frame.finish().map_err(runtime_gles_error)?
                    };
                    let sync = if hdr {
                        // The whole scene, shell and cursor have blended in
                        // extended sRGB FP16. Encode once, after blending, into
                        // the negotiated ten-bit BT.2020/PQ scanout framebuffer.
                        let mut target = renderer.bind(&mut dmabuf).map_err(runtime_gles_error)?;
                        let mut frame = renderer
                            .render(&mut target, size, Transform::Normal)
                            .map_err(runtime_gles_error)?;
                        out.hdr_buffer
                            .as_ref()
                            .expect("HDR target")
                            .present_with_night_light(
                                &mut frame,
                                night_gains.filter(|_| out.tint_fallback),
                            )
                            .map_err(runtime_gles_error)?;
                        frame.finish().map_err(runtime_gles_error)?
                    } else {
                        sync
                    };
                    let queued_flip = take_flip(&out.output);
                    let (overlays, placed, placed_formats, composited, had_overlays) =
                        match overlay_plan {
                            Some(plan) => {
                                let had = !plan.overlays.is_empty();
                                (
                                    plan.overlays,
                                    plan.placed,
                                    plan.placed_formats,
                                    plan.composited,
                                    had,
                                )
                            }
                            None => (Vec::new(), Vec::new(), Vec::new(), Vec::new(), false),
                        };
                    let queue_result = out.surface_mut().queue_buffer_with_overlays(
                        Some(sync),
                        Some(crate::native_repaint::scanout_damage_rotated(
                            &damage,
                            output_transform,
                            (logical.w, logical.h),
                        )),
                        overlays,
                        queued_flip,
                    );
                    if let Err(ref e) = queue_result {
                        eprintln!("tuna-compositor: drm: queue_buffer {}: {e}", out.name);
                        out.vrr_commit_failed(&e.to_string());
                    }
                    if !finish_overlay_queue(
                        out.overlay_planes.as_mut(),
                        placed,
                        placed_formats,
                        composited,
                        had_overlays,
                        &mut out.last_frame,
                        &mut out.damage_tracker,
                        &mut owed,
                        queue_result.as_ref().map(|_| ()),
                    ) {
                        let e = queue_result.unwrap_err();
                        let mut probe =
                            crate::gpu_reset::RendererResetProbe::new(renderer, reset_injection);
                        if let Some(status) = reset_monitor
                            .after_error(crate::gpu_reset::error_is_context_lost(&e), &mut probe)
                        {
                            *pending_gpu_reset = Some(status);
                            break;
                        }
                        // A new mode the kernel tested but would not
                        // commit: back to the previous one (#340).
                        out.revert_failed_mode();
                        continue;
                    }
                    if let Some(direct) = &mut out.direct_scanout {
                        direct.queued(false);
                    }
                    out.vrr_queued(&mine);
                    out.mode_committed();
                    out.trace_wake_submission();
                    out.pending = true;
                    out.scanout_lock.queued(locked);
                    if index == 0 {
                        self.performance_trace.queued(
                            Duration::from(self.state.presentation_now()),
                            crate::performance_trace::CardReadiness {
                                expected: cards.map(|layout| layout.cards.len()).or_else(|| {
                                    (!overview_requested && overview.is_none()).then_some(0)
                                }),
                                rendered: if cards.is_some() {
                                    paper.iter().filter(|e| !e.is_shadow()).count()
                                } else {
                                    0
                                },
                                cached: self.wallpaper.card_counts().0,
                                pending: self.wallpaper.card_counts().1,
                            },
                        );
                    }
                    out.last_frame = Some(signature);
                    let content_roots = mine.len()
                        - usize::from(lock_surface.is_some())
                        - usize::from(presented_cursor.is_some());
                    let cost = cost.with_roots(locked, lock_surface.is_some(), content_roots);
                    self.frame_costs.insert(out.name.clone(), cost);
                    queued = true;
                    let mut probe =
                        crate::gpu_reset::RendererResetProbe::new(renderer, reset_injection);
                    if let Some(status) = reset_monitor.after_frame(&mut probe) {
                        *pending_gpu_reset = Some(status);
                        break;
                    }
                }
                // Tell direct scanout's candidates what their output's plane
                // reads (#1045), whether or not a frame was due: a window can
                // leave fullscreen, or its output, while a flip is pending.
                let slices = self.state.output_slices();
                let mut hinted = Vec::new();
                for out in outputs.iter_mut() {
                    let name = out.logical_name().to_owned();
                    let enabled = out.enabled;
                    if let Some(direct) = &mut out.direct_scanout {
                        if enabled {
                            direct.settle(|surface| {
                                self.manager.is_fullscreen_on(surface, &name, &slices)
                            });
                        } else {
                            direct.withdraw();
                        }
                        hinted.extend(direct.hinted());
                    }
                }
                self.state.set_scanout_feedback(&hinted);
                send_surface_scales(&self.state, &self.manager);
                if queued {
                    self.stats.frames += 1;
                    self.recovery_frame_gate.submitted();
                    // A queued frame is no activity of its own (#503): its
                    // page flip, the clients' next commits and the running
                    // animations wake the loop, as Mutter's frame clock
                    // idles between a client's frames.
                }
                self.frame_owed = owed;
                self.timing_waiting = timing_skipped;
                queued
            }
        };
        let shown = shown_ids(&self.manager, &self.frame_costs, clones_shown, locked);
        self.manager.update_suspended(&shown, Instant::now());
        let hidden = hidden_surfaces(&self.manager, &shown);
        let throttled = throttled_surfaces(&self.state, &hidden);
        if queued && matches!(self.backend, Backend::Winit(_)) {
            // Nested frames complete synchronously on `submit`; DRM frames
            // deliver their callbacks on `page_flipped` after `presented`.
            send_frame_callbacks(&self.state, &self.manager, &throttled);
        }
        if self.timing_waiting {
            self.timing_frame_beat(&throttled);
        }
        crate::grid_trace::event(&self.state, "render_end", format_args!("queued={queued}"));
        if queued {
            crate::redraw_stats::frame();
        }
        // Hidden windows get theirs on a slow beat of their own, whether
        // or not anything was drawn.
        self.hidden_frame_beat(&throttled);
        Ok(())
    }

    /// The refresh interval timing-only frames are paced at (#1180).
    fn timing_beat_interval(&self) -> Duration {
        self.state
            .primary_output()
            .map_or(Duration::from_millis(16), |o| {
                crate::frame_timing::refresh_of(&o)
            })
    }

    /// The outputs with variable refresh rate (#2659).
    fn varying(&self) -> crate::frame_timing::Varying {
        #[cfg(feature = "drm")]
        if let Backend::Drm(drm) = &self.backend {
            return drm.varying();
        }
        crate::frame_timing::Varying::default()
    }

    /// Apply the timed updates that waited for their deadline and reached
    /// it (#2659). True if any did: there may be something to draw.
    fn release_due_timers(&mut self) -> bool {
        let varying = self.varying();
        if !varying.primary && varying.shown.is_empty() {
            return false;
        }
        let roots = crate::frame_timing::frame_roots(&self.state, &self.manager);
        let now = self.state.presentation_now();
        self.state.release_due_timers(&roots, &varying, now)
    }

    /// How long until [`Self::release_due_timers`] has an update to apply.
    fn commit_timer_wake(&self) -> Option<Duration> {
        let varying = self.varying();
        if !varying.primary && varying.shown.is_empty() {
            return None;
        }
        let roots = crate::frame_timing::frame_roots(&self.state, &self.manager);
        let due = crate::frame_timing::next_commit_timer(&roots, &varying)?;
        Some(due.saturating_sub(Duration::from(self.state.presentation_now())))
    }

    /// Dispatch what a skipped timing-only frame owed (#1180): frame
    /// callbacks and the refresh cycle, at most once per refresh, as
    /// [`power_save_flip`] does for a dummy flip. No scanout, no
    /// presentation feedback (none was pending).
    fn timing_frame_beat(
        &mut self,
        throttled: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
    ) {
        let now = Instant::now();
        let interval = self.timing_beat_interval();
        if self
            .timing_beat
            .is_some_and(|last| now.saturating_duration_since(last) < interval)
        {
            return;
        }
        let varying = self.varying();
        if flipless_cycle(&mut self.state, &self.manager, throttled, &varying) {
            self.timing_beat = Some(now);
            self.timing_waiting = false;
        }
    }

    /// Send hidden windows their frame callbacks at most once per
    /// [`HIDDEN_FRAME_INTERVAL`](crate::occlusion::HIDDEN_FRAME_INTERVAL),
    /// without a scanout (#503). Mutter sends an obscured surface none;
    /// the slow beat keeps clients live that wait on a callback before
    /// acting on anything, until they are told they are suspended: like
    /// Mutter's, those get none until they resume (a configure they still
    /// have to acknowledge keeps them at full rate meanwhile).
    fn hidden_frame_beat(
        &mut self,
        throttled: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
    ) {
        let now = Instant::now();
        let suspended = self.manager.told_suspended_surfaces();
        let tab_hidden = tab_hidden_surfaces(&self.manager);
        let throttled = hidden_callback_candidates(throttled, &suspended, &tab_hidden);
        self.hidden_waiting = crate::frame_timing::pending_callbacks(&throttled);
        if !self.hidden_waiting
            || self.hidden_beat.is_some_and(|last| {
                now.saturating_duration_since(last) < crate::occlusion::HIDDEN_FRAME_INTERVAL
            })
        {
            return;
        }
        let Some(output) = self.state.primary_output() else {
            return;
        };
        let time = Duration::from(self.state.presentation_now());
        for surface in &throttled {
            send_frames_surface_tree(surface, &output, time, Some(Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        }
        self.hidden_beat = Some(now);
        self.hidden_waiting = false;
    }

    /// While the display power-save mode is not on (#355), complete frames
    /// on Mutter's dummy page flip at most once per
    /// [`FRAME_INTERVAL`](crate::power_save::FRAME_INTERVAL)
    /// ([`power_save_flip`]). Hidden windows (`throttled`, every window
    /// while locked) stay on their own slower beat (#1122).
    fn power_save_frame_beat(
        &mut self,
        throttled: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
    ) {
        self.hidden_frame_beat(throttled);
        self.power_save_throttled = throttled.to_vec();
        let now = Instant::now();
        if self.power_save_beat.is_some_and(|last| {
            now.saturating_duration_since(last) < crate::power_save::FRAME_INTERVAL
        }) {
            return;
        }
        if power_save_flip(&mut self.state, &self.manager, throttled) {
            self.power_save_beat = Some(now);
        }
    }

    /// Whether a surface waits on the next power-save beat.
    fn power_save_waiting(&self) -> bool {
        !self.power_save.is_on()
            && power_save_pending(&self.state, &self.manager, &self.power_save_throttled)
    }
}

/// One dummy page flip while the display power-save mode is not on
/// (#355): frame callbacks for every surface but the hidden windows'
/// (`throttled`, #1122), and fifo barriers and commit timers for all.
/// False without an output to flip.
fn power_save_flip(
    state: &mut State,
    manager: &WindowManager,
    throttled: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
) -> bool {
    // No output refreshes at all, at a fixed rate or not.
    flipless_cycle(state, manager, throttled, &Default::default())
}

/// A refresh cycle without a scanout: the frame callbacks, fifo barriers
/// and due commit timers, but for those that wait for their deadline on an
/// output of `varying`. False without an output.
fn flipless_cycle(
    state: &mut State,
    manager: &WindowManager,
    throttled: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
    varying: &crate::frame_timing::Varying,
) -> bool {
    let Some(output) = state.primary_output() else {
        return false;
    };
    send_frame_callbacks(state, manager, throttled);
    let roots = crate::frame_timing::frame_roots(state, manager);
    let time = state.presentation_now();
    let refresh = crate::frame_timing::refresh_of(&output);
    state.output_refreshed(&roots, varying, true, &[], time, refresh);
    true
}

/// Whether a surface [`power_save_flip`] serves holds a frame callback:
/// hidden windows (`throttled`) wait on the hidden beat instead.
fn power_save_pending(
    state: &State,
    manager: &WindowManager,
    throttled: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
) -> bool {
    let mut roots = crate::frame_timing::frame_roots(state, manager);
    let tab_hidden = tab_hidden_surfaces(manager);
    roots.retain(|root| !throttled.contains(root));
    roots.retain(|root| !tab_hidden.contains(root));
    crate::frame_timing::pending_callbacks(&roots)
}

/// Where a committed swipe comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
enum SwipeSource {
    /// It acts where the pointer is.
    Touchpad { fingers: u32 },
    /// It acts where the fingers are.
    Touch {
        fingers: u32,
        at: Point<f64, Logical>,
    },
}

impl SwipeSource {
    fn fingers(self) -> u32 {
        match self {
            Self::Touchpad { fingers } | Self::Touch { fingers, .. } => fingers,
        }
    }

    fn position(self, pointer: Point<f64, Logical>) -> Point<f64, Logical> {
        match self {
            Self::Touchpad { .. } => pointer,
            Self::Touch { at, .. } => at,
        }
    }
}

/// The tracker a committed touchpad swipe drives.
#[derive(Debug)]
enum SwipeTarget {
    /// Nothing moves (no swipe, or one GNOME's trackers ignore).
    None,
    /// The overview's controls state (desktop, window picker, app grid),
    /// `travel` touchpad units toward the app grid.
    Overview { travel: f64 },
    /// The desktop's workspace strip ([`crate::workspace_slide`]).
    Workspaces,
    /// The open overview's workspaces (`WorkspacesView`), scrolled by
    /// [`crate::overview::OverviewMotion`].
    OverviewWorkspaces,
    /// The scroll-mode strip's view (niri's three-finger horizontal
    /// swipe, [`crate::strip_swipe`]).
    Strip,
}

/// Overview backdrop (GNOME 51's `#overviewGroup`, #222226).
const OVERVIEW_BACKGROUND: Color32F = Color32F::new(34.0 / 255.0, 34.0 / 255.0, 38.0 / 255.0, 1.0);

/// Between workspaces during a switch: GNOME 51's `.workspace-animation`,
/// `$system_bg_color` (#222226 lightened 5%).
const WORKSPACE_GAP: Color32F = Color32F::new(46.0 / 255.0, 46.0 / 255.0, 51.0 / 255.0, 1.0);

/// The dark fill where no workspace covers a sliding output, in global
/// logical space, over the wallpaper and under the windows.
fn slide_gap_decor(
    slides: &[crate::windows::SlidePages],
) -> (Color32F, Vec<Rectangle<i32, Logical>>) {
    use crate::workspace_slide::{gaps, Axis};
    let rects = slides
        .iter()
        .flat_map(|(output, axis, pages)| {
            let (x, y) = (output.loc.x, output.loc.y);
            let (w, h) = (output.size.w, output.size.h);
            let length = match axis {
                Axis::Horizontal => w,
                Axis::Vertical => h,
            };
            gaps(length, pages).into_iter().map(move |(at, gap)| {
                let (loc, size) = match axis {
                    Axis::Horizontal => ((x + at, y), (gap, h)),
                    Axis::Vertical => ((x, y + at), (w, gap)),
                };
                Rectangle::new(loc.into(), size.into())
            })
        })
        .collect();
    (WORKSPACE_GAP, rects)
}

/// Where one output's wallpaper copies start, in its physical pixels: one
/// per workspace in view during a switch, else the one in place.
fn paper_offsets(slides: &[crate::windows::SlidePages], view: View) -> Vec<(f64, f64)> {
    use crate::workspace_slide::Axis;
    slides
        .iter()
        .find(|(output, ..)| (output.loc.x, output.loc.y) == view.offset)
        .map_or_else(
            || vec![(0.0, 0.0)],
            |(_, axis, pages)| {
                pages
                    .iter()
                    .map(|at| {
                        let at = (f64::from(*at) * view.scale).round();
                        match axis {
                            Axis::Horizontal => (at, 0.0),
                            Axis::Vertical => (0.0, at),
                        }
                    })
                    .collect()
            },
        )
}

/// The overview's solid fills (the workspace thumbnails strip) in
/// global logical space.
fn overview_decor(
    layout: &crate::overview::OverviewLayout,
    accent: [f32; 3],
) -> Vec<(Color32F, Vec<Rectangle<i32, Logical>>)> {
    crate::overview::thumbnail_decor(layout, accent)
        .into_iter()
        .map(|([r, g, b, a], rects)| (Color32F::new(r, g, b, a), rects))
        .collect()
}

/// Global decor in one output's physical pixels: only what reaches its
/// `size`, so decor moving on another output leaves this frame's signature
/// alone and repaints nothing here.
fn decor_for_output(
    decor: &[(Color32F, Vec<Rectangle<i32, Logical>>)],
    view: View,
    size: smithay::utils::Size<i32, smithay::utils::Physical>,
) -> Vec<(Color32F, Vec<Rectangle<i32, smithay::utils::Physical>>)> {
    decor
        .iter()
        .map(|(color, rects)| {
            (
                *color,
                rects
                    .iter()
                    .map(|r| {
                        let top_left = view.physical(f64::from(r.loc.x), f64::from(r.loc.y));
                        let bottom_right = view
                            .physical(f64::from(r.loc.x + r.size.w), f64::from(r.loc.y + r.size.h));
                        Rectangle::from_extremities(top_left, bottom_right)
                    })
                    .filter(|r| r.overlaps(Rectangle::from_size(size)))
                    .collect(),
            )
        })
        .collect()
}

/// A window surface element, drawn scaled where a scene shrinks or
/// grows its window ([`crate::scaled_surface`]).
type PreviewElement = crate::scaled_surface::ScaledSurface;

/// Overview previews for one output, front to back (#54).
fn preview_elements(
    renderer: &mut GlesRenderer,
    mipmaps: &mut crate::scaled_surface::Mipmaps,
    manager: &WindowManager,
    view: View,
    overview: Option<&crate::overview::OverviewLayout>,
    excluded: &HashSet<u64>,
) -> Vec<PreviewElement> {
    let Some(layout) = overview else {
        return Vec::new();
    };
    let previews = layout.drawn_previews();
    previews_to_elements(renderer, mipmaps, manager, view, &previews, excluded)
}

/// Window surfaces drawn scaled into preview rects, front to back.
fn previews_to_elements(
    renderer: &mut GlesRenderer,
    mipmaps: &mut crate::scaled_surface::Mipmaps,
    manager: &WindowManager,
    view: View,
    previews: &[crate::overview::Preview],
    excluded: &HashSet<u64>,
) -> Vec<PreviewElement> {
    let mut out = Vec::new();
    for preview in previews {
        if excluded.contains(&preview.id) {
            continue;
        }
        let Some(surface) = manager.surface_of(preview.id) else {
            continue;
        };
        let Some(window) = manager.geometry(preview.id) else {
            continue;
        };
        // Shrink about the surface origin, placed so the visible window
        // (inside client shadows, also shrunk) fills the preview's
        // unrounded rect, as GNOME's clone does.
        let exact = preview.exact;
        let scale = (
            exact.size.w / f64::from(window.size.w.max(1)),
            exact.size.h / f64::from(window.size.h.max(1)),
        );
        let geo = crate::popup::window_geometry_loc(&surface);
        let origin = view.physical_f64(
            exact.loc.x - f64::from(geo.x) * scale.0,
            exact.loc.y - f64::from(geo.y) * scale.1,
        );
        let anchor = origin.to_i32_round();
        let placement = crate::scaled_surface::Placement {
            anchor,
            origin,
            scale: scale.into(),
            output_scale: view.scale.into(),
        };
        // A miniature stays inside its own thumbnail or card (#1674).
        let clip = preview.clip.map(|clip| {
            let from = view.physical(f64::from(clip.loc.x), f64::from(clip.loc.y));
            let to = view.physical(
                f64::from(clip.loc.x + clip.size.w),
                f64::from(clip.loc.y + clip.size.h),
            );
            smithay::utils::Rectangle::from_extremities(from, to)
        });
        // A clone paints the window actor's own effects.
        let brightness = manager.modal_dim().multiplier(preview.id);
        for element in
            surface_tree_bottom_to_top(renderer, &surface, anchor, view.scale, preview.alpha)
        {
            out.push(
                crate::scaled_surface::ScaledSurface::minified(
                    element, placement, renderer, mipmaps,
                )
                .clipped(clip)
                .dimmed(brightness),
            );
        }
    }
    crate::layer::front_to_back(out)
}

/// The pointer over the unlocked session, as the screen and captures draw
/// it: never a client's cursor surface over a share prompt
/// ([`State::drawn_cursor_image`]).
fn unlocked_pointer(
    state: &State,
    manager: &WindowManager,
    busy: bool,
    gesture: bool,
) -> crate::cursor::Pointer {
    crate::cursor::Pointer::resolve(
        &state.drawn_cursor_image(&state.cursor_image),
        manager.hover_cursor(state),
        state.pointer_focused(),
    )
    .busy(busy)
    .gesture(gesture)
}

/// The pointer a frame draws, and where when it is a tablet tool's: one in
/// proximity draws its own cursor where it is, and the pointer's is hidden
/// meanwhile (Mutter's tool sprite).
fn frame_pointer(
    state: &State,
    manager: &WindowManager,
    locked: bool,
    shown: bool,
    busy: bool,
    gesture: bool,
) -> (crate::cursor::Pointer, Option<Point<f64, Logical>>) {
    use crate::cursor::Pointer;
    if !shown {
        return (Pointer::Hidden, None);
    }
    if let Some((tool, pos)) = &state.tablet_cursor {
        let image = state
            .tablet_cursor_images
            .get(tool)
            .cloned()
            .unwrap_or_else(smithay::input::pointer::CursorImageStatus::default_named);
        let what = if locked {
            Pointer::resolve_locked(&image, state.lock_client_cursor(&image))
        } else {
            Pointer::resolve(&state.drawn_cursor_image(&image), None, true).busy(busy)
        };
        return (what, Some(*pos));
    }
    let what = if locked {
        Pointer::resolve_locked(&state.cursor_image, state.pointer_on_lock_surface())
    } else {
        unlocked_pointer(state, manager, busy, gesture)
    };
    (what, None)
}

/// A drag's icon at the pointer, centred on it (front to back).
fn dnd_icon_elements<R>(
    renderer: &mut R,
    state: &State,
    view: View,
    pointer: Point<f64, Logical>,
) -> Vec<WaylandSurfaceRenderElement<R>>
where
    R: smithay::backend::renderer::Renderer + smithay::backend::renderer::ImportAll,
    R::TextureId: Clone + 'static,
{
    let Some(icon) = state.drawn_dnd_icon() else {
        return Vec::new();
    };
    let size = smithay::wayland::compositor::with_states(&icon, |states| {
        states
            .data_map
            .get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()
            .and_then(|d| d.lock().ok().and_then(|d| d.surface_size()))
    })
    .unwrap_or_default();
    let origin = view.physical(
        pointer.x - f64::from(size.w) / 2.0,
        pointer.y - f64::from(size.h) / 2.0,
    );
    // Smithay returns a surface tree front to back already.
    render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<_>>(
        renderer,
        &icon,
        origin,
        view.scale,
        1.0,
        Kind::Unspecified,
    )
}

/// A surface tree's elements bottom to top, for the scenes here that
/// accumulate bottom to top before [`crate::layer::front_to_back`]:
/// Smithay returns a tree front to back, subsurfaces above their parent
/// first, so appended as is a parent would cover its subsurfaces.
fn surface_tree_bottom_to_top<R>(
    renderer: &mut R,
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    location: Point<i32, smithay::utils::Physical>,
    scale: f64,
    alpha: f32,
) -> Vec<WaylandSurfaceRenderElement<R>>
where
    R: smithay::backend::renderer::Renderer + smithay::backend::renderer::ImportAll,
    R::TextureId: Clone + 'static,
{
    let mut elements = render_elements_from_surface_tree(
        renderer,
        surface,
        location,
        scale,
        alpha,
        Kind::Unspecified,
    );
    elements.reverse();
    elements
}

/// GNOME's switcher thumbnails (altTab.js `_createWindowClone`): each
/// window scaled down (never up) to fit its frame, centred in it.
fn switcher_previews(
    manager: &WindowManager,
    thumbnails: &[tuna_shell_control::SwitcherThumbnail],
) -> Vec<crate::overview::Preview> {
    thumbnails
        .iter()
        .filter_map(|t| {
            let size = manager.geometry(t.window)?.size;
            // The client's shadows around the window: what its buffer
            // has beyond the window geometry it committed.
            let (inset, outer) =
                manager
                    .surface_of(t.window)
                    .map_or((Point::default(), size), |surface| {
                        let outer = crate::windows::buffer_size(&surface)
                            .zip(crate::windows::committed_size(&surface))
                            .map_or(size, |(buffer, committed)| {
                                (
                                    buffer.w - committed.w + size.w,
                                    buffer.h - committed.h + size.h,
                                )
                                    .into()
                            });
                        (crate::popup::window_geometry_loc(&surface), outer)
                    });
            Some(switcher_preview(t, size, inset, outer))
        })
        .collect()
}

/// One thumbnail's window fitted into its frame, drawn at the frame's
/// opacity: the clone sits inside the thumbnail list, so it fades with it
/// (altTab.js THUMBNAIL_FADE_TIME) and with the whole popup
/// (switcherPopup.js POPUP_FADE_OUT_TIME). GNOME fits the window actor,
/// client shadows included (`window.get_size()`): the window of `size`,
/// `inset` into its `outer` size, ends up smaller than the frame.
fn switcher_preview(
    t: &tuna_shell_control::SwitcherThumbnail,
    size: smithay::utils::Size<i32, Logical>,
    inset: Point<i32, Logical>,
    outer: smithay::utils::Size<i32, Logical>,
) -> crate::overview::Preview {
    let (w, h) = (f64::from(outer.w.max(1)), f64::from(outer.h.max(1)));
    let scale = (f64::from(t.width) / w)
        .min(f64::from(t.height) / h)
        .min(1.0);
    let (sw, sh) = ((w * scale).round() as i32, (h * scale).round() as i32);
    let at = |frame: i32, span: i32, scaled: i32, inset: i32| {
        frame + (span - scaled) / 2 + (f64::from(inset) * scale).round() as i32
    };
    crate::overview::Preview {
        id: t.window,
        rect: Rectangle::new(
            (
                at(t.x, t.width, sw, inset.x),
                at(t.y, t.height, sh, inset.y),
            )
                .into(),
            (
                (f64::from(size.w) * scale).round() as i32,
                (f64::from(size.h) * scale).round() as i32,
            )
                .into(),
        ),
        // The clone is the actor (window and shadows) times the scale,
        // centred, unrounded; the window sits `inset` into it.
        exact: Rectangle::new(
            (
                f64::from(t.x)
                    + (f64::from(t.width) - w * scale) / 2.0
                    + f64::from(inset.x) * scale,
                f64::from(t.y)
                    + (f64::from(t.height) - h * scale) / 2.0
                    + f64::from(inset.y) * scale,
            )
                .into(),
            (f64::from(size.w) * scale, f64::from(size.h) * scale).into(),
        ),
        scale,
        active: false,
        alpha: f32::from(t.opacity) / 255.0,
        clip: None,
    }
}

/// The window switcher's app icon surfaces and where they sit, while
/// there are window images to draw them over.
fn switcher_icon_layers(
    state: &State,
    thumbnails: &[tuna_shell_control::SwitcherThumbnail],
) -> Vec<(
    smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    (i32, i32),
)> {
    if thumbnails.is_empty() {
        return Vec::new();
    }
    crate::layer::layer_layout(state)
        .into_iter()
        .filter(|(surface, _, _)| state.is_switcher_icons(surface))
        .map(|(surface, at, _)| (surface, at))
        .collect()
}

/// Whether the compositor draws the pointer this frame: never while the
/// output is blanked or an InputCapture session holds the input (#1040),
/// and while locked only once a lock surface is up for it to point at
/// (#1879), as GNOME's lock screen shows the pointer.
fn pointer_drawn(locked: bool, lock_surfaces: bool, blank_alpha: f32, capturing: bool) -> bool {
    (!locked || lock_surfaces) && blank_alpha < 1.0 && !capturing
}

/// The Alt+Tab switcher's window images over everything, and over them
/// the window switcher's app icons (altTab.js `WindowIcon` stacks the
/// icon on the clone), front to back. The icons' surface is drawn here
/// instead of in its layer, and only while there are window images.
fn switcher_elements(
    renderer: &mut GlesRenderer,
    mipmaps: &mut crate::scaled_surface::Mipmaps,
    state: &State,
    manager: &WindowManager,
    view: View,
    thumbnails: &[tuna_shell_control::SwitcherThumbnail],
    excluded: &HashSet<u64>,
) -> Vec<PreviewElement> {
    // Window images are a client's content: none over a share prompt
    // (ADR 0020).
    if state.share_prompt_open() {
        return Vec::new();
    }
    let mut icons = Vec::new();
    for (surface, (x, y)) in switcher_icon_layers(state, thumbnails) {
        let origin = view.physical(f64::from(x), f64::from(y));
        icons.extend(
            surface_tree_bottom_to_top(renderer, &surface, origin, view.scale, 1.0)
                .into_iter()
                .map(crate::scaled_surface::ScaledSurface::flat),
        );
    }
    let mut top = crate::layer::front_to_back(icons);
    top.extend(previews_to_elements(
        renderer,
        mipmaps,
        manager,
        view,
        &switcher_previews(manager, thumbnails),
        excluded,
    ));
    top
}

use crate::wellbeing_effects::FrameColor;

/// This is deliberately after acquiring/binding the existing frame, never
/// before the unchanged-scene early return. The probe caches its verdict by
/// context and actual framebuffer component type, without resizing on hits.
fn admit_background_blur(
    frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
    effects: &mut crate::background_effect::BackgroundEffects,
    wake: &crate::wake::Wake,
) -> bool {
    let supported = crate::background_blur::supported(frame).unwrap_or_else(|error| {
        eprintln!("tuna-compositor: background blur admission failed: {error}");
        false
    });
    if effects.set_blur_supported(supported) {
        // Scene collection preceded this first real framebuffer. Revisit it
        // even if a client committed a region before capability admission.
        wake.signal();
    }
    supported
}

/// How long a read that predates a keyboard switch's write is ignored.
const STRIP_WRITE_GRACE: Duration = Duration::from_secs(3);

/// One output's surfaces, front to back, with GNOME's tile preview
/// slotted in: `elements[..above]` draw over the preview (the dragged
/// window, its popups and the shell's layers), the rest beneath it.
struct Scene {
    elements: Vec<PreviewElement>,
    above: usize,
    tile: Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement>,
    /// Window thumbnails over everything (the Alt+Tab switcher's).
    top: Vec<PreviewElement>,
    /// Capture feedback is painted only on outputs, never into saved pixels.
    flashes: Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement>,
    /// Desktop transitions over the scene, under the screenshot flash
    /// (`crate::transitions`); output feedback only, never captured.
    effects: crate::transitions::Overlay,
    bell: Vec<(
        Option<usize>,
        smithay::backend::renderer::element::solid::SolidColorRenderElement,
    )>,
    /// Old-frame snapshots of size-change transitions (#496), each
    /// drawn in front of `elements[index..]`, in physical pixels.
    snapshots: Vec<(usize, SnapshotElement, f32)>,
    /// The snapshots (by element id) drawn with their corners clipped round.
    /// With where the frame lies in the whole snapshot, which a clip may
    /// cut.
    snapshot_corners: Vec<(
        smithay::backend::renderer::element::Id,
        crate::scaled_surface::Corner,
        crate::overview_card::ClipArea,
    )>,
    brightness: Vec<f32>,
    dim_program: Option<smithay::backend::renderer::gles::GlesTexProgram>,
    /// The window each of `elements` belongs to (popups included), for
    /// reporting which windows occlusion hid; `None` for layers.
    owners: Vec<Option<u64>>,
    /// Surfaces with an ext-background-effect blur region, by element.
    blur: Vec<crate::background_blur::Behind>,
    /// The elements of each blurred window, parallel to `blur`.
    blur_own: Vec<Vec<smithay::backend::renderer::element::Id>>,
    /// The same for the window clones drawn with this scene, by element:
    /// the overview's previews and `top` (the switcher's thumbnails).
    preview_blur: Vec<crate::background_blur::Behind>,
    top_blur: Vec<crate::background_blur::Behind>,
    /// Their sample areas, for damage tracking only (never drawn): a
    /// region that changes or moves repaints old and new areas.
    blur_markers: Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement>,
    /// The wallpaper copies drawn for the static ones, by element.
    stills: Vec<(
        usize,
        smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement<GlesRenderer>,
    )>,
    /// The program that rounds a wallpaper copy's corners.
    still_clip: Option<smithay::backend::renderer::gles::GlesTexProgram>,
}

/// The output [`Scene::use_stills`] draws on.
struct StillOutput<'a> {
    name: &'a str,
    size: smithay::utils::Size<i32, smithay::utils::Physical>,
    scale: f64,
    /// The desktop's wallpaper shows on it.
    paper: bool,
}

/// The blurs each output's last frame drew ([`Scene::blur_sources`]), for
/// the state file.
#[derive(Default)]
struct BlurSources {
    outputs:
        std::collections::BTreeMap<String, Vec<(smithay::backend::renderer::element::Id, bool)>>,
    /// Changed since the state file was last written after a frame.
    changed: bool,
}

impl BlurSources {
    fn drew(&mut self, output: &str, blurs: Vec<(smithay::backend::renderer::element::Id, bool)>) {
        if self.outputs.get(output) != Some(&blurs) {
            self.outputs.insert(output.to_owned(), blurs);
            self.changed = true;
        }
    }

    /// How `surface`'s blur was last drawn, `None` when it had none.
    fn of(
        &self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) -> Option<&'static str> {
        let id = smithay::backend::renderer::element::Id::from_wayland_resource(surface);
        let (_, still) = self.outputs.values().flatten().find(|(of, _)| *of == id)?;
        Some(if *still { "static" } else { "live" })
    }
}

/// `surface`'s blur under element `index` of a pass at `scale`, drawn by
/// `element` on `quad`: its region and radius scale as the surface does.
fn blur_behind(
    surface: &crate::background_effect::Blurred,
    index: usize,
    element: &PreviewElement,
    scale: f64,
    look: Option<crate::wallpaper::StillLook>,
) -> crate::background_blur::Behind {
    use smithay::backend::renderer::element::Element;
    let (rects, sx, sy) = element.blur_placement(&surface.rects, surface.size, scale.into());
    let (radius, brightness, effects) = match (surface.styled, surface.style) {
        (true, Some(style)) => (style.radius, style.brightness, style.effects),
        _ => (
            crate::background_blur::BLUR_RADIUS,
            1.0,
            crate::background_blur::EffectParams::default(),
        ),
    };
    let frame_scale = sx.max(sy);
    let round = element.blur_round(&surface.rects, surface.size, scale.into());
    crate::background_blur::Behind {
        round,
        index,
        rects,
        radius: (radius * frame_scale) as f32,
        alpha: element.alpha(),
        brightness,
        effects: effects.scaled(frame_scale as f32),
        look,
        still: None,
        marker: surface.marker.clone(),
        commit: surface.commit,
        retain: None,
    }
}

/// The blurs of window clones (front to back), one per clone of a surface
/// with a committed region and, with `whole`, of a window blurred behind as
/// a whole ([`crate::background_blur::clone_targets`]).
fn clone_blurs(
    blurred: &[crate::background_effect::Blurred],
    clones: &[PreviewElement],
    scale: f64,
    whole: bool,
) -> Vec<crate::background_blur::Behind> {
    use smithay::backend::renderer::element::Element;
    let keys: Vec<_> = clones.iter().map(|e| (e.id(), e.placement())).collect();
    crate::background_blur::clone_targets(blurred, &keys, whole)
        .into_iter()
        .filter_map(|(index, under, surface)| {
            let element = &clones[index];
            let behind = blur_behind(surface, under, element, scale, None);
            (!behind.rects.is_empty()).then_some(behind)
        })
        .collect()
}

/// A size-change snapshot, drawn at scale 1.
type SnapshotElement = smithay::backend::renderer::element::texture::TextureRenderElement<
    smithay::backend::renderer::gles::GlesTexture,
>;

impl Scene {
    /// Surfaces with nothing between them.
    fn flat(elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>>) -> Self {
        let above = elements.len();
        Self {
            elements: elements
                .into_iter()
                .map(crate::scaled_surface::ScaledSurface::flat)
                .collect(),
            above,
            tile: Vec::new(),
            top: Vec::new(),
            flashes: Vec::new(),
            effects: Default::default(),
            bell: Vec::new(),
            snapshots: Vec::new(),
            snapshot_corners: Vec::new(),
            brightness: vec![1.0; above],
            dim_program: None,
            owners: vec![None; above],
            blur: Vec::new(),
            blur_own: Vec::new(),
            preview_blur: Vec::new(),
            top_blur: Vec::new(),
            blur_markers: Vec::new(),
            stills: Vec::new(),
            still_clip: None,
        }
    }

    /// Find the surfaces among `elements` with a committed
    /// ext-background-effect blur region (none: no work at all), in
    /// frame pixels at the pass `scale`, clipped to the surface. In the
    /// `overview` only the bar may keep its static blur.
    fn with_blur(mut self, state: &State, scale: f64, overview: bool) -> Self {
        use smithay::backend::renderer::element::Element;
        let blurred = state.protocols.background_effects.blurred();
        if blurred.is_empty() {
            return self;
        }
        for (index, element) in self.elements.iter().enumerate() {
            let Some(surface) = blurred.iter().find(|b| b.id == *element.id()) else {
                continue;
            };
            if surface.size.w <= 0 || surface.size.h <= 0 {
                continue;
            }
            // A window's blur goes beneath its lowest subsurface.
            let under = crate::background_blur::back_most(
                self.elements.iter().map(|e| e.id()),
                &surface.tree,
            )
            .unwrap_or(index);
            // Logical surface pixels to frame pixels, rescaling included.
            let look = surface
                .style
                .filter(|_| surface.takes_still(overview))
                .and_then(|style| style.still_look(scale));
            let behind = blur_behind(surface, under, element, scale, look);
            let Some(mark) = behind.mark() else {
                continue;
            };
            self.blur_markers.push(mark);
            self.blur.push(behind);
            self.blur_own
                .push(surface.tree.iter().chain([element.id()]).cloned().collect());
        }
        self
    }

    /// The blurs of the window clones drawn with this scene, the
    /// overview's `previews` and the switcher's `top`: Mutter paints a
    /// surface's blur in every clone of it, scaled with the clone. The
    /// regions clients committed, and in previews with Blur my Shell's
    /// `blur-on-overview` the windows blurred behind as a whole (no blurred
    /// surface: no work). Switcher thumbnails take client regions only.
    fn blur_clones(&mut self, state: &State, previews: &[PreviewElement], scale: f64) {
        if previews.is_empty() && self.top.is_empty() {
            return;
        }
        let blurred = state.protocols.background_effects.blurred();
        if blurred.is_empty() {
            return;
        }
        let whole = state.protocols.background_effects.overview_windows();
        self.preview_blur = clone_blurs(&blurred, previews, scale, whole);
        self.top_blur = clone_blurs(&blurred, &self.top, scale, false);
        let marks = self.preview_blur.iter().chain(&self.top_blur);
        self.blur_markers
            .extend(marks.filter_map(crate::background_blur::Behind::mark));
    }

    /// Draw no blur: the renderer cannot.
    fn clear_blur(&mut self) {
        self.blur.clear();
        self.blur_own.clear();
        self.preview_blur.clear();
        self.top_blur.clear();
    }

    /// Every blur of the frame, the clones' included.
    fn all_blurs(&self) -> impl Iterator<Item = &crate::background_blur::Behind> {
        self.blur
            .iter()
            .chain(&self.preview_blur)
            .chain(&self.top_blur)
    }

    /// Blur my Shell's static blur: give each surface that asks for it the
    /// wallpaper's blurred copy, once `backdrop` has put the picture on
    /// this output. A surface whose copy is not there stays blurred live.
    /// Where the desktop's wallpaper does not show (`!paper`) no copy is
    /// dropped: the bar draws the one it had until the shell takes its
    /// blur away ([`crate::background_effect::Blurred::takes_still`]).
    fn use_stills(
        &mut self,
        wallpaper: &mut Wallpaper,
        renderer: &mut GlesRenderer,
        effects: &crate::background_effect::BackgroundEffects,
        output: StillOutput<'_>,
    ) {
        let StillOutput {
            name,
            size,
            scale,
            paper,
        } = output;
        if paper {
            wallpaper.keep_stills(name, (size.w, size.h), &effects.still_looks(scale));
        }
        let whole = Rectangle::from_size(size);
        self.still_clip = crate::overview_card::program(renderer);
        for (blur, marker) in self.blur.iter_mut().zip(&mut self.blur_markers) {
            // The other outputs' layers are in the scene too.
            if !blur.rects.iter().any(|rect| rect.overlaps(whole)) {
                continue;
            }
            let still = blur.look.and_then(|look| {
                wallpaper.still_element(renderer, (size.w, size.h), look, blur.alpha)
            });
            let Some((element, serial)) = still else {
                continue;
            };
            blur.still = Some(serial);
            if let Some(mark) = blur.mark() {
                *marker = mark;
            }
            self.stills.push((blur.index, element));
        }
    }

    /// Whether a blur reads what is beneath its surface.
    fn blurs_live(&self) -> bool {
        self.all_blurs().any(|blur| blur.still.is_none())
    }

    /// The surfaces drawn with a blur on `output`, by element, and whether
    /// it is static.
    fn blur_sources(
        &self,
        output: Rectangle<i32, smithay::utils::Physical>,
    ) -> Vec<(smithay::backend::renderer::element::Id, bool)> {
        use smithay::backend::renderer::element::Element;
        self.blur
            .iter()
            .filter(|blur| blur.rects.iter().any(|rect| rect.overlaps(output)))
            .map(|blur| {
                let id = self.elements[blur.index].id().clone();
                (id, blur.still.is_some())
            })
            .collect()
    }

    /// What lies beneath each live window blur, from the frame's `passes`.
    fn beneath_blurs(
        &self,
        beneath: &mut crate::blur_beneath::BeneathDamage,
        passes: &[Vec<crate::native_repaint::Tracked<'_>>],
        age: usize,
        output: crate::blur_beneath::Output,
        renderer: &GlesRenderer,
    ) -> Vec<crate::blur_beneath::Beneath> {
        let watched: Vec<_> = self
            .blur
            .iter()
            .zip(&self.blur_own)
            .filter(|(blur, _)| blur.still.is_none())
            .filter(|_| crate::blur_beneath::windows_only(passes))
            .map(|(blur, own)| crate::blur_beneath::Watched { blur, own })
            .collect();
        let without_cursor = &passes[..passes.len() - 2];
        let now = std::time::Instant::now();
        beneath.settle(
            &watched,
            without_cursor,
            age,
            output,
            now,
            |marker, epoch| crate::background_blur::holds(renderer.egl_context(), marker, epoch),
        )
    }

    /// Keep the blurred results of the windows whose beneath is `beneath`.
    fn retain_blurs(&mut self, beneath: &[crate::blur_beneath::Beneath]) {
        for blur in &mut self.blur {
            blur.retain = beneath
                .iter()
                .find(|known| known.marker == blur.marker)
                .map(|known| known.epoch);
        }
    }

    /// The frame's damage with every blur sample area it touches, except
    /// where only the blurred window itself changed.
    fn blur_damage(
        &self,
        damage: Vec<Rectangle<i32, smithay::utils::Physical>>,
        output: Rectangle<i32, smithay::utils::Physical>,
        beneath: &[crate::blur_beneath::Beneath],
    ) -> Vec<Rectangle<i32, smithay::utils::Physical>> {
        if !self.blurs_live() {
            return damage;
        }
        let unchanged = |blur: &&crate::background_blur::Behind| {
            !beneath
                .iter()
                .any(|known| known.unchanged && known.marker == blur.marker)
        };
        crate::native_repaint::coalesce(crate::background_blur::expand_damage(
            damage,
            self.all_blurs().filter(unchanged),
            output,
        ))
    }

    /// How many surfaces draw beneath the tile preview. Only this changes
    /// the drawing order between scene passes; surfaces that come and go
    /// in front of the preview, as every surface does without a dragged
    /// window, are the damage tracker's.
    fn under_tile(&self) -> usize {
        self.elements.len().saturating_sub(self.above)
    }

    /// The dimmed surfaces, snapshots and window clones (the overview's
    /// `previews`, the switcher's thumbnails), by element id, with their
    /// brightness ([`crate::native_repaint::FrameSignature::dimmed`]).
    fn dimmed(
        &self,
        previews: &[PreviewElement],
    ) -> Vec<(smithay::backend::renderer::element::Id, u32)> {
        use smithay::backend::renderer::element::Element;
        self.elements
            .iter()
            .zip(&self.brightness)
            .filter(|(_, brightness)| **brightness != 1.0)
            .map(|(element, brightness)| (element.id().clone(), brightness.to_bits()))
            .chain(
                self.snapshots
                    .iter()
                    .filter(|(_, _, brightness)| *brightness != 1.0)
                    .map(|(_, element, brightness)| (element.id().clone(), brightness.to_bits())),
            )
            .chain(
                previews
                    .iter()
                    .chain(&self.top)
                    .filter(|clone| clone.brightness() != 1.0)
                    .map(|clone| (clone.id().clone(), clone.brightness().to_bits())),
            )
            .collect()
    }

    /// Remove `placed` scene elements from the primary-plane composite and
    /// return their window owner IDs so `FrameCost` still counts them shown.
    #[cfg(feature = "drm")]
    fn skip_placed(&mut self, placed: &[usize]) -> Vec<u64> {
        if placed.is_empty() {
            return Vec::new();
        }
        let map = filter_scene_elements(
            placed,
            &mut self.elements,
            &mut self.owners,
            &mut self.brightness,
        );
        self.above = map.remap(self.above);
        for blur in &mut self.blur {
            blur.index = map.remap(blur.index);
        }
        for snapshot in &mut self.snapshots {
            snapshot.0 = map.remap(snapshot.0);
        }
        for bell in &mut self.bell {
            bell.0 = bell.0.filter(|&at| map.is_kept(at)).map(|at| map.remap(at));
        }
        self.stills.retain(|(index, _)| map.is_kept(*index));
        for (index, _) in &mut self.stills {
            *index = map.remap(*index);
        }
        map.owners
    }
}

#[cfg(any(feature = "drm", test))]
struct SlotRemap {
    owners: Vec<u64>,
    skip: Vec<bool>,
    prefix: Vec<usize>,
}

#[cfg(any(feature = "drm", test))]
impl SlotRemap {
    fn is_kept(&self, index: usize) -> bool {
        !self.skip.get(index).copied().unwrap_or(true)
    }

    fn remap(&self, index: usize) -> usize {
        self.prefix[index.min(self.skip.len())]
    }
}

#[cfg(any(feature = "drm", test))]
fn filter_scene_elements<T>(
    placed: &[usize],
    elements: &mut Vec<T>,
    owners: &mut Vec<Option<u64>>,
    brightness: &mut Vec<f32>,
) -> SlotRemap {
    let len = elements.len();
    let mut skip = vec![false; len];
    for &index in placed {
        if let Some(flag) = skip.get_mut(index) {
            *flag = true;
        }
    }
    let mut prefix = Vec::with_capacity(len + 1);
    let mut kept = 0usize;
    for &s in &skip {
        prefix.push(kept);
        if !s {
            kept += 1;
        }
    }
    prefix.push(kept);

    let mut placed_owners = Vec::new();
    let mut idx = 0usize;
    elements.retain(|_| {
        let keep = !skip.get(idx).copied().unwrap_or(false);
        idx += 1;
        keep
    });
    let mut idx = 0usize;
    owners.retain(|owner| {
        let keep = !skip.get(idx).copied().unwrap_or(false);
        if !keep {
            if let Some(id) = owner {
                placed_owners.push(*id);
            }
        }
        idx += 1;
        keep
    });
    let mut idx = 0usize;
    brightness.retain(|_| {
        let keep = !skip.get(idx).copied().unwrap_or(false);
        idx += 1;
        keep
    });
    SlotRemap {
        owners: placed_owners,
        skip,
        prefix,
    }
}

#[cfg(feature = "drm")]
fn apply_overlay_plan(
    placed: &[crate::drm::overlay_planes::Placement],
    elements: &mut Scene,
) -> Vec<u64> {
    if placed.is_empty() {
        return Vec::new();
    }
    let placed_indices: Vec<usize> = placed.iter().map(|placement| placement.element).collect();
    elements.skip_placed(&placed_indices)
}

#[cfg(feature = "drm")]
#[expect(clippy::too_many_arguments)]
fn finish_overlay_queue<Fb: AsRef<smithay::reexports::drm::control::framebuffer::Handle>>(
    overlay_planes: Option<&mut crate::drm::overlay_planes::OverlayPlanes<Fb>>,
    placed: Vec<crate::drm::overlay_planes::Placement>,
    placed_formats: Vec<(usize, u32, smithay::backend::allocator::Format)>,
    composited: Vec<(usize, crate::drm::overlay_planes::Reason)>,
    had_overlays: bool,
    last_frame: &mut Option<crate::native_repaint::FrameSignature>,
    damage_tracker: &mut Option<smithay::backend::renderer::damage::OutputDamageTracker>,
    owed: &mut bool,
    result: Result<(), &crate::drm::direct_scanout::SurfaceError>,
) -> bool {
    match result {
        Ok(()) => {
            if let Some(overlays) = overlay_planes {
                overlays.queued(placed, placed_formats, composited);
            }
            true
        }
        Err(error) => {
            if had_overlays {
                if let Some(overlays) = overlay_planes {
                    overlays.commit_failed(&placed_formats, &composited, error);
                }
                *owed = true;
            }
            *last_frame = None;
            *damage_tracker = None;
            false
        }
    }
}

/// Filter `placed` indices out of a scene's element, owner and brightness
/// lists, remapping `above`, `blur_indices`, `snapshot_indices` and
/// `bell_targets` to the remaining indices. Returns the owner IDs of the
/// removed elements.
#[cfg(test)]
#[expect(clippy::too_many_arguments)]
fn filter_scene_slots<T>(
    placed: &[usize],
    elements: &mut Vec<T>,
    owners: &mut Vec<Option<u64>>,
    brightness: &mut Vec<f32>,
    above: &mut usize,
    blur_indices: &mut [usize],
    snapshot_indices: &mut [usize],
    bell_targets: &mut [Option<usize>],
) -> Vec<u64> {
    if placed.is_empty() {
        return Vec::new();
    }
    let map = filter_scene_elements(placed, elements, owners, brightness);
    *above = map.remap(*above);
    for index in blur_indices {
        *index = map.remap(*index);
    }
    for index in snapshot_indices {
        *index = map.remap(*index);
    }
    for target in bell_targets {
        *target = target.filter(|&at| map.is_kept(at)).map(|at| map.remap(at));
    }
    map.owners
}

/// Write `overlay_planes` into `TUNA_COMPOSITOR_STATE`, omitting the field
/// when `TUNA_OVERLAY_PLANES` is not `1` (`outputs` is `None`).
#[cfg(any(feature = "drm", test))]
fn write_overlay_planes_state(
    doc: &mut serde_json::Value,
    outputs: Option<Vec<serde_json::Value>>,
) {
    if let Some(outputs) = outputs {
        doc["overlay_planes"] = serde_json::json!(outputs);
    }
}

/// Build the bottom-to-top render passes for `FrameSignature` and
/// `OutputDamageTracker`.
#[cfg(feature = "drm")]
fn scene_passes<'a>(
    paper: &'a [BackdropElement],
    previews: &'a [PreviewElement],
    elements: &'a Scene,
    cover: &'a crate::native_repaint::Cover,
    cursor_images: &[crate::native_repaint::Tracked<'a>],
    cursor_surface: &[crate::native_repaint::Tracked<'a>],
    scale: f64,
) -> [Vec<crate::native_repaint::Tracked<'a>>; 13] {
    use crate::native_repaint::Tracked;
    [
        Tracked::pass(paper, 1.0),
        Tracked::pass(previews, scale),
        // A live blur reads what lies under the windows in
        // front of it, so with one in the frame nothing is
        // culled (#503's cover only when none does).
        if !elements.blurs_live() {
            Tracked::covered_pass(&elements.elements, scale, cover)
        } else {
            Tracked::pass(&elements.elements, scale)
        },
        Tracked::pass(&elements.blur_markers, 1.0),
        Tracked::pass(&elements.tile, 1.0),
        Tracked::pass(&elements.top, scale),
        elements
            .bell
            .iter()
            .rev()
            .map(|(_, e)| Tracked::new(e, 1.0))
            .collect(),
        elements
            .snapshots
            .iter()
            .rev()
            .map(|(_, e, _)| Tracked::new(e, 1.0))
            .collect(),
        Tracked::pass(&elements.flashes, 1.0),
        Tracked::pass(&elements.effects.textures, 1.0),
        Tracked::pass(&elements.effects.solids, 1.0),
        cursor_images.to_vec(),
        cursor_surface.to_vec(),
    ]
}

/// The flash uses premultiplied white, with changing commit metadata so native
/// damage includes every fade frame and the frame that removes the feedback.
fn screenshot_flash_elements(
    flashes: &[([i32; 4], f32)],
    view: View,
) -> Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    use smithay::backend::renderer::element::{solid::SolidColorRenderElement, Id, Kind};
    thread_local! {
        static IDS: [Id; crate::screenshot_flash::MAX_FLASHES] = std::array::from_fn(|_| Id::new());
    }
    IDS.with(|ids| {
        flashes
            .iter()
            .zip(ids.iter())
            .map(|(sample, id)| {
                let ([x, y, width, height], alpha) = *sample;
                let start = view.physical(f64::from(x), f64::from(y));
                let end = view.physical(
                    f64::from(x) + f64::from(width),
                    f64::from(y) + f64::from(height),
                );
                SolidColorRenderElement::new(
                    id.clone(),
                    Rectangle::new(
                        start,
                        ((end.x - start.x).max(1), (end.y - start.y).max(1)).into(),
                    ),
                    alpha.to_bits() as usize,
                    Color32F::new(alpha, alpha, alpha, alpha),
                    Kind::Unspecified,
                )
            })
            .collect()
    })
}

/// A frame bell sits above its own window and below every higher layer/window.
fn insert_bell_slots(slots: &mut Vec<SceneSlot>, scene: &Scene) {
    for (k, (at, _)) in scene.bell.iter().enumerate() {
        let Some(at) = at else { continue };
        insert_bell_slot(slots, *at, k);
    }
}

fn insert_bell_slot(slots: &mut Vec<SceneSlot>, at: usize, k: usize) {
    if let Some(index) = slots
        .iter()
        .position(|slot| *slot == SceneSlot::Element(at))
    {
        slots.insert(index, SceneSlot::Bell(k));
    }
}

type BellFrame = (f32, Option<(u64, Rectangle<i32, Logical>)>);

fn install_bell(scene: &mut Scene, view: View, bell: Option<BellFrame>, desktop: [i32; 4]) {
    use smithay::backend::renderer::element::{solid::SolidColorRenderElement, Id};
    let Some((alpha, target)) = bell.filter(|(alpha, _)| *alpha > 0.0) else {
        return;
    };
    let (at, rect) = match target {
        Some((id, geo)) => {
            let Some(at) = scene.owners.iter().position(|owner| *owner == Some(id)) else {
                return;
            };
            (Some(at), geo)
        }
        None => (
            None,
            Rectangle::new(
                (desktop[0], desktop[1]).into(),
                (desktop[2], desktop[3]).into(),
            ),
        ),
    };
    let origin = view.physical(f64::from(rect.loc.x), f64::from(rect.loc.y));
    let end = view.physical(
        f64::from(rect.loc.x + rect.size.w),
        f64::from(rect.loc.y + rect.size.h),
    );
    thread_local! { static BELL_ID: Id = Id::new(); }
    scene.bell.push((
        at,
        SolidColorRenderElement::new(
            BELL_ID.with(Clone::clone),
            Rectangle::new(origin, (end.x - origin.x, end.y - origin.y).into()),
            0usize,
            Color32F::new(0.0, 0.0, 0.0, alpha),
            Kind::Unspecified,
        ),
    ));
}

/// GNOME's tile preview (`.tile-preview`: the accent at half opacity
/// with a 1px accent border) over `rect`, in one output's pixels.
fn tile_elements(
    rect: Rectangle<i32, Logical>,
    view: View,
    accent: [f32; 3],
) -> Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    use smithay::backend::renderer::element::solid::SolidColorRenderElement;
    use smithay::backend::renderer::element::Id;
    let top_left = view.physical(f64::from(rect.loc.x), f64::from(rect.loc.y));
    let bottom_right = view.physical(
        f64::from(rect.loc.x + rect.size.w),
        f64::from(rect.loc.y + rect.size.h),
    );
    let r = Rectangle::from_extremities(top_left, bottom_right);
    let b = (view.scale.round() as i32).max(1);
    let (w, h) = (r.size.w, r.size.h);
    if w <= 2 * b || h <= 2 * b {
        return Vec::new();
    }
    let [cr, cg, cb] = accent;
    let border = Color32F::new(cr, cg, cb, 1.0);
    // Premultiplied: half opacity halves every channel.
    let fill = Color32F::new(cr * 0.5, cg * 0.5, cb * 0.5, 0.5);
    let at = |x: i32, y: i32, w: i32, h: i32| -> Rectangle<i32, smithay::utils::Physical> {
        Rectangle::new((r.loc.x + x, r.loc.y + y).into(), (w, h).into())
    };
    // Stable ids keep damage tracking quiet while the preview holds.
    thread_local! {
        static IDS: [Id; 5] = std::array::from_fn(|_| Id::new());
    }
    IDS.with(|ids| {
        [
            (at(0, 0, w, b), border),
            (at(0, h - b, w, b), border),
            (at(0, b, b, h - 2 * b), border),
            (at(w - b, b, b, h - 2 * b), border),
            (at(b, b, w - 2 * b, h - 2 * b), fill),
        ]
        .into_iter()
        .zip(ids.iter())
        .map(|((geo, color), id)| {
            SolidColorRenderElement::new(id.clone(), geo, 0usize, color, Kind::Unspecified)
        })
        .collect()
    })
}

/// Whether a read key the keyboard also writes (`open-window-position`,
/// `center-focused-column`) changes the manager's value,
/// and the pending-write record to keep. A key still showing the pre-write
/// value inside [`STRIP_WRITE_GRACE`] of a Super+Shift+W or +C write
/// is stale and must not undo it. `layout-mode` needs no window: see
/// [`crate::wm_preferences::RawLayout::predates`].
fn follow_written_key<T: Copy + PartialEq>(
    key: T,
    setting: Option<T>,
    written: Option<(T, Instant)>,
    now: Instant,
) -> (bool, Option<(T, Instant)>) {
    let stale = written.is_some_and(|(value, at)| {
        value != key && now.saturating_duration_since(at) < STRIP_WRITE_GRACE
    });
    if stale {
        return (false, written);
    }
    (setting != Some(key), None)
}

/// The centering mode to apply with the other strip preferences: the read
/// key's, or `current` while the read predates a Super+Shift+C write or
/// the schema lacks the key.
fn follow_centering(
    nick: Option<&str>,
    current: crate::windows::CenterFocusedColumn,
    setting: &mut Option<crate::windows::CenterFocusedColumn>,
    written: &mut Option<(crate::windows::CenterFocusedColumn, Instant)>,
    now: Instant,
) -> crate::windows::CenterFocusedColumn {
    let Some(nick) = nick else {
        return current;
    };
    let key = crate::windows::CenterFocusedColumn::from_nick(nick);
    let (apply, pending) = follow_written_key(key, *setting, *written, now);
    *written = pending;
    if !apply {
        return current;
    }
    *setting = Some(key);
    key
}

#[cfg(test)]
mod centering_follow_tests {
    use super::*;
    use crate::windows::CenterFocusedColumn as C;

    #[test]
    fn a_stale_read_does_not_undo_a_focus_mode_cycle() {
        let now = Instant::now();
        // Super+Shift+C just wrote `always`; the read still says `never`.
        let (mut setting, mut written) = (Some(C::Always), Some((C::Always, now)));
        let mut read = |nick, current, at| {
            let mode = follow_centering(nick, current, &mut setting, &mut written, at);
            (mode, written.is_some())
        };
        assert_eq!(read(Some("never"), C::Always, now), (C::Always, true));
        // The read catches up, and a change made elsewhere applies at once.
        assert_eq!(read(Some("always"), C::Always, now), (C::Always, false));
        assert_eq!(
            read(Some("on-overflow"), C::Always, now),
            (C::OnOverflow, false)
        );
        // A schema without the key leaves the mode alone.
        assert_eq!(read(None, C::Always, now), (C::Always, false));
    }

    #[test]
    fn a_read_past_the_grace_window_sets_the_focus_mode() {
        let now = Instant::now();
        let (mut setting, mut written) = (Some(C::Always), Some((C::Always, now)));
        let later = now + STRIP_WRITE_GRACE * 2;
        assert_eq!(
            follow_centering(Some("never"), C::Always, &mut setting, &mut written, later),
            C::Never
        );
        assert_eq!((setting, written), (Some(C::Never), None));
    }

    #[test]
    fn centering_nicks_round_trip() {
        for mode in [C::Never, C::Always, C::OnOverflow, C::Edge] {
            assert_eq!(C::from_nick(mode.nick()), mode);
        }
        assert_eq!(C::from_nick("bogus"), C::Never);
    }
}

#[cfg(test)]
mod open_position_follow_tests {
    use super::*;
    use crate::windows::OpenWindowPosition as P;

    #[test]
    fn a_changed_key_sets_the_position() {
        let now = Instant::now();
        assert_eq!(follow_written_key(P::Left, None, None, now), (true, None));
        assert_eq!(
            follow_written_key(P::Left, Some(P::Right), None, now),
            (true, None)
        );
        assert_eq!(
            follow_written_key(P::Left, Some(P::Left), None, now),
            (false, None)
        );
    }

    #[test]
    fn a_stale_key_does_not_undo_a_cycle() {
        let now = Instant::now();
        let written = Some((P::Left, now));
        // The key still reads the old value right after the write.
        assert_eq!(
            follow_written_key(P::Right, Some(P::Left), written, now),
            (false, written)
        );
        // The key catching up clears the record.
        assert_eq!(
            follow_written_key(P::Left, Some(P::Left), written, now),
            (false, None)
        );
        // Past the grace window the key wins again.
        let later = now + STRIP_WRITE_GRACE * 2;
        assert_eq!(
            follow_written_key(P::Right, Some(P::Left), written, later),
            (true, None)
        );
    }

    #[test]
    fn nicks_round_trip() {
        for p in [P::Right, P::Left, P::Start, P::End, P::Below, P::Above] {
            assert_eq!(P::from_nick(p.nick()), p);
        }
        assert_eq!(P::from_nick("bogus"), P::Right);
    }
}

/// A colour as the state dump writes it, in 8-bit channels.
fn rgb_json(color: [f32; 3]) -> [u8; 3] {
    color.map(|channel| (channel * 255.0).round() as u8)
}

/// A gradient as the state dump writes it.
fn gradient_json(gradient: crate::windows::Gradient) -> serde_json::Value {
    serde_json::json!({
        "from": rgb_json(gradient.from),
        "to": rgb_json(gradient.to),
        "angle": gradient.angle,
    })
}

/// The strip windows' borders (`org.tuna.shell.strip border-*`), and
/// beneath them the focused column's mark, by `focus-indicator` (#1497):
/// PaperWM's selection (the default), niri's ring, or nothing. The mark
/// goes around the focused window's border. Drawn with the tile preview,
/// beneath the windows.
fn focus_ring_elements(
    manager: &WindowManager,
    state: &State,
    view: View,
    accent: [f32; 3],
    excluded: &HashSet<u64>,
) -> Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    if manager.session_mode() != crate::windows::SessionMode::Scroll {
        return Vec::new();
    }
    let mut elements = border_elements(manager, state, view, excluded);
    for mark in manager.focus_marks() {
        if excluded.contains(&mark.window) {
            continue;
        }
        let rect = grown(mark.rect, manager.strip_border_width(mark.window));
        let owner = if mark.focused {
            RingOwner::Focus
        } else {
            RingOwner::Workspace(mark.workspace)
        };
        let solids = match manager.focus_indicator() {
            crate::windows::FocusIndicator::PaperWm => selection_elements(
                owner,
                rect,
                manager.selection_style(),
                accent,
                manager.high_contrast(),
                mark.alpha,
                view,
            ),
            crate::windows::FocusIndicator::Ring => {
                let look = if mark.focused {
                    manager
                        .focus_ring_color(state, accent)
                        .map(|color| (color, manager.focus_ring_gradient(state)))
                } else {
                    Some(manager.unfocused_ring_look(mark.window))
                };
                look.map_or_else(Vec::new, |look| {
                    let width = manager.focus_ring().width;
                    // Concentric with the window's clip, past its border.
                    let radius = match manager.round_corner_radius(mark.window) {
                        0 => 0,
                        window => window + manager.strip_border_width(mark.window),
                    };
                    rounded_ring_elements(owner, rect, width, radius, look, mark.alpha, view)
                })
            }
            crate::windows::FocusIndicator::None => Vec::new(),
        };
        let clip = slide_clip(manager.window_clip(mark.window), view);
        elements.extend(clip_solids(solids, clip));
    }
    elements
}

/// `elements` cut to `clip`, dropping those entirely outside it.
fn clip_solids(
    elements: Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement>,
    clip: Option<Rectangle<i32, smithay::utils::Physical>>,
) -> Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    use smithay::backend::renderer::element::solid::SolidColorRenderElement;
    use smithay::backend::renderer::element::Element;
    let Some(clip) = clip else {
        return elements;
    };
    elements
        .into_iter()
        .filter_map(|element| {
            let inside = element
                .geometry(1.0.into())
                .intersection(clip)
                .filter(|inside| !inside.is_empty())?;
            Some(SolidColorRenderElement::new(
                element.id().clone(),
                inside,
                element.current_commit(),
                element.color(),
                element.kind(),
            ))
        })
        .collect()
}

/// `rect` with `by` more on every side.
fn grown(rect: Rectangle<i32, Logical>, by: i32) -> Rectangle<i32, Logical> {
    Rectangle::new(
        (rect.loc.x - by, rect.loc.y - by).into(),
        (rect.size.w + 2 * by, rect.size.h + 2 * by).into(),
    )
}

/// niri's border just outside each drawn strip window, the topmost
/// window's first.
fn border_elements(
    manager: &WindowManager,
    state: &State,
    view: View,
    excluded: &HashSet<u64>,
) -> Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    forget_borders(|id| manager.geometry(id).is_some());
    let width = manager.strip_border().width;
    manager
        .bordered_windows()
        .into_iter()
        .rev()
        .filter(|(id, ..)| !excluded.contains(id))
        .flat_map(|(id, rect, alpha)| {
            let look = manager.strip_border_look(state, id);
            clip_solids(
                ring_elements(RingOwner::Border(id), rect, width, look, alpha, view),
                slide_clip(manager.window_clip(id), view),
            )
        })
        .collect()
}

/// The tab indicators of tabbed columns ([`WindowManager::tab_indicators`]),
/// extended before the focus mark so they draw over it.
fn tab_indicator_elements(
    manager: &WindowManager,
    view: View,
    accent: [f32; 3],
    excluded: &HashSet<u64>,
) -> Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    let mut tabs = manager.tab_indicators();
    tabs.retain(|tab| !excluded.contains(&tab.id));
    tab_elements(&tabs, view, accent)
}

/// Tabs as solids: the active one in the accent, the others in the accent
/// dimmed. Both are opaque, so they stay apart over PaperWM's selection,
/// which is the accent too.
fn tab_elements(
    tabs: &[crate::windows::TabIndicator],
    view: View,
    accent: [f32; 3],
) -> Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    use smithay::backend::renderer::element::solid::SolidColorRenderElement;
    use smithay::backend::renderer::element::Id;
    use smithay::backend::renderer::utils::CommitCounter;
    const DIMMED: f32 = 0.35;
    // Stable ids per tab index keep damage tracking quiet at rest. Switching
    // tabs changes only colors, which damage nothing without a new commit.
    thread_local! {
        static SLOTS: std::cell::RefCell<Vec<(Id, CommitCounter, Color32F)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        tabs.iter()
            .enumerate()
            .map(|(index, tab)| {
                // Premultiplied.
                let shade = tab.alpha * if tab.active { 1.0 } else { DIMMED };
                let [r, g, b] = accent.map(|channel| channel * shade);
                let color = Color32F::new(r, g, b, tab.alpha);
                if index == slots.len() {
                    slots.push((Id::new(), CommitCounter::default(), color));
                }
                let (id, commit, last) = &mut slots[index];
                if *last != color {
                    *last = color;
                    commit.increment();
                }
                let rect = tab.rect;
                let geometry = Rectangle::from_extremities(
                    view.physical(f64::from(rect.loc.x), f64::from(rect.loc.y)),
                    view.physical(
                        f64::from(rect.loc.x + rect.size.w),
                        f64::from(rect.loc.y + rect.size.h),
                    ),
                );
                SolidColorRenderElement::new(
                    id.clone(),
                    geometry,
                    *commit,
                    color,
                    Kind::Unspecified,
                )
            })
            .collect()
    })
}

#[cfg(test)]
mod tab_indicator_tests {
    use super::*;
    use smithay::backend::renderer::element::Element;

    /// Switching tabs moves no segment, so only a new commit repaints them.
    #[test]
    fn switching_tabs_recolors_and_damages_both_segments() {
        let view = View {
            offset: (0, 0),
            scale: 2.0,
        };
        let tab = |y, active| crate::windows::TabIndicator {
            id: y as u64,
            rect: Rectangle::new((7, y).into(), (4, 100).into()),
            active,
            alpha: 1.0,
        };
        let accent = [0.2, 0.4, 0.8];
        let first = tab_elements(&[tab(0, true), tab(104, false)], view, accent);
        let still = tab_elements(&[tab(0, true), tab(104, false)], view, accent);
        let switched = tab_elements(&[tab(0, false), tab(104, true)], view, accent);
        assert_eq!(
            first[1].geometry(1.0.into()),
            Rectangle::new((14, 208).into(), (8, 200).into())
        );
        assert_eq!(first[0].color(), Color32F::new(0.2, 0.4, 0.8, 1.0));
        assert_ne!(first[0].color(), first[1].color());
        assert_eq!(first[0].color(), switched[1].color());
        assert_eq!(first[1].color(), switched[0].color());
        for index in 0..2 {
            assert_eq!(first[index].id(), switched[index].id());
            assert_eq!(first[index].current_commit(), still[index].current_commit());
            assert_ne!(
                first[index].current_commit(),
                switched[index].current_commit()
            );
        }
    }
}

/// PaperWM's selection ([`crate::focus_selection`]): the accent, half
/// opaque with a soft edge (opaque with a plain edge in high contrast),
/// as a rounded rectangle around `rect`, the focused window, in the size
/// and corner radius of `style`.
fn selection_elements(
    owner: RingOwner,
    rect: Rectangle<i32, Logical>,
    style: crate::windows::SelectionStyle,
    accent: [f32; 3],
    high_contrast: bool,
    alpha: f32,
    view: View,
) -> Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    use crate::focus_selection::{pieces, FEATHER, OPACITY};
    use smithay::backend::renderer::element::solid::SolidColorRenderElement;
    use smithay::backend::renderer::element::Id;
    use smithay::backend::renderer::utils::CommitCounter;
    let p = style.size;
    if p <= 0 {
        return Vec::new();
    }
    let outer = Rectangle::from_extremities(
        view.physical(f64::from(rect.loc.x - p), f64::from(rect.loc.y - p)),
        view.physical(
            f64::from(rect.loc.x + rect.size.w + p),
            f64::from(rect.loc.y + rect.size.h + p),
        ),
    );
    let radius = style.outer_radius() * view.scale;
    let (ramp, opacity) = if high_contrast {
        (1.0, 1.0)
    } else {
        (1.0 + FEATHER * view.scale, OPACITY)
    };
    let [r, g, b] = accent;
    // Stable ids per piece index keep damage tracking quiet at rest. A new
    // look can leave a piece in place with another colour or coverage, so
    // it damages the selection through a new commit.
    type Look = (crate::windows::SelectionStyle, [f32; 3], f32);
    #[derive(Default)]
    struct SelectionTrack {
        ids: Vec<Id>,
        commit: CommitCounter,
        look: Option<Look>,
    }
    thread_local! {
        static TRACKS: std::cell::RefCell<std::collections::HashMap<RingOwner, SelectionTrack>> =
            std::cell::RefCell::default();
    }
    let opacity = opacity * alpha;
    let pieces = pieces(outer, radius, ramp);
    TRACKS.with_borrow_mut(|tracks| {
        let track = tracks.entry(owner).or_default();
        let look = Some((style, accent, opacity));
        if track.look != look {
            track.look = look;
            track.commit.increment();
        }
        while track.ids.len() < pieces.len() {
            track.ids.push(Id::new());
        }
        let commit = track.commit;
        pieces
            .into_iter()
            .zip(track.ids.iter())
            .map(|((geo, coverage), id)| {
                // Premultiplied.
                let a = opacity * coverage;
                SolidColorRenderElement::new(
                    id.clone(),
                    geo,
                    commit,
                    Color32F::new(r * a, g * a, b * a, a),
                    Kind::Unspecified,
                )
            })
            .collect()
    })
}

#[cfg(test)]
mod selection_style_tests {
    use super::*;
    use crate::windows::SelectionStyle;
    use smithay::backend::renderer::element::solid::SolidColorRenderElement;
    use smithay::backend::renderer::element::Element;
    use smithay::utils::Physical;

    const VIEW: View = View {
        offset: (0, 0),
        scale: 1.0,
    };
    const ACCENT: [f32; 3] = [0.2, 0.4, 0.8];

    fn draw(style: SelectionStyle) -> Vec<SolidColorRenderElement> {
        let rect = Rectangle::new((100, 50).into(), (300, 200).into());
        selection_elements(RingOwner::Focus, rect, style, ACCENT, false, 1.0, VIEW)
    }

    /// The rectangle all the pieces fill.
    fn extents(elements: &[SolidColorRenderElement]) -> Option<Rectangle<i32, Physical>> {
        elements
            .iter()
            .map(|element| element.geometry(1.0.into()))
            .reduce(|all, geo| all.merge(geo))
    }

    /// The opacity drawn at one pixel.
    fn alpha(elements: &[SolidColorRenderElement], x: i32, y: i32) -> f32 {
        elements
            .iter()
            .find(|element| element.geometry(1.0.into()).contains((x, y)))
            .map_or(0.0, |element| element.color().a())
    }

    #[test]
    fn selection_size_changes_the_drawn_extents() {
        let sized = |size| {
            extents(&draw(SelectionStyle {
                size,
                ..SelectionStyle::default()
            }))
        };
        // By default 10px past the window, with 25px corners.
        assert_eq!(SelectionStyle::default().outer_radius(), 25.0);
        assert_eq!(
            extents(&draw(SelectionStyle::default())),
            Some(Rectangle::new((90, 40).into(), (320, 220).into()))
        );
        assert_eq!(
            sized(14),
            Some(Rectangle::new((86, 36).into(), (328, 228).into()))
        );
        assert_eq!(sized(0), None);
    }

    #[test]
    fn selection_radius_shapes_the_drawn_corner() {
        let square = SelectionStyle {
            radius: 0,
            ..SelectionStyle::default()
        };
        let explicit = SelectionStyle {
            radius: 25,
            ..SelectionStyle::default()
        };
        // 5px inside the outer corner at (90, 40).
        assert_eq!(alpha(&draw(SelectionStyle::default()), 95, 45), 0.0);
        assert_eq!(alpha(&draw(explicit), 95, 45), 0.0);
        assert_eq!(alpha(&draw(square), 95, 45), 0.5);
    }

    /// A piece can keep its place while its colour or coverage changes, so
    /// only a new commit repaints it.
    #[test]
    fn a_new_selection_style_damages_the_drawn_selection() {
        let rect = Rectangle::new((100, 50).into(), (300, 200).into());
        let commit = |style, accent, high_contrast| {
            let elements = selection_elements(
                RingOwner::Focus,
                rect,
                style,
                accent,
                high_contrast,
                1.0,
                VIEW,
            );
            let commit = elements[0].current_commit();
            assert!(elements.iter().all(|e| e.current_commit() == commit));
            commit
        };
        let default = SelectionStyle::default();
        let wide = SelectionStyle {
            size: 14,
            ..default
        };
        let square = SelectionStyle { radius: 0, ..wide };
        let red = [1.0, 0.0, 0.0];
        let mut last = commit(default, ACCENT, false);
        for (style, accent, high_contrast) in [
            (wide, ACCENT, false),
            (square, ACCENT, false),
            (square, red, false),
            (square, red, true),
        ] {
            let changed = commit(style, accent, high_contrast);
            assert_ne!(changed, last, "{style:?} {accent:?} {high_contrast}");
            assert_eq!(commit(style, accent, high_contrast), changed);
            last = changed;
        }
    }

    #[test]
    fn selection_keys_clamp_to_their_ranges() {
        let style = |size, radius| SelectionStyle { size, radius };
        assert_eq!(SelectionStyle::from_keys(10, -1), SelectionStyle::default());
        assert_eq!(SelectionStyle::from_keys(-3, -9), style(0, -1));
        assert_eq!(SelectionStyle::from_keys(500, 500), style(64, 128));
    }
}

/// What a ring is drawn for. Each owner's ring has its own element ids
/// and commits, so rings drawn together do not damage each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RingOwner {
    /// The focus indicator.
    Focus,
    /// The mark of a workspace that is not focused, while it slides.
    Workspace(u32),
    /// The border of a window.
    Border(u64),
}

/// What damage tracking knows a ring by, kept between frames.
#[derive(Default)]
struct RingTrack {
    /// One per piece index.
    ids: Vec<smithay::backend::renderer::element::Id>,
    commit: smithay::backend::renderer::utils::CommitCounter,
    /// The look the last commit was for.
    look: Option<RingLook>,
}

/// The colour a ring is drawn in, and the gradient that replaces it with
/// the logical size it spans.
type RingLook = (
    Color32F,
    Option<(crate::windows::Gradient, smithay::utils::Size<i32, Logical>)>,
);

thread_local! {
    static RINGS: std::cell::RefCell<std::collections::HashMap<RingOwner, RingTrack>> =
        std::cell::RefCell::default();
}

/// Forget the borders of the windows that are gone.
fn forget_borders(exists: impl Fn(u64) -> bool) {
    RINGS.with_borrow_mut(|rings| {
        rings.retain(|owner, _| match owner {
            RingOwner::Focus | RingOwner::Workspace(_) => true,
            RingOwner::Border(id) => exists(*id),
        });
    });
}

/// A ring `width` logical pixels wide just outside `rect`, as four
/// solids: top, bottom, left and right. A gradient replaces `color` and
/// splits each of them into [`gradient_segments`].
fn ring_elements(
    owner: RingOwner,
    rect: Rectangle<i32, Logical>,
    width: i32,
    look: ([f32; 3], Option<crate::windows::Gradient>),
    alpha: f32,
    view: View,
) -> Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    rounded_ring_elements(owner, rect, width, 0, look, alpha, view)
}

/// [`ring_elements`] with the ring's inner corners rounded to `radius`
/// logical pixels and its outer corners to `radius + width`, concentric
/// with a rounded window. 0 keeps the corners square.
fn rounded_ring_elements(
    owner: RingOwner,
    rect: Rectangle<i32, Logical>,
    width: i32,
    radius: i32,
    (color, gradient): ([f32; 3], Option<crate::windows::Gradient>),
    alpha: f32,
    view: View,
) -> Vec<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    use smithay::backend::renderer::element::solid::SolidColorRenderElement;
    use smithay::backend::renderer::element::Id;
    if width <= 0 {
        return Vec::new();
    }
    let outer = view.physical(f64::from(rect.loc.x - width), f64::from(rect.loc.y - width));
    let outer_end = view.physical(
        f64::from(rect.loc.x + rect.size.w + width),
        f64::from(rect.loc.y + rect.size.h + width),
    );
    let r = Rectangle::from_extremities(outer, outer_end);
    let b = (f64::from(width) * view.scale).round().max(1.0) as i32;
    let (w, h) = (r.size.w, r.size.h);
    if w <= 2 * b || h <= 2 * b {
        return Vec::new();
    }
    // Premultiplied.
    let [red, green, blue] = color.map(|channel| channel * alpha);
    let color = Color32F::new(red, green, blue, alpha);
    let at = |x: i32, y: i32, w: i32, h: i32| -> Rectangle<i32, smithay::utils::Physical> {
        Rectangle::new((r.loc.x + x, r.loc.y + y).into(), (w, h).into())
    };
    let sides: Vec<_> = if radius > 0 {
        rounded_band(w, h, b, (f64::from(radius) * view.scale).round() as i32)
            .into_iter()
            .map(|(x, y, w, h)| (at(x, y, w, h), w >= h))
            .collect()
    } else {
        vec![
            (at(0, 0, w, b), true),
            (at(0, h - b, w, b), true),
            (at(0, b, b, h - 2 * b), false),
            (at(w - b, b, b, h - 2 * b), false),
        ]
    };
    let pieces: Vec<_> = match gradient {
        None => sides.into_iter().map(|(side, _)| (side, color)).collect(),
        Some(gradient) => sides
            .into_iter()
            .flat_map(|(side, across)| gradient_segments(side, across, r, gradient))
            .map(|(side, color)| (side, color * alpha))
            .collect(),
    };
    // Stable ids per piece index keep damage tracking quiet at rest. A new
    // colour moves nothing, so it damages the ring only through a new
    // commit, and so does a resize that recolours a segment in place. The
    // size is logical: outputs at different scales share the commit.
    RINGS.with_borrow_mut(|rings| {
        let track = rings.entry(owner).or_default();
        let size = smithay::utils::Size::from((rect.size.w + 2 * width, rect.size.h + 2 * width));
        let look = Some((color, gradient.map(|gradient| (gradient, size))));
        if track.look != look {
            track.look = look;
            track.commit.increment();
        }
        while track.ids.len() < pieces.len() {
            track.ids.push(Id::new());
        }
        let commit = track.commit;
        pieces
            .into_iter()
            .zip(track.ids.iter())
            .map(|((geo, color), id)| {
                SolidColorRenderElement::new(id.clone(), geo, commit, color, Kind::Unspecified)
            })
            .collect()
    })
}

/// The band `b` thick inside a `w` by `h` rounded rectangle whose corners
/// have radius `inner + b`, and outside the concentric rectangle of corner
/// radius `inner`, as non-overlapping `(x, y, w, h)` rectangles in pixels
/// from its corner. A pixel is in when its centre is. Rows that differ
/// only at the arcs are cut at the arcs' ends and rows alike are merged,
/// so the count follows the corners, not the window.
fn rounded_band(w: i32, h: i32, b: i32, inner: i32) -> Vec<(i32, i32, i32, i32)> {
    let half = f64::from(w.min(h)) / 2.0;
    let outer_radius = (f64::from(inner + b)).min(half);
    let inner_radius = f64::from(inner).min(outer_radius - f64::from(b)).max(0.0);
    // An odd `w` narrower than both corners would put the cuts out of order.
    let cut = (outer_radius.ceil() as i32).min(w / 2);
    // First pixel whose centre is inside a corner arc of `radius` centred
    // `radius` from the edge at `edge`, in the row whose centre is `yc`.
    let start = |edge: i32, radius: f64, yc: f64| -> i32 {
        let top = f64::from(edge) + radius;
        let bottom = f64::from(h - edge) - radius;
        let dy = if yc < top {
            top - yc
        } else if yc > bottom {
            yc - bottom
        } else {
            return edge;
        };
        let reach = (radius * radius - dy * dy).max(0.0).sqrt();
        ((f64::from(edge) + radius - reach - 0.5).ceil() as i32).max(edge)
    };
    let mut rects: Vec<(i32, i32, i32, i32)> = Vec::new();
    // Rectangles that ended on the previous row, by x and width.
    let mut open: std::collections::HashMap<(i32, i32), usize> = std::collections::HashMap::new();
    for y in 0..h {
        let yc = f64::from(y) + 0.5;
        let x0 = start(0, outer_radius, yc);
        let runs = if y < b || y >= h - b {
            vec![(x0, w - 2 * x0)]
        } else {
            let x1 = start(b, inner_radius, yc).max(x0);
            vec![(x0, x1 - x0), (w - x1, x1 - x0)]
        };
        let mut next = std::collections::HashMap::new();
        for (x, width) in runs {
            let end = x + width;
            let mut bounds = vec![x];
            bounds.extend([cut, w - cut].into_iter().filter(|c| *c > x && *c < end));
            bounds.push(end);
            for pair in bounds.windows(2) {
                let key = (pair[0], pair[1] - pair[0]);
                if key.1 <= 0 {
                    continue;
                }
                let index = match open.get(&key) {
                    Some(index) => {
                        rects[*index].3 += 1;
                        *index
                    }
                    None => {
                        rects.push((key.0, y, key.1, 1));
                        rects.len() - 1
                    }
                };
                next.insert(key, index);
            }
        }
        open = next;
    }
    rects
}

/// One side of a ring as adjoining solids, split along x (`across`) or y,
/// each in the colour `gradient` has at its centre within `outer`, the
/// whole ring.
fn gradient_segments(
    side: Rectangle<i32, smithay::utils::Physical>,
    across: bool,
    outer: Rectangle<i32, smithay::utils::Physical>,
    gradient: crate::windows::Gradient,
) -> impl Iterator<Item = (Rectangle<i32, smithay::utils::Physical>, Color32F)> {
    const MAX_SEGMENTS: i32 = 64;
    let length = if across { side.size.w } else { side.size.h };
    let count = length.min(MAX_SEGMENTS);
    (0..count).map(move |index| {
        let start = length * index / count;
        let extent = length * (index + 1) / count - start;
        let mut geo = side;
        if across {
            geo.loc.x += start;
            geo.size.w = extent;
        } else {
            geo.loc.y += start;
            geo.size.h = extent;
        }
        // The segment's centre, measured from the ring's.
        let from_center = |loc: i32, size: i32, outer_loc: i32, outer_size: i32| {
            f64::from(loc - outer_loc) + f64::from(size - outer_size) / 2.0
        };
        let center = (
            from_center(geo.loc.x, geo.size.w, outer.loc.x, outer.size.w),
            from_center(geo.loc.y, geo.size.h, outer.loc.y, outer.size.h),
        );
        let size = (f64::from(outer.size.w), f64::from(outer.size.h));
        let [red, green, blue] = gradient.sample(center, size);
        (geo, Color32F::new(red, green, blue, 1.0))
    })
}

#[cfg(test)]
mod focus_ring_tests {
    use super::*;
    use crate::windows::{FocusRing, Gradient};
    use smithay::backend::renderer::element::solid::SolidColorRenderElement;
    use smithay::backend::renderer::element::Element;

    const VIEW: View = View {
        offset: (0, 0),
        scale: 2.0,
    };

    fn draw(ring: FocusRing, active: bool, urgent: bool) -> Vec<SolidColorRenderElement> {
        let rect = Rectangle::new((100, 50).into(), (300, 200).into());
        let look = (ring.color(active, urgent), ring.gradient(active, urgent));
        ring_elements(RingOwner::Focus, rect, ring.width, look, 1.0, VIEW)
    }

    const RED: [f32; 3] = [1.0, 0.0, 0.0];
    const BLUE: [f32; 3] = [0.0, 0.0, 1.0];

    /// A ring 4 wide from red to blue around a column of `size`.
    fn red_to_blue(angle: i32, size: (i32, i32), view: View) -> Vec<SolidColorRenderElement> {
        let rect = Rectangle::new((100, 50).into(), size.into());
        let gradient = Gradient {
            from: RED,
            to: BLUE,
            angle,
        };
        let look = ([0.0; 3], Some(gradient));
        ring_elements(RingOwner::Focus, rect, 4, look, 1.0, view)
    }

    /// The colour drawn at one physical pixel; only one segment may cover it.
    fn at(elements: &[SolidColorRenderElement], x: i32, y: i32) -> Color32F {
        let mut covering = elements
            .iter()
            .filter(|element| element.geometry(1.0.into()).contains((x, y)));
        let color = covering.next().expect("a segment here").color();
        assert!(covering.next().is_none(), "segments overlap at {x},{y}");
        color
    }

    #[test]
    fn focus_ring_gradient_keys_parse_strictly() {
        let gradient = |angle| {
            Some(Gradient {
                from: RED,
                to: BLUE,
                angle,
            })
        };
        assert_eq!(Gradient::parse("#ff0000 #0000ff"), gradient(180));
        assert_eq!(Gradient::parse("#FF0000 #0000ff 90"), gradient(90));
        assert_eq!(Gradient::parse(" #ff0000  #0000ff -45 "), gradient(-45));
        for malformed in [
            "",
            "#ff0000",
            "#ff0000 90",
            "red blue",
            "#ff0000 #00f",
            "#ff0000 #+f00+f",
            "#ff0000#0000ff",
            "#ff0000 #0000ff 45.5",
            "#ff0000 #0000ff 90deg",
            "#ff0000 #0000ff 90 1",
        ] {
            assert_eq!(Gradient::parse(malformed), None, "{malformed:?}");
            let ring = FocusRing::default().with_gradients(malformed, malformed, malformed);
            assert_eq!(ring, FocusRing::default());
            let drawn = draw(ring, true, false);
            assert_eq!(drawn.len(), 4);
            let [r, g, b] = ring.color(true, false);
            assert!(drawn
                .iter()
                .all(|solid| solid.color() == Color32F::new(r, g, b, 1.0)));
        }
    }

    /// The outer ring spans x 192..808 and y 92..508.
    #[test]
    fn focus_ring_gradient_runs_along_its_angle() {
        let red = |color: Color32F| color.r() > 0.95 && color.b() < 0.05;
        let blue = |color: Color32F| color.b() > 0.95 && color.r() < 0.05;
        let down = red_to_blue(180, (300, 200), VIEW);
        for x in [192, 500, 807] {
            assert!(red(at(&down, x, 92)));
            assert!(blue(at(&down, x, 507)));
        }
        let middle = at(&down, 192, 300);
        assert!((middle.r() - 0.5).abs() < 0.02 && (middle.b() - 0.5).abs() < 0.02);
        let right = red_to_blue(90, (300, 200), VIEW);
        for y in [92, 300, 507] {
            assert!(red(at(&right, 192, y)));
            assert!(blue(at(&right, 807, y)));
        }
        let up = red_to_blue(0, (300, 200), VIEW);
        assert!(blue(at(&up, 500, 92)) && red(at(&up, 500, 507)));
        // Diagonally, the ends are the corners.
        let diagonal = red_to_blue(135, (300, 200), VIEW);
        assert!(red(at(&diagonal, 192, 92)) && blue(at(&diagonal, 807, 507)));
    }

    /// A rounded ring is the band between concentric rounded rectangles:
    /// the corner just inside the outer arc is bare, the square ring's is
    /// not, and the straight sides and a gradient's segments are whole.
    #[test]
    fn focus_ring_radius_shapes_the_drawn_corner() {
        let rect = Rectangle::new((100, 50).into(), (300, 200).into());
        let draw = |radius, gradient| {
            let look = (RED, gradient);
            rounded_ring_elements(RingOwner::Focus, rect, 4, radius, look, 1.0, VIEW)
        };
        // The ring spans (192, 92) to (808, 508) physical; 5px inside its
        // corner is past the 2 * (15 + 4) = 38px arc.
        let square = draw(0, None);
        let round = draw(15, None);
        assert_eq!(at(&square, 197, 97).a(), 1.0);
        assert!(round
            .iter()
            .all(|e| !e.geometry(1.0.into()).contains((197, 97))));
        // Mid-side and mid-top are solid, the inside stays open, and the
        // ring is symmetric.
        for (x, y) in [(192, 300), (807, 300), (500, 92), (500, 507)] {
            assert_eq!(at(&round, x, y).a(), 1.0, "{x},{y}");
        }
        assert!(round
            .iter()
            .all(|e| !e.geometry(1.0.into()).contains((500, 300))));
        let covered = |x: i32, y: i32| {
            round
                .iter()
                .filter(|e| e.geometry(1.0.into()).contains((x, y)))
                .count()
        };
        for (x, y) in [(200, 100), (210, 96), (193, 120), (230, 93)] {
            assert_eq!(covered(x, y), covered(999 - x, y), "{x},{y}");
            assert_eq!(covered(x, y), covered(x, 599 - y), "{x},{y}");
        }
        // A gradient spans the rounded ring without overlap or gaps.
        let gradient = Some(Gradient {
            from: RED,
            to: BLUE,
            angle: 180,
        });
        let plain = draw(15, None);
        let graded = draw(15, gradient);
        let area = |elements: &[SolidColorRenderElement]| -> i32 {
            elements
                .iter()
                .map(|e| e.geometry(1.0.into()).size)
                .map(|size| size.w * size.h)
                .sum()
        };
        assert_eq!(area(&graded), area(&plain));
        assert!(area(&plain) < area(&square));
        for element in &plain {
            let side = element.geometry(1.0.into());
            for x in side.loc.x..side.loc.x + side.size.w {
                for y in side.loc.y..side.loc.y + side.size.h {
                    at(&graded, x, y);
                }
            }
        }
        assert!(plain.len() < 400, "{} pieces", plain.len());
    }

    /// A narrow ring of odd width, whose corner arcs meet in the middle
    /// column, still covers each pixel at most once, solid or gradient.
    #[test]
    fn focus_ring_rounded_narrow_odd_width_does_not_overlap() {
        let gradient = Some(Gradient {
            from: RED,
            to: BLUE,
            angle: 180,
        });
        for size in [(29, 200), (29, 29), (31, 40)] {
            let rect = Rectangle::new((100, 50).into(), size.into());
            for gradient in [None, gradient] {
                let look = (RED, gradient);
                let view = View {
                    offset: (0, 0),
                    scale: 1.0,
                };
                let drawn = rounded_ring_elements(RingOwner::Focus, rect, 4, 15, look, 1.0, view);
                let mut seen = std::collections::HashSet::new();
                for element in &drawn {
                    let side = element.geometry(1.0.into());
                    for x in side.loc.x..side.loc.x + side.size.w {
                        for y in side.loc.y..side.loc.y + side.size.h {
                            assert!(seen.insert((x, y)), "{size:?} {gradient:?}: {x},{y} twice");
                        }
                    }
                }
                assert!(!seen.is_empty());
            }
        }
    }

    /// Every ring pixel lies in one segment, and nothing lies elsewhere.
    #[test]
    fn focus_ring_gradient_segments_cover_each_side_exactly() {
        // The second is too short for 64 segments a side.
        for (size, scale) in [((301, 199), 1.25), ((30, 21), 1.0)] {
            let view = View {
                offset: (0, 0),
                scale,
            };
            let rect = Rectangle::new((100, 50).into(), size.into());
            let solids = ring_elements(RingOwner::Focus, rect, 4, (RED, None), 1.0, view);
            let segments = red_to_blue(180, size, view);
            assert_eq!(solids.len(), 4);
            assert!(segments.len() > 4 && segments.len() <= 4 * 64);
            let area = |elements: &[SolidColorRenderElement]| -> i32 {
                elements
                    .iter()
                    .map(|element| element.geometry(1.0.into()).size)
                    .map(|size| size.w * size.h)
                    .sum()
            };
            assert_eq!(area(&segments), area(&solids));
            for solid in &solids {
                let side = solid.geometry(1.0.into());
                for x in side.loc.x..side.loc.x + side.size.w {
                    for y in side.loc.y..side.loc.y + side.size.h {
                        at(&segments, x, y);
                    }
                }
            }
        }
    }

    /// A segment can keep its place while its colour changes, so a new
    /// gradient or logical size needs a new commit; a redraw, a move or
    /// another output's scale must not damage the ring.
    #[test]
    fn focus_ring_gradient_damages_only_what_changes() {
        let commit = |elements: Vec<SolidColorRenderElement>| {
            let commit = elements[0].current_commit();
            assert!(elements.iter().all(|e| e.current_commit() == commit));
            commit
        };
        let size = (300, 200);
        let first = red_to_blue(180, size, VIEW);
        let still = red_to_blue(180, size, VIEW);
        assert!(first.iter().zip(&still).all(|(a, b)| a.id() == b.id()));
        let ids: std::collections::HashSet<_> = first.iter().map(|e| e.id().clone()).collect();
        assert_eq!(ids.len(), first.len(), "each segment has its own id");
        let drawn = commit(first);
        assert_eq!(commit(still), drawn);
        let elsewhere = View {
            offset: (40, 0),
            scale: 1.5,
        };
        assert_eq!(commit(red_to_blue(180, size, elsewhere)), drawn);
        let turned = commit(red_to_blue(90, size, VIEW));
        assert_ne!(turned, drawn);
        let resized = commit(red_to_blue(90, (300, 201), VIEW));
        assert_ne!(resized, turned);
        // Without a gradient a resize needs no commit: the solids move.
        let plain = |size: (i32, i32)| {
            let rect = Rectangle::new((100, 50).into(), size.into());
            let look = ([0.0; 3], None);
            commit(ring_elements(RingOwner::Focus, rect, 4, look, 1.0, VIEW))
        };
        let solid = plain(size);
        assert_ne!(solid, resized);
        assert_eq!(plain((300, 201)), solid);
    }

    #[test]
    fn focus_ring_gradient_follows_the_ring_state() {
        let ring = FocusRing::from_keys(4, "", "", "").with_gradients(
            "#ff0000 #ff0000",
            "#00ff00 #00ff00",
            "#0000ff #0000ff",
        );
        let color = |ring, active, urgent| at(&draw(ring, active, urgent), 192, 92);
        assert_eq!(color(ring, true, false), Color32F::new(1.0, 0.0, 0.0, 1.0));
        assert_eq!(color(ring, false, false), Color32F::new(0.0, 1.0, 0.0, 1.0));
        assert_eq!(color(ring, true, true), Color32F::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(color(ring, false, true), Color32F::new(0.0, 0.0, 1.0, 1.0));
        // A state without a gradient keeps its colour.
        let only_active = FocusRing::default().with_gradients("#ff0000 #0000ff", "", "");
        assert_eq!(draw(only_active, false, false).len(), 4);
        assert!(draw(only_active, true, false).len() > 4);
    }

    #[test]
    fn focus_ring_width_changes_the_drawn_ring() {
        let left = |width| {
            let ring = FocusRing {
                width,
                ..FocusRing::default()
            };
            draw(ring, true, false)
                .get(2)
                .map(|element| element.geometry(1.0.into()))
        };
        // Outside the column, at twice its logical size.
        assert_eq!(
            left(FocusRing::default().width),
            Some(Rectangle::new((192, 100).into(), (8, 400).into()))
        );
        assert_eq!(
            left(10),
            Some(Rectangle::new((180, 100).into(), (20, 400).into()))
        );
        assert_eq!(left(0), None);
    }

    /// A new colour moves nothing, so only a new commit repaints the ring.
    #[test]
    fn focus_ring_colors_change_and_damage_the_drawn_ring() {
        let ring = FocusRing::from_keys(4, "#ff0000", "#00ff00", "#0000ff");
        let active = draw(ring, true, false);
        let still = draw(ring, true, false);
        let inactive = draw(ring, false, false);
        let urgent = draw(ring, true, true);
        for index in 0..4 {
            assert_eq!(active[index].color(), Color32F::new(1.0, 0.0, 0.0, 1.0));
            assert_eq!(inactive[index].color(), Color32F::new(0.0, 1.0, 0.0, 1.0));
            assert_eq!(urgent[index].color(), Color32F::new(0.0, 0.0, 1.0, 1.0));
            assert_eq!(active[index].id(), urgent[index].id());
            assert_eq!(
                active[index].current_commit(),
                still[index].current_commit()
            );
            assert_ne!(
                active[index].current_commit(),
                inactive[index].current_commit()
            );
            assert_ne!(
                inactive[index].current_commit(),
                urgent[index].current_commit()
            );
        }
    }

    #[test]
    fn focus_ring_keys_fall_back_to_niris_defaults() {
        let default = FocusRing::default();
        assert_eq!(FocusRing::from_keys(4, "", "#505050", "#9b0000"), default);
        assert_eq!(FocusRing::from_keys(4, "blue", "", "#12"), default);
        assert_eq!(FocusRing::from_keys(-3, "", "", "").width, 0);
    }

    /// Two windows' borders, and a focus ring, in one frame.
    #[test]
    fn strip_borders_have_their_own_ids_and_stay_quiet_at_rest() {
        let border = FocusRing::border_default().with_keys(8, "#ff0000", "#0000ff", "");
        let rings = |focused: u64, alpha: f32| {
            let mut drawn = Vec::new();
            for id in [1, 2] {
                let rect = Rectangle::new((400 * id as i32, 50).into(), (300, 200).into());
                let look = (border.color(id == focused, false), None);
                let owner = RingOwner::Border(id);
                drawn.push(ring_elements(owner, rect, border.width, look, alpha, VIEW));
            }
            let rect = Rectangle::new((392, 42).into(), (316, 216).into());
            let look = (RED, None);
            drawn.push(ring_elements(RingOwner::Focus, rect, 4, look, 1.0, VIEW));
            drawn
        };
        let commits = |drawn: &[Vec<SolidColorRenderElement>]| -> Vec<_> {
            drawn.iter().map(|ring| ring[0].current_commit()).collect()
        };
        let first = rings(1, 1.0);
        let still = rings(1, 1.0);
        let ids: std::collections::HashSet<_> =
            first.iter().flatten().map(|e| e.id().clone()).collect();
        assert_eq!(ids.len(), 12, "every solid has its own id");
        for (a, b) in first.iter().flatten().zip(still.iter().flatten()) {
            assert_eq!(a.id(), b.id());
            assert_eq!(a.current_commit(), b.current_commit());
        }
        // Focus moving recolours both borders and leaves the ring alone.
        let moved = rings(2, 1.0);
        let (before, after) = (commits(&still), commits(&moved));
        assert_ne!(before[0], after[0]);
        assert_ne!(before[1], after[1]);
        assert_eq!(before[2], after[2]);
        // A workspace crossfade fades them, premultiplied.
        let faded = rings(2, 0.5);
        assert_eq!(faded[1][0].color(), Color32F::new(0.5, 0.0, 0.0, 0.5));
        assert_ne!(commits(&faded)[1], after[1]);
        // A window that is gone leaves nothing behind.
        forget_borders(|id| id == 2);
        let kept = RINGS.with_borrow(|rings| {
            [RingOwner::Focus, RingOwner::Border(1), RingOwner::Border(2)]
                .map(|owner| rings.contains_key(&owner))
        });
        assert_eq!(kept, [true, false, true]);
    }

    #[test]
    fn strip_border_keys_fall_back_to_niris_defaults() {
        let default = FocusRing::border_default();
        assert_eq!(default.width, 0, "niri's border is off by default");
        assert_eq!(
            default.with_keys(0, "#ffc87f", "#505050", "#9b0000"),
            default
        );
        assert_eq!(default.with_keys(0, "orange", "", "#12"), default);
        assert_eq!(default.with_keys(5000, "", "", "").width, 1024);
    }
}

/// Window and layer-shell elements for one output whose top-left sits
/// at `offset` in the global space. Empty while content is hidden
/// (locked): nothing beneath the lock surface may show. `split` is the
/// window being dragged over a snap edge: it and everything above it
/// draw over the tile preview. `excluded` are the windows a capture leaves
/// out ([`WindowManager::capture_excluded`]); the screen leaves out none.
/// Whether a scene draws the windows that are already gone: the
/// retained frames of closing (and dead minimizing) windows, which
/// `window_lifecycle` fades out after the client has unmapped them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ghosts {
    /// The screen as shown, and moving captures (screen casts, the
    /// monitor-change fade) that follow it frame by frame.
    Drawn,
    /// A still picture of the screen (a screenshot, the screenshot UI's
    /// frozen screen): a window that has closed is not in it, even while
    /// its close effect is still fading on screen. Without this, the
    /// portal's "Allow Apps to Take Screenshots?" dialog, closed by the
    /// very click that starts the capture, came out half faded over the
    /// picture (himachal, 2026-12-04).
    Omitted,
}

impl Ghosts {
    pub(crate) fn drawn(self) -> bool {
        self == Self::Drawn
    }
}

/// Per-output workspace slide distance for `workspace_slide.in_flight.per_output`.
fn per_output_slide_distances(
    sizes: &[(String, (i32, i32))],
    axis: crate::workspace_slide::Axis,
    primary: Option<&str>,
    only_on_primary: bool,
) -> serde_json::Map<String, serde_json::Value> {
    sizes
        .iter()
        .map(|(name, size)| {
            let distance = if only_on_primary && primary != Some(name.as_str()) {
                0
            } else {
                axis.distance(*size)
            };
            (name.clone(), serde_json::json!(distance))
        })
        .collect()
}

/// Output clip rectangle in `view`'s physical pixel coordinates while a
/// per-monitor workspace slide is running (`workspaceAnimation.js:17-24,201-212`).
pub(crate) fn slide_clip(
    rect: Option<Rectangle<i32, Logical>>,
    view: View,
) -> Option<Rectangle<i32, smithay::utils::Physical>> {
    rect.map(|rect| {
        let from = view.physical(f64::from(rect.loc.x), f64::from(rect.loc.y));
        let to = view.physical(
            f64::from(rect.loc.x + rect.size.w),
            f64::from(rect.loc.y + rect.size.h),
        );
        Rectangle::from_extremities(from, to)
    })
}

/// What a miniature drawn in `slot` is cut to: that rectangle, and the
/// output a workspace switch slides on (`slide`, from [`slide_clip`]).
/// `None` when nothing of it shows.
fn stash_clip(
    slot: Rectangle<i32, Logical>,
    slide: Option<Rectangle<i32, smithay::utils::Physical>>,
    view: View,
) -> Option<Rectangle<i32, smithay::utils::Physical>> {
    let slot = slide_clip(Some(slot), view)?;
    match slide {
        Some(output) => slot.intersection(output).filter(|clip| !clip.is_empty()),
        None => Some(slot),
    }
}

/// Stacks the window, stash and popup layers bottom to top, each a list of
/// elements with the owner of each. In scroll mode, and while there is a
/// stash, the popups of ordinary windows go above every window and
/// miniature, as input picks them first.
fn stack_layers<E, O>(
    windows: (Vec<E>, Vec<O>),
    stash: (Vec<E>, Vec<O>),
    popups: (Vec<E>, Vec<O>),
) -> (Vec<E>, Vec<O>) {
    let (mut elements, mut owners) = windows;
    for (layer, layer_owners) in [stash, popups] {
        elements.extend(layer);
        owners.extend(layer_owners);
    }
    (elements, owners)
}

#[allow(clippy::too_many_arguments)]
fn scene_elements(
    renderer: &mut GlesRenderer,
    manager: &WindowManager,
    mipmaps: &mut crate::scaled_surface::Mipmaps,
    menu_close: &crate::menu_close::MenuClose,
    state: &State,
    view: View,
    show_content: bool,
    overview: Option<&crate::overview::OverviewLayout>,
    lock: Option<(
        &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        crate::transitions::CurtainFrame,
        i32,
    )>,
    split: Option<&smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
    ghosts: Ghosts,
    excluded: &HashSet<u64>,
) -> Scene {
    if !show_content {
        // Locked: only the shell's lock surface for this output, at its
        // origin (ext-session-lock) less the curtain's lift; nothing
        // else may show.
        return Scene::flat(
            lock.map(|(surface, curtain, height)| {
                render_elements_from_surface_tree(
                    renderer,
                    surface,
                    (0, -curtain.lift_px(height)),
                    view.scale,
                    curtain.alpha,
                    Kind::Unspecified,
                )
            })
            .unwrap_or_default(),
        )
        .with_blur(state, view.scale, false);
    }
    if overview.is_some() {
        // Overview (#54): windows are drawn as rescaled previews in
        // their own pass (`preview_elements`); here only the shell's
        // layers (and their popovers) go on top.
        let mut elements = Vec::new();
        for (surface, (x, y), _) in crate::layer::layer_layout(state) {
            // Only over its window, not the window's preview.
            if state.close_dialog_window(&surface).is_some() {
                continue;
            }
            elements.extend(surface_tree_bottom_to_top(
                renderer,
                &surface,
                view.physical(f64::from(x), f64::from(y)),
                view.scale,
                1.0,
            ));
            for popup in crate::popup::placed_popups(&surface, (x, y).into(), false) {
                elements.extend(surface_tree_bottom_to_top(
                    renderer,
                    &popup.surface,
                    view.physical(f64::from(popup.origin.x), f64::from(popup.origin.y)),
                    view.scale,
                    1.0,
                ));
            }
        }
        let mut scene = Scene::flat(crate::layer::front_to_back(elements));
        // For the previews, drawn beneath this scene.
        scene.dim_program = dim_program(renderer, manager);
        return scene.with_blur(state, view.scale, true);
    }
    let mut elements: Vec<PreviewElement> = Vec::new();
    let mut owners: Vec<Option<u64>> = Vec::new();
    let mut stashed_elements = Vec::new();
    let mut stashed_owners = Vec::new();
    // Ordinary windows' popups, held back in scroll mode, where the strip's
    // column order would put a neighbour over a menu, and while there is a
    // stash.
    let mut popup_elements = Vec::new();
    let mut popup_owners = Vec::new();
    let popups_on_top = manager.session_mode() == crate::windows::SessionMode::Scroll
        || manager
            .render_entries()
            .iter()
            .any(|(id, _, _)| crate::window_lifecycle::miniature_on_top(manager, *id));
    // Bottom-to-top index where the dragged window starts.
    let mut split_from = None;
    let tree = |renderer: &mut GlesRenderer,
                elements: &mut Vec<PreviewElement>,
                surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
                at: Point<i32, Logical>,
                scale: (f64, f64),
                alpha: f32,
                clip: Option<Rectangle<i32, smithay::utils::Physical>>| {
        let origin = view.physical(f64::from(at.x), f64::from(at.y));
        let placement = crate::scaled_surface::Placement::about(origin, scale, view.scale);
        elements.extend(
            surface_tree_bottom_to_top(renderer, surface, origin, view.scale, alpha)
                .into_iter()
                .map(|element| {
                    crate::scaled_surface::ScaledSurface::new(element, placement).clipped(clip)
                }),
        );
    };
    // A hung window's close dialog, right above the window as a child of
    // its actor is in GNOME (closeDialog.js).
    let close_dialog =
        |renderer: &mut GlesRenderer,
         elements: &mut Vec<PreviewElement>,
         id: u64,
         clip: Option<Rectangle<i32, smithay::utils::Physical>>| {
            let Some(dialog) = manager.close_dialog_drawn(state, id) else {
                return;
            };
            let at = dialog.placement;
            let placement = lifecycle_placement(view, at.origin, at.scale);
            elements.extend(
                surface_tree_bottom_to_top(
                    renderer,
                    &dialog.surface,
                    placement.anchor,
                    view.scale,
                    dialog.alpha,
                )
                .into_iter()
                .map(|e| crate::scaled_surface::ScaledSurface::new(e, placement).clipped(clip)),
            );
        };
    // Size-change snapshots with the bottom-to-top index they sit at.
    let mut snapshots = Vec::new();
    // The snapshots among them whose corners are clipped round (#3511).
    let mut snapshot_corners = Vec::new();
    for (id, window, geometry) in manager.render_entries() {
        let clip = slide_clip(manager.window_clip(id), view);
        for ghost in manager
            .window_lifecycle()
            .ghosts()
            .filter(|g| ghosts.drawn() && !excluded.contains(&g.id) && g.before == Some(id))
        {
            snapshots.extend(
                manager
                    .window_lifecycle()
                    .element(ghost, renderer, view)
                    .map(|e| (elements.len(), e, 1.0)),
            );
        }
        // Hidden from this capture, popups and close dialog included. Its
        // place in the stack still counts for the ghosts above.
        if excluded.contains(&id) {
            continue;
        }
        // Unassociated X11 windows contribute no surface yet and
        // render nothing this frame.
        if let Some(surface) = window.wl_surface() {
            if split_from.is_none() && split.is_some_and(|s| *s == *surface) {
                split_from = Some(elements.len());
            }
            let buffer_size =
                crate::windows::buffer_size(surface.as_ref()).unwrap_or(geometry.size);
            if let Some(miniature) =
                crate::window_lifecycle::miniature(manager, id, &surface, buffer_size)
            {
                let Some(clip) = stash_clip(miniature.clip, clip, view) else {
                    continue;
                };
                let buffer = miniature.buffer;
                let origin = view.physical_f64(buffer.loc.x, buffer.loc.y);
                let anchor = origin.to_i32_round();
                let placement = crate::scaled_surface::Placement {
                    anchor,
                    origin,
                    scale: (
                        buffer.size.w / f64::from(buffer_size.w.max(1)),
                        buffer.size.h / f64::from(buffer_size.h.max(1)),
                    )
                        .into(),
                    output_scale: view.scale.into(),
                };
                let alpha = miniature.alpha * manager.render_alpha(&window);
                // Under a window that covers it, it keeps its place in the
                // stack instead of going above every window.
                let (layer, layer_owners) = if miniature.on_top {
                    (&mut stashed_elements, &mut stashed_owners)
                } else {
                    (&mut elements, &mut owners)
                };
                for element in
                    surface_tree_bottom_to_top(renderer, &surface, anchor, view.scale, alpha)
                {
                    layer.push(
                        crate::scaled_surface::ScaledSurface::minified(
                            element, placement, renderer, mipmaps,
                        )
                        .clipped(Some(clip)),
                    );
                }
                layer_owners.resize(layer.len(), Some(id));
                continue;
            }
            let buffer_geometry = Rectangle::new(
                crate::popup::surface_origin(&surface, geometry.loc),
                buffer_size,
            );
            if let Some((r, fade)) = manager
                .window_lifecycle()
                .minimizing_frame(id, buffer_geometry.to_f64())
            {
                let scale = (
                    r.size.w / f64::from(buffer_size.w),
                    r.size.h / f64::from(buffer_size.h),
                );
                let placement = lifecycle_placement(view, r.loc, scale);
                let first = elements.len();
                for e in surface_tree_bottom_to_top(
                    renderer,
                    &surface,
                    placement.anchor,
                    view.scale,
                    fade,
                ) {
                    elements.push(
                        crate::scaled_surface::ScaledSurface::new(e, placement).clipped(clip),
                    );
                }
                round_window_corners(renderer, manager, id, &window, &mut elements[first..]);
                owners.resize(elements.len(), Some(id));
                continue;
            }
            if let Some((mut frame, snapshot)) = manager.size_changes().frame(id) {
                // A workspace switch carries the transition along with its
                // window: the live frame and the snapshot above it.
                let slide = manager.slide_offset(id).to_f64();
                frame.live.loc += slide;
                frame.snapshot.loc += slide;
                let alpha = manager.render_alpha(&window);
                frame.snapshot_alpha *= alpha;
                // GNOME's size-change transition (#496): the live window
                // eased (never scaled past its size), the old frame
                // fading over it. Popups wait for the window to land.
                if frame.live_visible {
                    let geo = crate::popup::window_geometry_loc(&surface);
                    let (sx, sy) = frame.live_scale;
                    let placement = lifecycle_placement(
                        view,
                        (
                            frame.live.loc.x - f64::from(geo.x) * sx,
                            frame.live.loc.y - f64::from(geo.y) * sy,
                        )
                            .into(),
                        (sx, sy),
                    );
                    let first = elements.len();
                    for e in surface_tree_bottom_to_top(
                        renderer,
                        &surface,
                        placement.anchor,
                        view.scale,
                        alpha,
                    ) {
                        elements.push(
                            crate::scaled_surface::ScaledSurface::new(e, placement).clipped(clip),
                        );
                    }
                    round_window_corners(renderer, manager, id, &window, &mut elements[first..]);
                }
                // The old frame has the window's square corners too.
                let corner = rounded_corner(renderer, manager, id);
                snapshots.extend(
                    crate::size_change::snapshot_element(renderer, snapshot, &frame, view, clip)
                        .map(|element| {
                            if let (Some(corner), Some(whole)) = (
                                corner.clone(),
                                crate::size_change::snapshot_destination(&frame, view),
                            ) {
                                snapshot_corners.push((
                                    smithay::backend::renderer::element::Element::id(&element)
                                        .clone(),
                                    corner,
                                    snapshot_clip_area(&window, whole.size),
                                ));
                            }
                            (elements.len(), element, manager.modal_dim().multiplier(id))
                        }),
                );
                close_dialog(renderer, &mut elements, id, clip);
                owners.resize(elements.len(), Some(id));
                continue;
            }
            let buffer_size =
                crate::windows::buffer_size(surface.as_ref()).unwrap_or(geometry.size);
            let buffer_geometry = Rectangle::new(
                crate::popup::surface_origin(&surface, geometry.loc),
                buffer_size,
            );
            if let Some((r, fade)) = manager
                .window_lifecycle()
                .restoring_frame(id, buffer_geometry.to_f64())
            {
                let scale = (
                    r.size.w / f64::from(buffer_size.w),
                    r.size.h / f64::from(buffer_size.h),
                );
                let placement = lifecycle_placement(view, r.loc, scale);
                let alpha = fade * manager.render_alpha(&window);
                let first = elements.len();
                for e in surface_tree_bottom_to_top(
                    renderer,
                    &surface,
                    placement.anchor,
                    view.scale,
                    alpha,
                ) {
                    elements.push(
                        crate::scaled_surface::ScaledSurface::new(e, placement).clipped(clip),
                    );
                }
                round_window_corners(renderer, manager, id, &window, &mut elements[first..]);
                close_dialog(renderer, &mut elements, id, clip);
                owners.resize(elements.len(), Some(id));
                continue;
            }
            if let Some(frame) = manager.window_lifecycle().opening_frame(id) {
                // GNOME scales the whole actor, client shadows included, so
                // the pivot sits on the buffer rect (windowManager.js:1514).
                let r = crate::window_lifecycle::rect(buffer_geometry, frame);
                let placement = lifecycle_placement(view, r.loc, frame.scale);
                let alpha = frame.alpha * manager.render_alpha(&window);
                let first = elements.len();
                for e in surface_tree_bottom_to_top(
                    renderer,
                    &surface,
                    placement.anchor,
                    view.scale,
                    alpha,
                ) {
                    elements.push(
                        crate::scaled_surface::ScaledSurface::new(e, placement).clipped(clip),
                    );
                }
                round_window_corners(renderer, manager, id, &window, &mut elements[first..]);
                close_dialog(renderer, &mut elements, id, clip);
                owners.resize(elements.len(), Some(id));
                continue;
            }
            // A window springing to its place in the mosaic is scaled with
            // its shadow, its frame's corner where the spring has it.
            let placement = manager.surface_placement(id, &surface, geometry);
            let committed_width = window.geometry().size.w;
            let scale = if manager.session_mode() == crate::windows::SessionMode::Scroll
                && !manager.floats_over_strip(id)
                && committed_width > 0
            {
                (f64::from(geometry.size.w) / f64::from(committed_width), 1.0)
            } else {
                placement.scale
            };
            let at = placement.origin.to_i32_round();
            // Below 1 only while a fade-only workspace switch crossfades.
            let alpha = manager.render_alpha(&window);
            let first = elements.len();
            tree(renderer, &mut elements, &surface, at, scale, alpha, clip);
            round_window_corners(renderer, manager, id, &window, &mut elements[first..]);
            close_dialog(renderer, &mut elements, id, clip);
            // Popups (#88) right above their window at their anchors, or
            // above every window while `popups_on_top` (`stack_layers`).
            for popup in manager.window_popups(id, &surface, geometry) {
                tree(
                    renderer,
                    if popups_on_top {
                        &mut popup_elements
                    } else {
                        &mut elements
                    },
                    &popup.surface,
                    popup.origin,
                    (1.0, 1.0),
                    alpha,
                    clip,
                );
            }
            owners.resize(elements.len(), Some(id));
            popup_owners.resize(popup_elements.len(), Some(id));
        }
    }
    let (mut elements, mut owners) = stack_layers(
        (elements, owners),
        (stashed_elements, stashed_owners),
        (popup_elements, popup_owners),
    );
    let rendered_ids: Vec<_> = manager.render_entries().iter().map(|e| e.0).collect();
    for ghost in manager.window_lifecycle().ghosts().filter(|g| {
        ghosts.drawn()
            && !excluded.contains(&g.id)
            && g.before.is_none_or(|id| !rendered_ids.contains(&id))
    }) {
        snapshots.extend(
            manager
                .window_lifecycle()
                .element(ghost, renderer, view)
                .map(|e| (elements.len(), e, 1.0)),
        );
    }
    // The strip's edge preview, over the windows and under the shell.
    // Its window counts as off screen, so these elements have no owner.
    if let Some(preview) = manager.edge_preview(state) {
        let front = previews_to_elements(renderer, mipmaps, manager, view, &[preview], excluded);
        elements.extend(front.into_iter().rev());
        owners.resize(elements.len(), None);
    }
    // Unmanaged X11 windows (menus, tooltips) sit above every window and
    // the shell's Top layer (the top bar), below its Overlay layer, where
    // GNOME Shell stacks Mutter's top window group (windows/unmanaged.rs).
    #[cfg(feature = "xwayland")]
    let mut unmanaged = manager.x11_unmanaged_entries_without(excluded);
    // Layer shell above windows: panel strip, then overview, each with
    // its popups (toolkit popovers hang off layer surfaces).
    for (surface, (x, y), layer) in crate::layer::layer_layout(state) {
        #[cfg(feature = "xwayland")]
        if layer == smithay::wayland::shell::wlr_layer::Layer::Overlay {
            for (surface, rect, clip) in unmanaged.drain(..) {
                tree(
                    renderer,
                    &mut elements,
                    &surface,
                    rect.loc,
                    (1.0, 1.0),
                    1.0,
                    slide_clip(clip, view),
                );
            }
        }
        #[cfg(not(feature = "xwayland"))]
        let _ = layer;
        // The window switcher's app icons go over its window images
        // (`switcher_elements`), not in their layer.
        if state.is_switcher_icons(&surface) {
            continue;
        }
        // Drawn with its window.
        if state.close_dialog_window(&surface).is_some() {
            continue;
        }
        tree(
            renderer,
            &mut elements,
            &surface,
            (x, y).into(),
            (1.0, 1.0),
            1.0,
            None,
        );
        for popup in crate::popup::placed_popups(&surface, (x, y).into(), false) {
            tree(
                renderer,
                &mut elements,
                &popup.surface,
                popup.origin,
                (1.0, 1.0),
                1.0,
                None,
            );
        }
        // Menus closing over the layer they hang off.
        for ghost in menu_close.ghosts_of(&surface) {
            snapshots.extend(
                menu_close
                    .element(ghost, renderer, view)
                    .map(|e| (elements.len(), e, 1.0)),
            );
        }
    }
    #[cfg(feature = "xwayland")]
    for (surface, rect, clip) in unmanaged {
        tree(
            renderer,
            &mut elements,
            &surface,
            rect.loc,
            (1.0, 1.0),
            1.0,
            slide_clip(clip, view),
        );
    }
    // `elements` accumulates bottom-to-top (windows, then
    // background-to-overlay layers); Smithay 0.7 draws the first
    // element topmost.
    let above = elements.len() - split_from.unwrap_or(0);
    let total = elements.len();
    owners.resize(total, None);
    let snapshots: Vec<(usize, SnapshotElement, f32)> = snapshots
        .into_iter()
        .map(|(index, element, brightness)| (total - index, element, brightness))
        .collect();
    let brightness: Vec<f32> = owners
        .iter()
        .map(|id| id.map_or(1.0, |id| manager.modal_dim().multiplier(id)))
        .collect();
    let dim_program = dim_program(renderer, manager);
    Scene {
        elements: crate::layer::front_to_back(elements),
        brightness: crate::layer::front_to_back(brightness),
        dim_program,
        above,
        tile: Vec::new(),
        top: Vec::new(),
        flashes: Vec::new(),
        effects: Default::default(),
        bell: Vec::new(),
        snapshots,
        snapshot_corners,
        owners: crate::layer::front_to_back(owners),
        blur: Vec::new(),
        blur_own: Vec::new(),
        preview_blur: Vec::new(),
        top_blur: Vec::new(),
        blur_markers: Vec::new(),
        stills: Vec::new(),
        still_clip: None,
    }
    .with_blur(state, view.scale, false)
}

/// The corner clip of window `id`, when its corners are rounded
/// ([`WindowManager::round_corner_radius`]). Without the clip shader there
/// is none.
fn rounded_corner(
    renderer: &mut GlesRenderer,
    manager: &crate::windows::WindowManager,
    id: u64,
) -> Option<crate::scaled_surface::Corner> {
    let radius = manager.round_corner_radius(id);
    if radius <= 0 {
        return None;
    }
    let plain = crate::overview_card::window_program(renderer)?;
    let dim = crate::modal_dim::clip_program(renderer);
    Some(crate::scaled_surface::Corner {
        radius: radius as f32,
        plain,
        dim,
    })
}

/// The rectangle of `window`'s frame, without the shadow margins its client
/// draws, from its buffer origin: the xdg window geometry, or what an X11
/// window's invisible borders (`_GTK_FRAME_EXTENTS`) leave of it.
fn visible_frame(window: &smithay::desktop::Window) -> Rectangle<i32, Logical> {
    #[cfg(feature = "xwayland")]
    if let Some(x11) = window.x11_surface() {
        return x11
            .frame_extents()
            .buffer_rect_to_frame_rect(window.geometry());
    }
    window.geometry()
}

/// Where the frame of `window` lies in its size-change snapshot, drawn
/// `whole` pixels large: the snapshot is of its window geometry.
fn snapshot_clip_area(
    window: &smithay::desktop::Window,
    whole: smithay::utils::Size<i32, smithay::utils::Physical>,
) -> crate::overview_card::ClipArea {
    let (geometry, frame) = (window.geometry(), visible_frame(window));
    let kx = f64::from(whole.w) / f64::from(geometry.size.w.max(1));
    let ky = f64::from(whole.h) / f64::from(geometry.size.h.max(1));
    let px = |v: i32, k: f64| (f64::from(v) * k).round() as i32;
    let at = frame.loc - geometry.loc;
    crate::overview_card::ClipArea::part(
        whole,
        Rectangle::new(
            (px(at.x, kx), px(at.y, ky)).into(),
            (px(frame.size.w, kx), px(frame.size.h, ky)).into(),
        ),
    )
}

/// Clip the corners of window `id` among `elements`, which draw its surface
/// tree (subsurfaces too) at any placement (steady, opening, restoring,
/// minimizing, resizing): see [`rounded_corner`].
fn round_window_corners(
    renderer: &mut GlesRenderer,
    manager: &crate::windows::WindowManager,
    id: u64,
    window: &smithay::desktop::Window,
    elements: &mut [PreviewElement],
) {
    let Some(corner) = rounded_corner(renderer, manager, id) else {
        return;
    };
    let frame = visible_frame(window);
    for element in elements {
        element.round(corner.clone(), frame);
    }
}

/// The modal-dim program while a parent is dimmed, for its surfaces, its
/// snapshots and its clones (previews, thumbnails).
fn dim_program(
    renderer: &mut GlesRenderer,
    manager: &WindowManager,
) -> Option<smithay::backend::renderer::gles::GlesTexProgram> {
    manager
        .modal_dim()
        .dims()
        .then(|| crate::modal_dim::program(renderer))
        .flatten()
}

/// A window's surface tree drawn scaled by `scale` with its buffer
/// origin at the global logical point `at`, rounded to the pixel as the
/// window lifecycle's retained snapshots are drawn: a window that dies
/// mid-animation hands over to its snapshot without a visible change.
fn lifecycle_placement(
    view: View,
    at: Point<f64, Logical>,
    scale: impl Into<smithay::utils::Scale<f64>>,
) -> crate::scaled_surface::Placement {
    crate::scaled_surface::Placement::about(view.physical(at.x, at.y), scale, view.scale)
}

fn background_geometry(
    size: smithay::utils::Size<i32, smithay::utils::Physical>,
    view: View,
    desktop: [i32; 4],
) -> tuna_wallpaper::background::Geometry {
    tuna_wallpaper::background::Geometry {
        physical: [size.w.max(0) as u32, size.h.max(0) as u32],
        origin: [view.offset.0, view.offset.1],
        desktop,
        scale_bits: view.scale.to_bits(),
    }
}

/// What lies under the windows on one output, in physical pixels: the
/// wallpaper on the desktop, or in the overview GNOME's workspace cards
/// (the wallpaper below the bar, rounded, over a shadow).
#[allow(clippy::too_many_arguments)]
fn backdrop(
    wallpaper: &mut Wallpaper,
    renderer: &mut GlesRenderer,
    geometry: tuna_wallpaper::background::Geometry,
    view: View,
    show_paper: bool,
    paper_at: &[(f64, f64)],
    cards: Option<&crate::overview::OverviewLayout>,
    curtain: Option<crate::transitions::CurtainFrame>,
    lock_blur: Option<(f32, f32)>,
    overview_blur: Option<(OverviewBlur, f32)>,
) -> Vec<BackdropElement> {
    let size = smithay::utils::Size::<i32, smithay::utils::Physical>::from((
        geometry.physical[0] as i32,
        geometry.physical[1] as i32,
    ));
    // Locked: the lock background, on the curtain.
    if let Some(curtain) = curtain {
        return wallpaper
            .lock_element(
                renderer,
                (size.w, size.h),
                geometry,
                lock_blur,
                curtain.lift_px(size.h),
                curtain.alpha,
            )
            .into_iter()
            .map(BackdropElement::from)
            .collect();
    }
    if show_paper {
        return wallpaper
            .element(renderer, size.w, size.h, geometry, paper_at)
            .into_iter()
            .map(BackdropElement::from)
            .collect();
    }
    // Under the cards (front to back: last), Blur my Shell's overview
    // backdrop, fading in with the overview over its flat grey.
    let blurred = overview_blur.and_then(|(blur, alpha)| {
        wallpaper.overview_element(
            renderer,
            (size.w, size.h),
            geometry,
            blur.sigma * view.scale as f32,
            blur.brightness,
            alpha,
        )
    });
    let Some(layout) = cards else {
        return blurred.into_iter().map(BackdropElement::from).collect();
    };
    let output = (size.w, size.h).into();
    let work_top = (f64::from(crate::windows::WORK_AREA_TOP) * view.scale).round() as i32;
    let ceiling = layout.ceiling().map(|y| view.physical(0.0, f64::from(y)).y);
    layout
        .cards
        .iter()
        .flat_map(|card| {
            let r = card.rect;
            let loc = view.physical(f64::from(r.loc.x), f64::from(r.loc.y));
            let end = view.physical(f64::from(r.loc.x + r.size.w), f64::from(r.loc.y + r.size.h));
            let rect = Rectangle::new(loc, (end.x - loc.x, end.y - loc.y).into());
            // Transition frames scale the card rendered at its settled size.
            let settled = if r.size == card.settled {
                rect.size
            } else {
                (
                    (f64::from(card.settled.w) * view.scale).round() as i32,
                    (f64::from(card.settled.h) * view.scale).round() as i32,
                )
                    .into()
            };
            let style = layout.card_style(card, view.scale);
            wallpaper.card_element(
                renderer, output, work_top, rect, settled, card.alpha, style, geometry,
            )
        })
        .map(|element| element.below(ceiling))
        .chain(blurred.map(BackdropElement::from))
        .collect()
}

/// Blur my Shell's overview backdrop as the shell set it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct OverviewBlur {
    /// Gaussian sigma, logical pixels.
    sigma: f32,
    /// What the blurred wallpaper is multiplied by.
    brightness: f32,
}

impl OverviewBlur {
    /// From `SetOverviewBlur`: sigma at most 100, brightness in
    /// thousandths at most 1.
    fn from_wire(sigma: u32, brightness_milli: u32) -> Self {
        Self {
            sigma: sigma.min(100) as f32,
            brightness: brightness_milli.min(1000) as f32 / 1000.0,
        }
    }
}

/// Blur my Shell's lock background as the shell set it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LockBlur {
    /// Gaussian sigma, logical pixels.
    sigma: f32,
    /// What the blurred wallpaper is multiplied by.
    brightness: f32,
}

impl LockBlur {
    /// From `SetLockBlur`: sigma at most 100, brightness in thousandths
    /// at most GNOME's own, so the clock and the prompt never sit on a
    /// brighter backdrop than in GNOME.
    fn from_wire(sigma: u32, brightness_milli: u32) -> Self {
        Self {
            sigma: sigma.min(100) as f32,
            brightness: (brightness_milli.min(1000) as f32 / 1000.0)
                .min(tuna_wallpaper::LOCK_BRIGHTNESS),
        }
    }
}

/// What the lock background is multiplied by: `blur`'s, or GNOME's.
fn lock_brightness(blur: Option<LockBlur>) -> f32 {
    blur.map_or(tuna_wallpaper::LOCK_BRIGHTNESS, |blur| blur.brightness)
}

/// Clear, wallpaper (own pass: mixing element types in one list needs
/// DMA import bounds this backend does not satisfy), then the scene.
/// What one frame redraws, and at which scale.
#[derive(Debug, Clone, Copy)]
struct Target<'a> {
    /// The whole frame in physical pixels (rotated outputs swap its size).
    output: Rectangle<i32, smithay::utils::Physical>,
    damage: &'a [Rectangle<i32, smithay::utils::Physical>],
    scale: f64,
    blank_alpha: f32,
    /// Scene wellbeing effect and output temperature; captures use unity temperature.
    tint: Option<&'a FrameColor>,
    /// Surfaces drawn through their colour transform (P-DS-03).
    colors: &'a crate::color_render::ColorFrame,
    /// Draw what elements declare opaque without blending: only a frame
    /// rendered without a transform (`draw_planned`).
    opaque: bool,
}

/// Draw window clones (front to back) over their occlusion `plan`, each
/// at its own window's brightness: runs of equal brightness share a pass.
#[allow(clippy::too_many_arguments)]
fn draw_clones(
    frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
    output: Rectangle<i32, smithay::utils::Physical>,
    scale: f64,
    clones: &[PreviewElement],
    plan: &[Vec<Rectangle<i32, smithay::utils::Physical>>],
    blurs: &[crate::background_blur::Behind],
    colors: &crate::color_render::ColorFrame,
    effects: crate::color_render::Effects<'_>,
    opaque: bool,
) -> Result<(), smithay::backend::renderer::gles::GlesError> {
    let blur_of = |index: usize| blurs.iter().find(|blur| blur.index == index);
    let mut end = clones.len();
    while end > 0 {
        let brightness = clones[end - 1].brightness();
        // A blur reads what is beneath its clone: that clone starts a
        // run, after its blur is painted.
        let start = (0..end - 1)
            .rev()
            .find(|&at| clones[at].brightness() != brightness || blur_of(at).is_some())
            .map_or(0, |other| other + 1);
        if let Some(blur) = blur_of(end - 1) {
            let under: Vec<_> = blur
                .drawn()
                .into_iter()
                .flat_map(|rect| {
                    plan[end - 1]
                        .iter()
                        .filter_map(move |v| v.intersection(rect))
                })
                .collect();
            crate::background_blur::draw_behind(frame, blur, &under, output)?;
        }
        crate::color_render::draw_planned(
            frame,
            scale,
            &clones[start..end],
            &plan[start..end],
            colors,
            crate::color_render::Effects {
                brightness,
                ..effects
            },
            opaque,
        )?;
        end = start;
    }
    Ok(())
}

fn draw_scene(
    frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
    background: Color32F,
    paper: &[BackdropElement],
    scene: &Scene,
    target: Target<'_>,
    decor: &[(Color32F, Vec<Rectangle<i32, smithay::utils::Physical>>)],
    previews: &[PreviewElement],
) -> Result<crate::occlusion::Drawn, RuntimeError> {
    use crate::occlusion::{draw_planned, Drawn, Occlusion};
    use smithay::backend::renderer::element::{solid::SolidColorRenderElement, Id, Kind};
    let Target {
        output,
        damage,
        scale,
        blank_alpha,
        tint,
        colors,
        opaque,
    } = target;
    let recolor = |color| tint.map_or(color, |tint| tint.color(color));
    let background = recolor(background);
    let recolor_solid =
        |element: &smithay::backend::renderer::element::solid::SolidColorRenderElement| {
            use smithay::backend::renderer::element::Element;
            SolidColorRenderElement::new(
                element.id().clone(),
                element.geometry(1.0.into()),
                element.current_commit(),
                recolor(element.color()),
                element.kind(),
            )
        };
    // The usual neutral frame borrows its solids without an extra allocation.
    let colored_tile = tint.map(|_| scene.tile.iter().map(recolor_solid).collect::<Vec<_>>());
    let tile = colored_tile.as_deref().unwrap_or(&scene.tile);
    let colored_flashes = tint.map(|_| scene.flashes.iter().map(recolor_solid).collect::<Vec<_>>());
    let flashes = colored_flashes.as_deref().unwrap_or(&scene.flashes);
    // Install the tint program around one texture group; a no-op
    // without a tint, cleared right after like the modal-dim override.
    let set_tint = |frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
                    brightness: f32| {
        if let Some(tint) = tint {
            frame.override_default_tex_program(tint.program.clone(), tint.uniforms(brightness));
        }
    };
    let error = runtime_gles_error;
    // Plan top to bottom (#503): each element repaints only damage that
    // no opaque element above it covers, so stacked windows and the
    // wallpaper under an opaque window are skipped.
    let mut occlusion = Occlusion::new(output, damage);
    thread_local! { static SHIELD: Id = Id::new(); }
    // The blank covers the whole output; only its damage is repainted.
    let shield = (blank_alpha > 0.0).then(|| {
        SolidColorRenderElement::new(
            SHIELD.with(Clone::clone),
            output,
            0usize,
            Color32F::new(0.0, 0.0, 0.0, blank_alpha),
            Kind::Unspecified,
        )
    });
    let shield_plan = occlusion.plan(1.0, shield.as_slice());
    let flash_plan = occlusion.plan(1.0, &scene.flashes);
    let effect_solids_plan = occlusion.plan(1.0, &scene.effects.solids);
    let effect_textures_plan = occlusion.plan(1.0, &scene.effects.textures);
    let fullscreen_bell: Vec<_> = scene
        .bell
        .iter()
        .filter(|(at, _)| at.is_none())
        .map(|(_, e)| recolor_solid(e))
        .collect();
    let bell_plan = occlusion.plan(1.0, &fullscreen_bell);
    let top_plan = plan_clones(&mut occlusion, scale, &scene.top, &scene.top_blur);
    // Beneath the tile preview, the preview (blended), then the
    // dragged window and the layers over it, each half with the
    // size-change snapshots among its elements (#496).
    let split = scene.above.min(scene.elements.len());
    let snapshot_at: Vec<usize> = scene.snapshots.iter().map(|(index, _, _)| *index).collect();
    let mut over = scene_slots(split, 0, false, &snapshot_at);
    let mut under = scene_slots(scene.elements.len() - split, split, true, &snapshot_at);
    insert_bell_slots(&mut over, scene);
    insert_bell_slots(&mut under, scene);
    let (over_plan, over_shown) = plan_slots(&mut occlusion, scale, scene, &over);
    let tile_plan = occlusion.plan(1.0, &scene.tile);
    let (under_plan, under_shown) = plan_slots(&mut occlusion, scale, scene, &under);
    let previews_plan = plan_clones(&mut occlusion, scale, previews, &scene.preview_blur);
    // Solid shapes under the surfaces (overview cards, hover ring).
    let decor_plan: Vec<_> = decor
        .iter()
        .rev()
        .map(|(color, rects)| occlusion.visit_fill(rects, color.is_opaque()))
        .collect();
    let paper_plan = occlusion.plan(1.0, paper);
    let clear = occlusion.uncovered();
    if !clear.is_empty() {
        frame.clear(background, &clear).map_err(error)?;
    }
    set_tint(frame, 1.0);
    let tinted: Vec<_> = paper
        .iter()
        .map(|element| Tinted { element, tint })
        .collect();
    draw_planned::<GlesRenderer, _>(frame, 1.0, &tinted, &paper_plan, opaque).map_err(error)?;
    frame.clear_tex_program_override();
    for ((color, _), rects) in decor.iter().zip(decor_plan.iter().rev()) {
        if !rects.is_empty() {
            frame.clear(recolor(*color), rects).map_err(error)?;
        }
    }
    // Surfaces carry logical sizes: draw them at the output scale. The
    // wallpaper above is already sized in physical pixels.
    let effects = crate::color_render::Effects {
        tint,
        brightness: 1.0,
        dim: scene.dim_program.as_ref(),
    };
    draw_clones(
        frame,
        output,
        scale,
        previews,
        &previews_plan,
        &scene.preview_blur,
        colors,
        effects,
        opaque,
    )
    .map_err(error)?;
    draw_slots(
        frame,
        output,
        scale,
        scene,
        &under,
        &under_plan,
        tint,
        colors,
        opaque,
    )
    .map_err(error)?;
    draw_planned::<GlesRenderer, _>(frame, 1.0, tile, &tile_plan, opaque).map_err(error)?;
    draw_slots(
        frame, output, scale, scene, &over, &over_plan, tint, colors, opaque,
    )
    .map_err(error)?;
    draw_clones(
        frame,
        output,
        scale,
        &scene.top,
        &top_plan,
        &scene.top_blur,
        colors,
        effects,
        opaque,
    )
    .map_err(error)?;
    draw_planned::<GlesRenderer, _>(frame, 1.0, &fullscreen_bell, &bell_plan, opaque)
        .map_err(error)?;
    draw_planned::<GlesRenderer, _>(
        frame,
        1.0,
        &scene.effects.textures,
        &effect_textures_plan,
        opaque,
    )
    .map_err(error)?;
    draw_planned::<GlesRenderer, _>(
        frame,
        1.0,
        &scene.effects.solids,
        &effect_solids_plan,
        opaque,
    )
    .map_err(error)?;
    draw_planned::<GlesRenderer, _>(frame, 1.0, flashes, &flash_plan, opaque).map_err(error)?;
    draw_planned::<GlesRenderer, _>(frame, 1.0, shield.as_slice(), &shield_plan, opaque)
        .map_err(error)?;
    let mut scene_visible = vec![false; scene.elements.len()];
    for (slot, shown) in over
        .iter()
        .zip(&over_shown)
        .chain(under.iter().zip(&under_shown))
    {
        if let SceneSlot::Element(index) = slot {
            scene_visible[*index] = *shown;
        }
    }
    Ok(Drawn {
        rendered: occlusion.rendered(),
        culled: occlusion.culled(),
        scene_visible,
    })
}

/// The screen magnifier's offscreen passes (#349): the unmagnified
/// scene (`draw` paints it at full damage) plus the locate-pointer
/// ripples into the scene texture, then the zoom region with the
/// pointer sprite magnified at `scale × factor`. Returns both textures
/// for [`crate::magnifier::present`] and the scene pass's report.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn zoom_passes(
    renderer: &mut GlesRenderer,
    targets: &mut crate::magnifier::ZoomTargets,
    cursor: &mut crate::cursor::Cursor,
    output: &str,
    plan: &crate::magnifier::ZoomPlan,
    pointer: &crate::cursor::Pointer,
    scale: f64,
    now: Duration,
    ripples: &crate::cursor::CursorElements,
    cursor_tint: Option<&crate::wellbeing_effects::FrameColor>,
    draw: impl FnOnce(
        &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
        &[Rectangle<i32, smithay::utils::Physical>],
    ) -> Result<crate::occlusion::Drawn, RuntimeError>,
) -> Result<
    (
        smithay::backend::renderer::gles::GlesTexture,
        smithay::backend::renderer::gles::GlesTexture,
        crate::occlusion::Drawn,
    ),
    RuntimeError,
> {
    let error = runtime_gles_error;
    let (mut scene, mut zoom) = targets.textures(renderer, output, plan).map_err(error)?;
    let full: Rectangle<i32, smithay::utils::Physical> =
        Rectangle::from_size((plan.output.0, plan.output.1).into());
    let drawn = {
        let mut target = renderer.bind(&mut scene).map_err(error)?;
        let mut frame = renderer
            .render(&mut target, full.size, Transform::Normal)
            .map_err(error)?;
        let drawn = draw(&mut frame, &[full])?;
        crate::cursor::draw_ripples(&mut frame, ripples, &[full], cursor_tint).map_err(error)?;
        let _ = frame.finish().map_err(error)?;
        drawn
    };
    let magnified = scale * plan.view.mag;
    let sprite = (!matches!(pointer, crate::cursor::Pointer::Hidden)).then(|| {
        let hotspot = (
            plan.sprite.0 - f64::from(plan.content.0),
            plan.sprite.1 - f64::from(plan.content.1),
        );
        cursor.sprite_at(renderer, pointer, hotspot.into(), magnified, now)
    });
    crate::magnifier::compose_zoom(
        renderer,
        &scene,
        &mut zoom,
        plan,
        sprite.as_ref().map(|sprite| (sprite, magnified)),
        cursor_tint,
    )
    .map_err(error)?;
    Ok((scene, zoom, drawn))
}

/// One drawn item of the scene's window/layer pass: a surface element or
/// a size-change snapshot (#496), by index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SceneSlot {
    Element(usize),
    Snapshot(usize),
    Bell(usize),
}

/// The scene's `[base..base + len]` elements front to back, with the
/// size-change snapshots that sit among them: a snapshot at index `i`
/// draws in front of `elements[i..]`. One at the slice's end belongs to
/// it only when `through_end` (the two halves around the tile preview
/// share that boundary). Of snapshots at one index, the later is in front.
fn scene_slots(
    len: usize,
    base: usize,
    through_end: bool,
    snapshot_at: &[usize],
) -> Vec<SceneSlot> {
    let mut slots = Vec::with_capacity(len + snapshot_at.len());
    for at in 0..=len {
        if at < len || through_end {
            slots.extend(
                snapshot_at
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, index)| **index == base + at)
                    .map(|(k, _)| SceneSlot::Snapshot(k)),
            );
        }
        if at < len {
            slots.push(SceneSlot::Element(base + at));
        }
    }
    slots
}

/// The repaint plan of window clones (front to back); what a clone's blur
/// reads repaints beneath it.
fn plan_clones(
    occlusion: &mut crate::occlusion::Occlusion,
    scale: f64,
    clones: &[PreviewElement],
    blurs: &[crate::background_blur::Behind],
) -> Vec<Vec<crate::occlusion::PhysicalRect>> {
    clones
        .iter()
        .enumerate()
        .map(|(index, clone)| {
            let plan = occlusion.plan(scale, std::slice::from_ref(clone)).remove(0);
            if let Some(sample) = blurs
                .iter()
                .find(|blur| blur.index == index)
                .and_then(crate::background_blur::Behind::sample)
            {
                occlusion.uncover(&[sample]);
            }
            plan
        })
        .collect()
}

/// Each slot's repaint plan, and whether it shows on the output.
fn plan_slots(
    occlusion: &mut crate::occlusion::Occlusion,
    scale: f64,
    scene: &Scene,
    slots: &[SceneSlot],
) -> (Vec<Vec<crate::occlusion::PhysicalRect>>, Vec<bool>) {
    slots
        .iter()
        .map(|slot| {
            let plan = match *slot {
                SceneSlot::Element(index) => {
                    let plan = occlusion
                        .plan(scale, std::slice::from_ref(&scene.elements[index]))
                        .remove(0);
                    // What a background blur reads repaints beneath it.
                    if let Some(sample) = scene
                        .blur
                        .iter()
                        .find(|blur| blur.index == index)
                        .and_then(crate::background_blur::Behind::sample)
                    {
                        occlusion.uncover(&[sample]);
                    }
                    plan
                }
                SceneSlot::Bell(k) => occlusion
                    .plan(1.0, std::slice::from_ref(&scene.bell[k].1))
                    .remove(0),
                SceneSlot::Snapshot(k) => occlusion
                    .plan(1.0, std::slice::from_ref(&scene.snapshots[k].1))
                    .remove(0),
            };
            (plan, occlusion.shown())
        })
        .unzip()
}

/// The wallpaper's blurred copy `still` under a surface, on the pixels
/// `under` of its blur, tinted as the backdrop is, with the region's
/// corners smooth.
fn draw_still(
    frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
    scene: &Scene,
    blur: &crate::background_blur::Behind,
    still: &smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement<
        GlesRenderer,
    >,
    under: &[Rectangle<i32, smithay::utils::Physical>],
    tint: Option<&FrameColor>,
) -> Result<(), smithay::backend::renderer::gles::GlesError> {
    use crate::occlusion::draw_planned;
    use smithay::backend::renderer::element::Element;
    let still = std::slice::from_ref(still);
    let rounded = match tint {
        Some(tint) => tint.clip_program.as_ref(),
        None => scene.still_clip.as_ref(),
    };
    let Some(program) = rounded.filter(|_| !blur.round.is_empty()) else {
        if let Some(tint) = tint {
            frame.override_default_tex_program(tint.program.clone(), tint.uniforms(1.0));
        }
        let under = [under.to_vec()];
        let drawn = draw_planned::<GlesRenderer, _>(frame, 1.0, still, &under, false);
        frame.clear_tex_program_override();
        return drawn;
    };
    let picture = still[0].geometry(1.0.into());
    for round in &blur.round {
        let mut uniforms = tint.map_or_else(Vec::new, |tint| tint.uniforms(1.0));
        let mut shape = round.shape;
        shape.loc -= picture.loc;
        uniforms.extend(crate::overview_card::part_clip_uniforms(
            picture.size,
            shape,
            round.radius,
        ));
        frame.override_default_tex_program(program.clone(), uniforms);
        let part = [under
            .iter()
            .filter_map(|rect| rect.intersection(round.area))
            .collect()];
        let drawn = draw_planned::<GlesRenderer, _>(frame, 1.0, still, &part, false);
        frame.clear_tex_program_override();
        drawn?;
    }
    Ok(())
}

/// Draw the slots bottom to top; a surface with a background blur gets
/// it painted under itself first, over what is already drawn, and with a
/// static one the wallpaper's blurred copy.
#[allow(clippy::too_many_arguments)]
fn draw_slots(
    frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
    output: Rectangle<i32, smithay::utils::Physical>,
    scale: f64,
    scene: &Scene,
    slots: &[SceneSlot],
    plan: &[Vec<Rectangle<i32, smithay::utils::Physical>>],
    tint: Option<&FrameColor>,
    colors: &crate::color_render::ColorFrame,
    opaque: bool,
) -> Result<(), smithay::backend::renderer::gles::GlesError> {
    use crate::occlusion::draw_planned;
    for (slot, visible) in slots.iter().zip(plan).rev() {
        if let SceneSlot::Element(index) = *slot {
            if let Some(blur) = scene.blur.iter().find(|blur| blur.index == index) {
                let under: Vec<_> = blur
                    .drawn()
                    .into_iter()
                    .flat_map(|rect| visible.iter().filter_map(move |v| v.intersection(rect)))
                    .collect();
                let still = scene
                    .stills
                    .iter()
                    .find(|(of, _)| *of == index && blur.still.is_some());
                if let Some((_, still)) = still {
                    draw_still(frame, scene, blur, still, &under, tint)?;
                } else {
                    crate::background_blur::draw_behind(frame, blur, &under, output)?;
                }
            }
        }
        let visible = std::slice::from_ref(visible);
        let brightness = match *slot {
            SceneSlot::Element(index) => scene.brightness[index],
            SceneSlot::Snapshot(k) => scene.snapshots[k].2,
            SceneSlot::Bell(_) => 1.0,
        };
        // A tinted frame draws every texture through the tint
        // program (brightness folds into the same override);
        // otherwise only dimmed elements take an override.
        if let Some(tint) = tint {
            frame.override_default_tex_program(tint.program.clone(), tint.uniforms(brightness));
        } else if brightness < 1.0 {
            if let Some(program) = &scene.dim_program {
                frame.override_default_tex_program(
                    program.clone(),
                    vec![smithay::backend::renderer::gles::Uniform::new(
                        "brightness",
                        brightness,
                    )],
                );
            }
        }
        let rounded = match *slot {
            SceneSlot::Element(index) => {
                use smithay::backend::renderer::element::Element;
                let element = &scene.elements[index];
                rounded_draw(
                    element
                        .corner()
                        .filter(|_| !colors.manages(element.id()))
                        .zip(element.clip_area(scale.into())),
                    scale,
                    tint,
                    brightness,
                )
            }
            SceneSlot::Snapshot(k) => {
                use smithay::backend::renderer::element::Element;
                let element = &scene.snapshots[k].1;
                let corner = scene
                    .snapshot_corners
                    .iter()
                    .find(|(id, ..)| id == element.id())
                    .map(|(_, corner, area)| (corner, *area));
                rounded_draw(corner, scale, tint, brightness)
            }
            SceneSlot::Bell(_) => None,
        };
        let result = match *slot {
            SceneSlot::Element(index) if rounded.is_some() => {
                let (program, uniforms) = rounded.unwrap();
                frame.override_default_tex_program(program, uniforms);
                draw_planned::<GlesRenderer, _>(
                    frame,
                    scale,
                    std::slice::from_ref(&scene.elements[index]),
                    visible,
                    opaque,
                )
            }
            SceneSlot::Snapshot(k) if rounded.is_some() => {
                let (program, uniforms) = rounded.unwrap();
                frame.override_default_tex_program(program, uniforms);
                draw_planned::<GlesRenderer, _>(
                    frame,
                    1.0,
                    std::slice::from_ref(&scene.snapshots[k].1),
                    visible,
                    opaque,
                )
            }
            SceneSlot::Element(index) => crate::color_render::draw_planned(
                frame,
                scale,
                std::slice::from_ref(&scene.elements[index]),
                visible,
                colors,
                crate::color_render::Effects {
                    tint,
                    brightness,
                    dim: scene.dim_program.as_ref(),
                },
                opaque,
            ),
            SceneSlot::Bell(k) => draw_planned::<GlesRenderer, _>(
                frame,
                1.0,
                std::slice::from_ref(&{
                    use smithay::backend::renderer::element::{
                        solid::SolidColorRenderElement, Element,
                    };
                    let e = &scene.bell[k].1;
                    SolidColorRenderElement::new(
                        e.id().clone(),
                        e.geometry(1.0.into()),
                        e.current_commit(),
                        tint.map_or(e.color(), |tint| tint.color(e.color())),
                        e.kind(),
                    )
                }),
                visible,
                opaque,
            ),
            SceneSlot::Snapshot(k) => draw_planned::<GlesRenderer, _>(
                frame,
                1.0,
                std::slice::from_ref(&scene.snapshots[k].1),
                visible,
                opaque,
            ),
        };
        frame.clear_tex_program_override();
        result?;
    }
    Ok(())
}

/// The program and uniforms that draw an element with the corners of the
/// frame at its clip area rounded to `corner` (#3511), over the
/// tint or modal dim it takes, at output `scale`. `None` when its corners
/// are square (`corner` is `None`: no listed app, or a colour-managed
/// surface, whose program has no clip), or the clip shader for what it
/// takes did not compile: it is then drawn square.
fn rounded_draw(
    corner: Option<(
        &crate::scaled_surface::Corner,
        crate::overview_card::ClipArea,
    )>,
    scale: f64,
    tint: Option<&FrameColor>,
    brightness: f32,
) -> Option<(
    smithay::backend::renderer::gles::GlesTexProgram,
    Vec<smithay::backend::renderer::gles::Uniform<'static>>,
)> {
    let (corner, area) = corner?;
    let clip = area.uniforms(corner.radius * scale as f32);
    let (program, mut uniforms) = match tint {
        Some(tint) => (tint.window_clip_program.clone()?, tint.uniforms(brightness)),
        None if brightness < 1.0 => (
            corner.dim.clone()?,
            vec![smithay::backend::renderer::gles::Uniform::new(
                "brightness",
                brightness,
            )],
        ),
        None => (corner.plain.clone(), Vec::new()),
    };
    uniforms.extend(clip);
    Some((program, uniforms))
}

/// Frame callbacks for every client surface. Provisional pacing: always
/// send (zero throttle) with the primary output as scan-out; per-output
/// callbacks arrive with damage tracking.
/// Tell every window and layer surface the scale of the output it is on
/// (preferred buffer scale and fractional scale), so on mixed-DPI setups
/// each renders sharp for its own monitor. Smithay only sends changes.
/// niri's `send_scale_transform` shape (#59).
fn send_surface_scales(state: &State, manager: &WindowManager) {
    use smithay::wayland::compositor::{
        send_surface_state, with_surface_tree_downward, TraversalAction,
    };
    use smithay::wayland::fractional_scale::with_fractional_scale;
    let send = |surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
                scale: smithay::output::Scale| {
        with_surface_tree_downward(
            surface,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |surface, data, _| {
                send_surface_state(surface, data, scale.integer_scale(), Transform::Normal);
                with_fractional_scale(data, |fractional| {
                    fractional.set_preferred_scale(scale.fractional_scale());
                });
            },
            |_, _, _| true,
        );
    };
    for (window, geometry) in manager.scale_targets() {
        if let Some(surface) = window.wl_surface() {
            send(&surface, state.scale_for(geometry));
        }
    }
    #[cfg(feature = "xwayland")]
    for (surface, rect) in manager.x11_unmanaged_entries() {
        send(&surface, state.scale_for(rect));
    }
    for (surface, (x, y), _) in crate::layer::layer_layout(state) {
        send(
            &surface,
            state.scale_for(Rectangle::new((x, y).into(), (1, 1).into())),
        );
    }
}

/// Windows something on screen shows (#503): none while locked (GNOME
/// Shell hides its window group under the lock screen, and Mutter sends
/// an obscured surface no frame callbacks; #1122), every window while
/// window clones (overview, switcher) or casts show them, else the scene
/// less what the last frame wholly culled
/// ([`shown_windows`](crate::occlusion::shown_windows)).
fn shown_ids(
    manager: &WindowManager,
    costs: &std::collections::BTreeMap<String, FrameCost>,
    clones_shown: bool,
    locked: bool,
) -> Vec<u64> {
    if locked {
        return Vec::new();
    }
    if clones_shown {
        return manager.window_ids().collect();
    }
    let scene: Vec<u64> = manager
        .render_entries()
        .iter()
        .map(|(id, _, _)| *id)
        .collect();
    crate::occlusion::shown_windows(&scene, costs.values())
}

/// Root surfaces of the managed windows not `shown` (#503), whose frame
/// callbacks drop to [`HIDDEN_FRAME_INTERVAL`](crate::occlusion::HIDDEN_FRAME_INTERVAL).
/// A toplevel the window manager does not track (not yet mapped, or not
/// a managed window) is never throttled.
fn hidden_surfaces(
    manager: &WindowManager,
    shown: &[u64],
) -> Vec<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> {
    manager
        .window_ids()
        .filter(|id| !shown.contains(id))
        .filter_map(|id| manager.surface_of(id))
        .collect()
}

/// Root surfaces of inactive tabs. Unlike obscured windows, these must
/// never receive frame callbacks, including during pending configures.
fn tab_hidden_surfaces(
    manager: &WindowManager,
) -> Vec<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> {
    manager
        .tab_hidden_ids()
        .into_iter()
        .filter_map(|id| manager.surface_of(id))
        .collect()
}

fn hidden_callback_candidates(
    throttled: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
    suspended: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
    tab_hidden: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
) -> Vec<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> {
    throttled
        .iter()
        .filter(|surface| !suspended.contains(surface) && !tab_hidden.contains(surface))
        .cloned()
        .collect()
}

/// Whether a toplevel has configures it has not yet acknowledged. Clients
/// may wait on a frame callback before drawing (and acking) the new
/// state; like Mutter's flush after a configure, they keep full rate.
fn awaiting_configure(toplevel: &smithay::wayland::shell::xdg::ToplevelSurface) -> bool {
    smithay::wayland::compositor::with_states(toplevel.wl_surface(), |states| {
        states
            .data_map
            .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().ok().map(|d| !d.pending_configures().is_empty()))
            .unwrap_or(false)
    })
}

/// Hidden windows' root surfaces whose frame callbacks wait for the
/// hidden beat (#503). A window still acknowledging a configure keeps
/// full rate: like Mutter's flush after a configure, it may wait on a
/// callback before drawing the new state.
fn throttled_surfaces(
    state: &State,
    hidden: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
) -> Vec<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> {
    if hidden.is_empty() {
        return Vec::new();
    }
    state
        .toplevels()
        .iter()
        .filter(|toplevel| hidden.contains(toplevel.wl_surface()) && !awaiting_configure(toplevel))
        .map(|toplevel| toplevel.wl_surface().clone())
        .collect()
}

/// Frame callbacks for everything a scanout shows. `throttled` surfaces
/// are skipped: [`Runtime::hidden_frame_beat`] pays them.
fn send_frame_callbacks(
    state: &State,
    manager: &WindowManager,
    throttled: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
) {
    let tab_hidden = tab_hidden_surfaces(manager);
    send_frame_callbacks_with_tab_hidden(state, manager, throttled, &tab_hidden);
}

fn send_frame_callbacks_with_tab_hidden(
    state: &State,
    manager: &WindowManager,
    throttled: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
    tab_hidden: &[smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
) {
    // Frame callback time measures elapsed time, independently of refresh
    // rate, idle periods, or how many frames the backend has queued.
    let time = Duration::from(state.presentation_now());
    let Some(output) = state.primary_output() else {
        return;
    };
    state.shell_turn.ask(state.shell_surfaces_waiting());
    for surface in state.toplevels() {
        if throttled.contains(surface.wl_surface()) || tab_hidden.contains(surface.wl_surface()) {
            continue;
        }
        send_frames_surface_tree(
            surface.wl_surface(),
            &output,
            time,
            Some(Duration::ZERO),
            |_, _| Some(output.clone()),
        );
    }
    for (surface, _, _) in crate::layer::layer_layout(state) {
        crate::grid_trace::send_layer_frames(state, &surface, &output, time);
    }
    // A drag's icon animates on frame callbacks too.
    if let Some(icon) = state.dnd_icon() {
        send_frames_surface_tree(&icon, &output, time, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
    // The lock screen (ext-session-lock) paints on frame callbacks too.
    for surface in state.lock_surfaces() {
        send_frames_surface_tree(&surface, &output, time, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
    // Popups commit on frame callbacks like any surface (#88).
    let parents = state
        .toplevels()
        .iter()
        .map(|t| t.wl_surface().clone())
        .filter(|surface| !tab_hidden.contains(surface))
        .chain(
            crate::layer::layer_layout(state)
                .into_iter()
                .map(|(s, _, _)| s),
        )
        .collect::<Vec<_>>();
    for parent in parents {
        for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(&parent) {
            send_frames_surface_tree(
                popup.wl_surface(),
                &output,
                time,
                Some(Duration::ZERO),
                |_, _| Some(output.clone()),
            );
        }
    }
    // X11 windows are not xdg toplevels, so the loop above never
    // reaches them; Xwayland waits on these callbacks before
    // committing content.
    #[cfg(feature = "xwayland")]
    for surface in manager.x11_surfaces() {
        if !tab_hidden.contains(&surface) {
            send_frames_surface_tree(&surface, &output, time, Some(Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        }
    }
    #[cfg(not(feature = "xwayland"))]
    let _ = manager;
}

/// Run a nested session to shutdown: drive the loop and report run
/// statistics.
///
/// Supervised child services receive `WAYLAND_DISPLAY` explicitly for the
/// child command; the compositor process environment remains unmutated
/// so concurrent background threads (GIO, D-Bus) never race on `environ`.
pub fn run(session: &NestedSession) -> Result<RunStats, RuntimeError> {
    run_loop(session, |_| None)
}

/// Narrow, trusted Rust-only CI driver. The normal binary supplies no probe.
/// No credential challenge, UI/configuration or IPC entry point is added.
pub struct AuthOwnerProbe<'a> {
    runtime: &'a mut Runtime,
}
#[derive(Clone, Copy, Debug)]
pub struct AuthOwnerStatus {
    pub locked: bool,
    pub epoch: u64,
    pub outer_pending: bool,
}
impl AuthOwnerProbe<'_> {
    pub fn status(&self) -> AuthOwnerStatus {
        AuthOwnerStatus {
            locked: self.runtime.is_locked(),
            epoch: self
                .runtime
                .unlock_generation
                .load(std::sync::atomic::Ordering::Acquire),
            outer_pending: self.runtime.unlock_worker.is_some(),
        }
    }
    /// Controlled epoch injection, not an observation of logind or S3.
    pub fn invalidate_epoch(&mut self) -> bool {
        crate::auth_owner::advance_epoch(&self.runtime.unlock_generation)
    }
    /// Inject the same compositor-thread sleep update as the logind
    /// monitor. This trusted Rust-only probe does not simulate S3/KMS.
    pub fn prepare_for_sleep(&mut self, sleeping: bool) {
        if sleeping {
            crate::auth_owner::advance_epoch(&self.runtime.unlock_generation);
        }
        self.runtime.on_sleep_update(sleeping, !sleeping);
    }

    /// Inject libseat's runtime notification, not a kernel VT switch.
    #[cfg(feature = "drm")]
    pub fn set_session_active(&mut self, active: bool) {
        use smithay::backend::session::Event;
        self.runtime.on_session_event(if active {
            Event::ActivateSession
        } else {
            Event::PauseSession
        });
    }

    pub fn try_unlock(&mut self, user: &str, password: &str) -> bool {
        self.runtime.try_unlock(user, password)
    }

    /// Deliver a request as the D-Bus thread would, without a bus.
    pub fn remote_request(&mut self, request: crate::mutter::ToLoop) {
        self.runtime.on_screencast_request(request);
    }

    /// The seat sync that follows every libinput dispatch on hardware.
    pub fn sync_touch_seat(&mut self) {
        self.runtime.sync_touch_seat();
    }

    /// Sleep from now on as the hardware backend does once it has been
    /// idle for long: until an event source or a producer's deadline.
    pub fn sleep_as_long_idle_hardware(&mut self) {
        self.runtime.pace_as_hardware = true;
    }

    /// While a touch capability waits to be retired: how long the loop
    /// would sleep now, and how long until it is due.
    pub fn touch_retirement_sleep(&self) -> Option<(Duration, Duration)> {
        let due = self.runtime.manager.touch_retire_deadline()?;
        // Before the sleep is worked out: a stall after it is no late wake.
        let now = Instant::now();
        let sleep = self.runtime.next_wake().after;
        Some((sleep, due.saturating_duration_since(now)))
    }

    pub fn request_exit(&mut self) {
        self.runtime.exit = true;
        self.runtime.wake.signal();
    }
}

/// Runs the identical runtime, input, IPC and owned-worker loop on the caller's
/// main thread. A deadline belongs solely to the trusted probe caller.
pub fn run_auth_owner_probe(
    session: &NestedSession,
    probe: impl FnMut(&mut AuthOwnerProbe<'_>) -> Option<Duration>,
) -> Result<RunStats, RuntimeError> {
    run_loop(session, probe)
}

fn run_loop(
    session: &NestedSession,
    mut probe: impl FnMut(&mut AuthOwnerProbe<'_>) -> Option<Duration>,
) -> Result<RunStats, RuntimeError> {
    // Graceful shutdown on SIGTERM/SIGINT/SIGHUP: ending the loop drops the
    // runtime, whose supervisor kills the shell child (ADR 0003 kill
    // on exit). Without this a signal would bypass `Drop` and orphan
    // the shell on a dead socket. logind creates session scopes with
    // SendSIGHUP=yes, so a session stop sends SIGHUP right after SIGTERM;
    // left at its default it killed the compositor before teardown, so the
    // owned Orca was never retired (#836). The flag write is the only work
    // done in the handler; the loop observes it below. Installed before
    // `launch` binds the Wayland socket, so a session that is visible is
    // already one a signal ends through teardown (#1174).
    let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, std::sync::Arc::clone(&shutdown))
            .map_err(|e| RuntimeError::Loop(format!("signal handler failed: {e}")))?;
    }
    // Before any reader: see the module.
    crate::settings_backend::start();
    let (mut runtime, mut event_loop) = Runtime::launch(session)?;
    #[cfg(feature = "drm")]
    let _session_services = if matches!(runtime.backend, Backend::Drm(_)) {
        Some(crate::session_services::publish(
            &runtime.socket_name,
            session.greeter,
        ))
    } else {
        None
    };
    // Windows are kept and brought back in the session on the hardware alone:
    // a nested run would overwrite its list.
    #[cfg(feature = "drm")]
    let hardware = matches!(runtime.backend, Backend::Drm(_));
    #[cfg(not(feature = "drm"))]
    let hardware = false;
    if (hardware && !session.greeter) || crate::window_memory::forced() {
        runtime.manager.start_window_memory();
        if runtime.manager.window_memory_deadline().is_some() {
            crate::session_manager::reopen_windows(&runtime.socket_name);
        }
    }
    #[cfg(feature = "drm")]
    let sleep_monitor = if matches!(runtime.backend, Backend::Drm(_)) {
        // The logind thread wakes the loop so lock-on-suspend and resume
        // are handled at once, not at the next timed wake.
        match crate::sleep::Monitor::start(runtime.unlock_generation.clone()) {
            Ok(monitor) => Some(monitor),
            Err(error) => {
                eprintln!("tuna-compositor: logind sleep monitor unavailable: {error}");
                None
            }
        }
    } else {
        None
    };
    #[cfg(feature = "drm")]
    if let Some(monitor) = &sleep_monitor {
        monitor.set_wake(&runtime.wake);
    }
    // The session's logind object, as GNOME's screen shield follows it:
    // Lock/Unlock signals in, LockedHint out (#846). Nested runs share
    // the host's session and leave it alone, except in a proof that
    // brings its own logind (#1637).
    #[cfg(feature = "drm")]
    let mut logind_session = if crate::logind_session::follows_session(
        matches!(runtime.backend, Backend::Drm(_)),
        std::env::var_os(crate::logind_session::PROOF_SESSION_ENV).as_deref(),
        std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS").as_deref(),
    ) {
        match crate::logind_session::Session::start() {
            Ok(session) => Some(session),
            Err(error) => {
                eprintln!("tuna-compositor: logind session unavailable: {error}");
                None
            }
        }
    } else {
        None
    };
    #[cfg(feature = "drm")]
    if let Some(session) = &logind_session {
        session.set_wake(&runtime.wake);
    }
    // The same signals, and child exits for the shell, IME and XWayland
    // supervisors, wake a loop that may be sleeping (#503). A signal taken
    // before this source exists is still seen: the flag is read before the
    // first wait.
    let signals = crate::wake::signal_source(&[
        signal_hook::consts::SIGCHLD,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ])
    .map_err(|e| RuntimeError::Loop(format!("signal source failed: {e}")))?;
    event_loop
        .handle()
        .insert_source(signals, |_, stream, _: &mut Runtime| {
            crate::wake::drain_signals(stream.as_ref());
            Ok(calloop::PostAction::Continue)
        })
        .map_err(|e| RuntimeError::Loop(e.to_string()))?;
    let mut next = NextWake {
        after: Duration::ZERO,
        idle: false,
        flips: false,
    };
    let defers_input = may_defer_input(matches!(runtime.backend, Backend::Winit(_)));
    loop {
        if shutdown.load(std::sync::atomic::Ordering::Relaxed) {
            runtime.shutdown_colord();
            return Ok(runtime.stats);
        }
        // Nothing is due (#503): learn whether any source fires before the
        // fallback wake without dispatching it. If none does, nothing was
        // received and the tick is an idle one; the loop is not dispatched
        // then, so nothing arriving meanwhile is consumed behind its back.
        // Likewise when only page flips arrived before anything fell due:
        // they are served alone, and an idle tick follows.
        let waited = Instant::now();
        let (quiet, flips, wait) = if next.idle || next.flips {
            let timeout = (next.after != FOREVER).then_some(next.after);
            match crate::wake::ready_within(&event_loop, timeout) {
                Ok(true) => (
                    false,
                    next.flips
                        && (next.idle || waited.elapsed() < next.after)
                        && runtime.flips_alone(&event_loop),
                    Duration::ZERO,
                ),
                Ok(false) => (next.idle, false, Duration::ZERO),
                // Interrupted: wait in the dispatch itself, as ever.
                Err(_) => (false, false, next.after),
            }
        } else if defers_input && runtime.loop_timers == 0 {
            let timeout = (next.after != FOREVER).then_some(next.after);
            match crate::wake::ready_within(&event_loop, timeout) {
                Ok(_) => (false, false, Duration::ZERO),
                Err(_) => (false, false, next.after),
            }
        } else {
            (false, false, next.after)
        };
        runtime.input_alone = defers_input
            && !quiet
            && !flips
            && wait == Duration::ZERO
            && runtime.input_alone(&event_loop);
        let dispatched = if quiet {
            Ok(())
        } else if flips {
            runtime.dispatch_flips();
            Ok(())
        } else {
            event_loop
                .dispatch((wait != FOREVER).then_some(wait), &mut runtime)
                .map_err(|e| RuntimeError::Loop(e.to_string()))
        };
        // Only a run of waits that nothing ended lengthens the fallback.
        runtime.idle_streak = if quiet {
            runtime.idle_streak.saturating_add(1)
        } else {
            0
        };
        #[cfg(feature = "drm")]
        if let Some(monitor) = &sleep_monitor {
            let (lock, wake) = monitor.take();
            runtime.on_sleep_update(lock, wake);
            runtime.sync_sleep_delay(monitor);
        }
        #[cfg(feature = "drm")]
        match logind_session.as_ref().and_then(|session| session.take()) {
            Some(crate::logind_session::Request::Lock) => runtime.lock_for_logind(),
            Some(crate::logind_session::Request::Unlock) => runtime.unlock_for_logind(),
            None => {}
        }
        let ticked = dispatched.and_then(|_| {
            if quiet {
                runtime.idle_tick()
            } else if flips {
                runtime.flip_tick()
            } else {
                runtime.tick()
            }
        });
        #[cfg(feature = "drm")]
        if let Some(session) = &mut logind_session {
            session.report_locked(runtime.is_locked());
        }
        let probe_delay = probe(&mut AuthOwnerProbe {
            runtime: &mut runtime,
        });
        match ticked {
            Ok(true) => {
                next = runtime.next_wake();
                if let Some(delay) = probe_delay {
                    next = NextWake {
                        after: next
                            .after
                            .min(delay.clamp(Duration::from_millis(1), Duration::from_millis(100))),
                        idle: false,
                        flips: false,
                    };
                }
                continue;
            }
            done => {
                runtime.shutdown_colord();
                return done.map(|_| runtime.stats);
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct DispatchKind {
    input: bool,
    input_alone: bool,
}

#[derive(Clone, Copy, Default)]
struct FullTickHolds {
    manual_clock: bool,
    motion_due: bool,
    animating: bool,
    control_pending: bool,
}

/// Whether the loop may look for input before dispatching, and defer the
/// full tick after it. Not nested: the winit source holds events its
/// descriptor does not report, which only the dispatch's `before_sleep`
/// finds, so a poll ahead of it can sleep past them.
fn may_defer_input(nested: bool) -> bool {
    !nested
}

/// Whether a tick after input may only flush it to the clients: only
/// input sources fired, a full tick ran less than a frame ago, and nothing
/// the full tick serves is waiting.
fn input_tick_suffices(
    dispatch: DispatchKind,
    held: FullTickHolds,
    since_full_tick: Option<Duration>,
) -> bool {
    let FullTickHolds {
        manual_clock,
        motion_due,
        animating,
        control_pending,
    } = held;
    dispatch.input
        && dispatch.input_alone
        && !(manual_clock || motion_due || animating || control_pending)
        && since_full_tick.is_some_and(|since| since < FRAME_BUDGET)
}

/// Input-event timestamp in the backend event base, for the session-lock
/// idle accumulator. Every [`ManagerInput`] variant carries one; axis
/// scroll counts as activity like any other event.
fn input_time(input: &ManagerInput) -> u64 {
    match *input {
        ManagerInput::Key { time, .. }
        | ManagerInput::Motion { time, .. }
        | ManagerInput::CornerPressure { time, .. }
        | ManagerInput::Button { time, .. }
        | ManagerInput::Axis { time, .. }
        | ManagerInput::SwipeBegin { time, .. }
        | ManagerInput::SwipeUpdate { time, .. }
        | ManagerInput::SwipeEnd { time, .. }
        | ManagerInput::PinchBegin { time, .. }
        | ManagerInput::PinchUpdate { time, .. }
        | ManagerInput::PinchEnd { time, .. }
        | ManagerInput::HoldBegin { time, .. }
        | ManagerInput::HoldEnd { time, .. }
        | ManagerInput::TouchDown { time, .. }
        | ManagerInput::TouchMotion { time, .. }
        | ManagerInput::TouchUp { time, .. }
        | ManagerInput::TouchFrame { time }
        | ManagerInput::TouchCancel { time } => u64::from(time),
        ManagerInput::RelativeMotion { utime, .. } => utime / 1000,
    }
}

/// What the runtime knows of the overview when a scroll arrives
/// ([`overview_wheel_step`]).
#[derive(Debug, Clone, Copy)]
struct OverviewWheelGate {
    overview_open: bool,
    /// The overview shows the app grid.
    app_grid: bool,
    /// The overview shows search results.
    search: bool,
    /// The pointer is over a secondary monitor the workspaces leave alone.
    secondary: bool,
}

/// Whether a scroll belongs to the scroll-mode window picker: not over
/// the dash, a menu or other shell surface (they scroll themselves), the
/// app grid or the search results.
fn overview_scroll_allowed(
    manager: &WindowManager,
    state: &mut State,
    gate: OverviewWheelGate,
) -> bool {
    if !gate.overview_open
        || manager.session_mode() != crate::windows::SessionMode::Scroll
        || gate.app_grid
        || gate.search
        || gate.secondary
    {
        return false;
    }
    let pos = manager.pointer_pos();
    crate::layer::topmost_layer_at(state, pos.x as i32, pos.y as i32).is_none()
        && manager.popup_at(state, pos).is_none()
}

/// Forgets the distance a scroll gesture had gathered once its fingers
/// lift. A touchpad ends a gesture with an axis event of no distance and
/// `stop` set, which neither [`sideways_scroll`] nor the dash, a popup or
/// the app grid under the pointer lets through to the wheels, so two
/// short gestures could add up to one step.
fn end_scroll_gestures(
    vertical: &mut crate::overview::WheelSteps,
    sideways: &mut crate::overview::WheelSteps,
    input: &ManagerInput,
) {
    if let ManagerInput::Axis { stop, .. } = *input {
        if stop.vertical {
            vertical.reset();
        }
        if stop.horizontal {
            sideways.reset();
        }
    }
}

/// A scroll that goes more sideways than up or down: how far, from what,
/// whether the fingers lifted, and when.
fn sideways_scroll(input: &ManagerInput) -> Option<(f64, crate::windows::ScrollSource, bool, u32)> {
    match *input {
        ManagerInput::Axis {
            horizontal,
            vertical,
            source,
            stop,
            time,
            ..
        } if horizontal.abs() > vertical.abs() => Some((horizontal, source, stop.horizontal, time)),
        _ => None,
    }
}

/// A vertical scroll over the window picker of scroll mode moves its
/// column of workspaces one at a time, the windows staying where they
/// are in each card. Not over the dash, a menu or other shell surface
/// (they scroll themselves), the app grid or the search results.
/// Whether the scroll was consumed.
fn overview_wheel_step(
    wheel: &mut crate::overview::WheelSteps,
    manager: &mut WindowManager,
    state: &mut State,
    gate: OverviewWheelGate,
    input: &ManagerInput,
) -> bool {
    let ManagerInput::Axis {
        vertical,
        source,
        stop,
        time,
        ..
    } = *input
    else {
        return false;
    };
    if !overview_scroll_allowed(manager, state, gate) {
        return false;
    }
    let step = wheel.feed(vertical, source, stop.vertical, time);
    if step != 0 {
        manager.switch_relative(state, step);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A slide's gap fill on one output is not part of another's frame: with
    /// it, the still output's signature changed on every frame of the slide
    /// and repainted whole (D-WORKSPACE-SLIDE-MULTI, #2980).
    #[test]
    fn another_outputs_slide_leaves_this_outputs_decor_alone() {
        let primary = Rectangle::new((0, 0).into(), (1024, 768).into());
        let still = View {
            offset: (1024, 0),
            scale: 1.0,
        };
        let frame = (1024, 768).into();
        use crate::workspace_slide::Axis;
        let decor = |pages: Vec<i32>| {
            let slides = [(primary, Axis::Horizontal, pages)];
            decor_for_output(&[slide_gap_decor(&slides)], still, frame)
        };
        assert_eq!(decor(vec![-200, 924]), decor(vec![-600, 524]));
        assert!(decor(vec![-600, 524])[0].1.is_empty());
        let sliding = View {
            offset: (0, 0),
            scale: 1.0,
        };
        let own = decor_for_output(
            &[slide_gap_decor(&[(
                primary,
                Axis::Horizontal,
                vec![-600, 524],
            )])],
            sliding,
            frame,
        );
        assert_eq!(
            own[0].1,
            [Rectangle::new((424, 0).into(), (100, 768).into())]
        );
    }

    /// Mosaic (#1722): open popups draw above the stash's miniatures, as
    /// input picks them first, and each owner stays with its element.
    #[test]
    fn popups_draw_above_mosaic_miniatures() {
        let windows = || (vec!["front", "tiled"], vec![Some(1), Some(2)]);
        let stash = || (vec!["mini a", "mini b"], vec![Some(3), Some(4)]);
        let popups = || (vec!["menu", "submenu"], vec![Some(1), Some(1)]);
        let none = || (Vec::new(), Vec::new());
        assert_eq!(
            stack_layers(windows(), stash(), popups()),
            (
                vec!["front", "tiled", "mini a", "mini b", "menu", "submenu"],
                vec![Some(1), Some(2), Some(3), Some(4), Some(1), Some(1)],
            )
        );
        assert_eq!(
            stack_layers(windows(), none(), popups()),
            (
                vec!["front", "tiled", "menu", "submenu"],
                vec![Some(1), Some(2), Some(1), Some(1)],
            )
        );
        assert_eq!(
            stack_layers(windows(), stash(), none()),
            (
                vec!["front", "tiled", "mini a", "mini b"],
                vec![Some(1), Some(2), Some(3), Some(4)],
            )
        );
        assert_eq!(stack_layers(windows(), none(), none()), windows());
    }

    #[test]
    fn the_lock_screen_draws_the_pointer_once_it_is_up() {
        // #1879: locked with a lock surface up, the pointer shows.
        assert!(pointer_drawn(true, true, 0.0, false));
        assert!(!pointer_drawn(true, false, 0.0, false));
        assert!(pointer_drawn(false, false, 0.0, false));
        // Blanked or captured, it never does, locked or not.
        for locked in [false, true] {
            assert!(!pointer_drawn(locked, true, 1.0, false));
            assert!(!pointer_drawn(locked, true, 0.0, true));
        }
    }

    #[test]
    fn only_timers_and_an_unwatched_dir_keep_the_fallback_at_idle_wake() {
        let late = IDLE_BACKOFF_STEPS + 1;
        assert_eq!(quiet_fallback(0, true, late), FOREVER);
        assert_eq!(quiet_fallback(1, true, late), IDLE_WAKE);
        assert_eq!(quiet_fallback(0, false, late), IDLE_WAKE);
    }

    #[test]
    fn the_quiet_fallback_backs_off_to_no_timeout() {
        // #1542: after activity the idle ticks come at 0.5, 1, 2 … 32 s,
        // then the loop waits for an event or a deadline only.
        let waits: Vec<Duration> = (0..=IDLE_BACKOFF_STEPS).map(idle_fallback).collect();
        assert_eq!(waits.first(), Some(&IDLE_WAKE));
        assert_eq!(waits.last(), Some(&Duration::from_secs(32)));
        assert!(waits.windows(2).all(|pair| pair[1] == pair[0] * 2));
        assert_eq!(idle_fallback(IDLE_BACKOFF_STEPS + 1), FOREVER);
        assert_eq!(idle_fallback(u32::MAX), FOREVER);
        // Fewer than two minutes of idle ticks in all before it stops.
        assert!(waits.iter().sum::<Duration>() < Duration::from_secs(64));
    }

    #[test]
    fn unlock_outcome_reports_only_what_the_worker_returned() {
        // S3 cancellation: the cancelled verification is denied and failed.
        assert_eq!(unlock_outcome(false, true), (false, false));
        assert_eq!(unlock_outcome(false, false), (false, false));
        // Superseded epoch: the worker succeeded, but a denied attempt never applies.
        assert_eq!(unlock_outcome(true, true), (true, false));
        assert_eq!(unlock_outcome(true, false), (true, true));
    }

    #[test]
    fn switcher_thumbnails_draw_their_window_at_the_frames_opacity() {
        let thumbnail = |opacity| tuna_shell_control::SwitcherThumbnail {
            window: 3,
            x: 100,
            y: 50,
            width: 256,
            height: 160,
            opacity,
        };
        let size = (1280, 800).into();
        let bare = |opacity| switcher_preview(&thumbnail(opacity), size, (0, 0).into(), size);
        // Half way through a fade (Clutter's 0-255 opacity): half alpha.
        let half = bare(128);
        assert_eq!(half.alpha, 128.0 / 255.0);
        assert!((half.alpha - 0.5).abs() <= 1.0 / 255.0);
        assert_eq!(bare(255).alpha, 1.0);
        assert_eq!(bare(0).alpha, 0.0);
        // The fit is unchanged: scaled down to the frame, centred in it.
        assert_eq!(half.scale, 0.2);
        assert_eq!(
            half.rect,
            Rectangle::new((100, 50).into(), (256, 160).into())
        );
    }

    #[test]
    fn switcher_thumbnails_fit_the_window_with_its_shadows() {
        // altTab.js `_createWindowClone` fits the window actor, client
        // shadows included, into the window switcher's 128px box: an
        // 800x600 window with 24px shadows all round is 848x648.
        let frame = tuna_shell_control::SwitcherThumbnail {
            window: 3,
            x: 10,
            y: 20,
            width: 128,
            height: 128,
            opacity: 255,
        };
        let preview = switcher_preview(
            &frame,
            (800, 600).into(),
            (24, 24).into(),
            (848, 648).into(),
        );
        assert_eq!(preview.scale, 128.0 / 848.0);
        // The actor 128x98 centred in the box from (10, 35); the window
        // 4px into it, so narrower than the box.
        assert_eq!(
            preview.rect,
            Rectangle::new((14, 39).into(), (121, 91).into())
        );
        // Sampled unrounded, as GNOME's clone is: the window itself
        // (shadows excluded) at its fractional place in the actor.
        let s = 128.0 / 848.0;
        let want = [
            10.0 + 24.0 * s,
            20.0 + (128.0 - 648.0 * s) / 2.0 + 24.0 * s,
            800.0 * s,
            600.0 * s,
        ];
        let got = [
            preview.exact.loc.x,
            preview.exact.loc.y,
            preview.exact.size.w,
            preview.exact.size.h,
        ];
        for (got, want) in got.into_iter().zip(want) {
            assert!((got - want).abs() < 1e-9, "{got} != {want}");
        }
    }

    /// A preview record must ping an idle loop through the share's
    /// connected wake (#339): real calloop, no sleeps — dispatch
    /// returns on the ping itself.
    #[test]
    fn night_light_preview_record_wakes_idle_loop() {
        let (wake, source) = crate::wake::Wake::new().unwrap();
        let share = std::sync::Arc::new(crate::night_light::NightLightShare::default());
        share.set_wake(&wake);
        let mut loop_: EventLoop<usize> = EventLoop::try_new().unwrap();
        loop_
            .handle()
            .insert_source(source, |_, _, count| *count += 1)
            .unwrap();
        let mut count = 0;
        share.set_preview(2000, 5).unwrap();
        loop_
            .dispatch(Some(Duration::from_secs(2)), &mut count)
            .unwrap();
        assert_eq!(count, 1, "preview record must ping an idle loop");
        // No spin: a zero-wait dispatch with no new records observes
        // nothing further.
        loop_.dispatch(Some(Duration::ZERO), &mut count).unwrap();
        assert_eq!(count, 1);
    }

    /// Clear and temp-disable records carry the same wake
    /// obligation as preview records (#339).
    #[test]
    fn night_light_clear_and_temp_disable_wake_idle_loop() {
        let (wake, source) = crate::wake::Wake::new().unwrap();
        let share = std::sync::Arc::new(crate::night_light::NightLightShare::default());
        share.set_wake(&wake);
        let mut loop_: EventLoop<usize> = EventLoop::try_new().unwrap();
        loop_
            .handle()
            .insert_source(source, |_, _, count| *count += 1)
            .unwrap();
        let mut count = 0;
        share.set_preview(2000, 5).unwrap();
        loop_
            .dispatch(Some(Duration::from_secs(2)), &mut count)
            .unwrap();
        assert_eq!(count, 1);
        share.clear_preview();
        loop_
            .dispatch(Some(Duration::from_secs(2)), &mut count)
            .unwrap();
        assert_eq!(
            count, 2,
            "clear must provide its own wake after preview was drained"
        );
        loop_.dispatch(Some(Duration::ZERO), &mut count).unwrap();
        assert_eq!(count, 2, "no repeated clear wake");
        share.set_disabled_until_tmw(Some(1_700_000_000));
        loop_
            .dispatch(Some(Duration::from_secs(2)), &mut count)
            .unwrap();
        assert_eq!(count, 3, "temp-disable set must ping");
        share.set_disabled_until_tmw(None);
        loop_
            .dispatch(Some(Duration::from_secs(2)), &mut count)
            .unwrap();
        assert_eq!(count, 4, "temp-disable clear must ping");
    }

    /// Without `set_wake` the share still records (fallback path),
    /// but nothing is pinged: wiring the setup hunk is what makes
    /// an idle loop responsive (#339).
    #[test]
    fn night_light_unconnected_share_records_without_ping() {
        let (_wake, source) = crate::wake::Wake::new().unwrap();
        let share = crate::night_light::NightLightShare::default();
        let mut loop_: EventLoop<usize> = EventLoop::try_new().unwrap();
        loop_
            .handle()
            .insert_source(source, |_, _, count| *count += 1)
            .unwrap();
        let mut count = 0;
        share.set_preview(2000, 5).unwrap();
        loop_.dispatch(Some(Duration::ZERO), &mut count).unwrap();
        assert_eq!(count, 0, "unconnected share must not ping");
        assert!(share
            .preview_temperature(std::time::Instant::now())
            .is_some());
    }

    #[test]
    fn per_output_slide_clip_and_distances_follow_policy_and_view() {
        use super::{per_output_slide_distances, slide_clip, View};
        let rect_b = Rectangle::new((1280, 0).into(), (800, 600).into());
        let view_a = View {
            offset: (0, 0),
            scale: 1.0,
        };
        let view_b = View {
            offset: (1280, 0),
            scale: 2.0,
        };
        assert_eq!(
            slide_clip(Some(rect_b), view_a),
            Some(Rectangle::new((1280, 0).into(), (800, 600).into()))
        );
        assert_eq!(
            slide_clip(Some(rect_b), view_b),
            Some(Rectangle::new((0, 0).into(), (1600, 1200).into()))
        );
        assert_eq!(slide_clip(None, view_a), None);

        // A miniature in Mosaic's stash is cut to its slot, and to its
        // output while it slides.
        let slot = Rectangle::new((1150, 640).into(), (256, 140).into());
        let output_a = slide_clip(
            Some(Rectangle::new((0, 0).into(), (1280, 800).into())),
            view_a,
        );
        assert_eq!(
            super::stash_clip(slot, None, view_a),
            Some(Rectangle::new((1150, 640).into(), (256, 140).into()))
        );
        assert_eq!(
            super::stash_clip(slot, output_a, view_a),
            Some(Rectangle::new((1150, 640).into(), (130, 140).into()))
        );
        let gone = Rectangle::new((1280, 640).into(), (256, 140).into());
        assert_eq!(super::stash_clip(gone, output_a, view_a), None);

        use crate::workspace_slide::Axis;
        let sizes = vec![
            ("A".to_string(), (1280, 800)),
            ("B".to_string(), (800, 600)),
        ];
        let primary_only = per_output_slide_distances(&sizes, Axis::Horizontal, Some("A"), true);
        assert_eq!(primary_only.get("A").and_then(|v| v.as_i64()), Some(1380));
        assert_eq!(primary_only.get("B").and_then(|v| v.as_i64()), Some(0));

        let every = per_output_slide_distances(&sizes, Axis::Horizontal, Some("A"), false);
        assert_eq!(every.get("A").and_then(|v| v.as_i64()), Some(1380));
        assert_eq!(every.get("B").and_then(|v| v.as_i64()), Some(900));

        // A vertical slide reports heights plus a tenth.
        let stacked = per_output_slide_distances(&sizes, Axis::Vertical, Some("A"), false);
        assert_eq!(stacked.get("A").and_then(|v| v.as_i64()), Some(880));
        assert_eq!(stacked.get("B").and_then(|v| v.as_i64()), Some(660));
        let stacked = per_output_slide_distances(&sizes, Axis::Vertical, Some("A"), true);
        assert_eq!(stacked.get("B").and_then(|v| v.as_i64()), Some(0));
    }
}

#[cfg(test)]
mod commit_timer_wake_tests {
    use super::{NextWake, FRAME_BUDGET};
    use std::time::Duration;

    /// #2659: the loop wakes for a commit timer at its deadline, also when
    /// that is less than a frame away.
    #[test]
    fn a_commit_timer_wakes_the_loop_at_its_deadline() {
        let far = Duration::from_secs(60);
        let wake = NextWake {
            after: far,
            idle: true,
            flips: true,
        };
        for after in [Duration::ZERO, FRAME_BUDGET / 5, FRAME_BUDGET * 5 / 2] {
            let next = wake.no_later_than(Some(after));
            assert_eq!(next.after, after);
            assert!(!next.idle, "the tick that follows draws");
            assert!(next.flips, "a flip before then is served alone");
        }
        for after in [None, Some(far * 2)] {
            let next = wake.no_later_than(after);
            assert_eq!((next.after, next.idle), (far, true));
        }
    }
}

/// #1122: what the power-save dummy flip owes a real client's window,
/// locked and unlocked, through the functions the runtime's frame path
/// uses (`render`, `power_save_frame_beat`, `power_save_waiting`).
#[cfg(test)]
mod power_save_frame_tests {
    use super::{
        hidden_callback_candidates, hidden_surfaces, power_save_flip, power_save_pending,
        send_frame_callbacks, send_frame_callbacks_with_tab_hidden, shown_ids, throttled_surfaces,
    };
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;
    use wayland_client::protocol::{
        wl_buffer::WlBuffer, wl_callback::WlCallback, wl_compositor::WlCompositor,
        wl_registry::WlRegistry, wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_surface::WlSurface,
    };
    use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
    use wayland_protocols::xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
        xdg_wm_base::{self, XdgWmBase},
    };

    #[derive(Default)]
    struct App {
        compositor: Option<WlCompositor>,
        shm: Option<WlShm>,
        wm_base: Option<XdgWmBase>,
        configure: Option<u32>,
        synced: bool,
        frames_done: u32,
    }

    impl Dispatch<WlRegistry, ()> for App {
        fn event(
            app: &mut Self,
            registry: &WlRegistry,
            event: wayland_client::protocol::wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wayland_client::protocol::wl_registry::Event::Global {
                name, interface, ..
            } = event
            {
                match interface.as_str() {
                    "wl_compositor" => app.compositor = Some(registry.bind(name, 4, qh, ())),
                    "wl_shm" => app.shm = Some(registry.bind(name, 1, qh, ())),
                    "xdg_wm_base" => app.wm_base = Some(registry.bind(name, 1, qh, ())),
                    _ => {}
                }
            }
        }
    }

    /// `sync` callbacks carry `true`, frame callbacks `false`.
    impl Dispatch<WlCallback, bool> for App {
        fn event(
            app: &mut Self,
            _: &WlCallback,
            event: wayland_client::protocol::wl_callback::Event,
            sync: &bool,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wayland_client::protocol::wl_callback::Event::Done { .. } = event {
                if *sync {
                    app.synced = true;
                } else {
                    app.frames_done += 1;
                }
            }
        }
    }

    impl Dispatch<XdgWmBase, ()> for App {
        fn event(
            _: &mut Self,
            base: &XdgWmBase,
            event: xdg_wm_base::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_wm_base::Event::Ping { serial } = event {
                base.pong(serial);
            }
        }
    }

    impl Dispatch<XdgSurface, ()> for App {
        fn event(
            app: &mut Self,
            _: &XdgSurface,
            event: xdg_surface::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_surface::Event::Configure { serial } = event {
                app.configure = Some(serial);
            }
        }
    }

    wayland_client::delegate_noop!(App: ignore WlCompositor);
    wayland_client::delegate_noop!(App: ignore WlSurface);
    wayland_client::delegate_noop!(App: ignore WlShm);
    wayland_client::delegate_noop!(App: ignore WlShmPool);
    wayland_client::delegate_noop!(App: ignore WlBuffer);
    wayland_client::delegate_noop!(App: ignore XdgToplevel);

    /// Everything both sides have sent is handled on the other: a sync
    /// round trip through the manually pumped compositor.
    fn sync(
        comp: &mut crate::TestCompositor,
        conn: &Connection,
        queue: &mut EventQueue<App>,
        app: &mut App,
    ) {
        app.synced = false;
        conn.display().sync(&queue.handle(), true);
        for _ in 0..200 {
            queue.flush().unwrap();
            comp.pump();
            if let Some(guard) = queue.prepare_read() {
                let _ = guard.read();
            }
            queue.dispatch_pending(app).unwrap();
            if app.synced {
                return;
            }
        }
        panic!("the compositor never answered the sync");
    }

    #[test]
    fn locked_hidden_and_tabbed_frame_callbacks_obey_visibility() {
        use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
        let mut comp = crate::TestCompositor::new();
        let output = Output::new(
            "tuna-0".to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Tuna Desktop".to_owned(),
                model: "Test".to_owned(),
            },
        );
        let mode = Mode {
            size: (800, 600).into(),
            refresh: 60_000,
        };
        output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
        comp.state.add_output("tuna-0", Some(output), 800, 600);
        let mut manager = comp.window_manager();

        let (server, client) = UnixStream::pair().unwrap();
        comp.add_client(server);
        let conn = Connection::from_socket(client).unwrap();
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = App::default();
        conn.display().get_registry(&qh, ());
        sync(&mut comp, &conn, &mut queue, &mut app);
        let surface = app.compositor.as_ref().unwrap().create_surface(&qh, ());
        let xdg = app
            .wm_base
            .as_ref()
            .unwrap()
            .get_xdg_surface(&surface, &qh, ());
        let _toplevel = xdg.get_toplevel(&qh, ());
        surface.commit();
        sync(&mut comp, &conn, &mut queue, &mut app);
        manager.reconcile(&mut comp.state);
        sync(&mut comp, &conn, &mut queue, &mut app);
        xdg.ack_configure(app.configure.expect("the initial configure"));
        let (width, height) = (800, 600);
        let file = tempfile::tempfile().unwrap();
        file.set_len((width * height * 4) as u64).unwrap();
        let pool = app
            .shm
            .as_ref()
            .unwrap()
            .create_pool(file.as_fd(), width * height * 4, &qh, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            width * 4,
            wayland_client::protocol::wl_shm::Format::Xrgb8888,
            &qh,
            (),
        );
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
        sync(&mut comp, &conn, &mut queue, &mut app);
        manager.reconcile(&mut comp.state);
        sync(&mut comp, &conn, &mut queue, &mut app);
        // Acknowledge whatever the mapped window was configured to last:
        // one still acknowledging a configure keeps full rate.
        xdg.ack_configure(app.configure.expect("a configure"));
        surface.commit();
        sync(&mut comp, &conn, &mut queue, &mut app);
        assert_eq!(manager.window_ids().count(), 1, "the window is managed");

        let costs = std::collections::BTreeMap::new();
        let throttled = |comp: &crate::TestCompositor,
                         manager: &crate::windows::WindowManager,
                         locked: bool| {
            throttled_surfaces(
                &comp.state,
                &hidden_surfaces(manager, &shown_ids(manager, &costs, false, locked)),
            )
        };
        let frame = |queue: &EventQueue<App>| {
            surface.frame(&queue.handle(), false);
            surface.commit();
        };

        // Locked and blanked: the window is hidden, so the power-save
        // flip owes it nothing and its callback does not wake that beat.
        let locked = throttled(&comp, &manager, true);
        assert_eq!(
            locked.len(),
            1,
            "every window is hidden while locked (hidden {})",
            hidden_surfaces(&manager, &[]).len()
        );
        frame(&queue);
        sync(&mut comp, &conn, &mut queue, &mut app);
        assert!(!power_save_pending(&comp.state, &manager, &locked));
        assert!(crate::frame_timing::pending_callbacks(&locked));
        for _ in 0..3 {
            assert!(power_save_flip(&mut comp.state, &manager, &locked));
            sync(&mut comp, &conn, &mut queue, &mut app);
        }
        assert_eq!(app.frames_done, 0, "no frame while locked and blanked");

        // Woken and unlocked: shown again, the first frame pays it.
        let unlocked = throttled(&comp, &manager, false);
        assert!(unlocked.is_empty(), "an unlocked window on screen is shown");
        send_frame_callbacks(&comp.state, &manager, &unlocked);
        sync(&mut comp, &conn, &mut queue, &mut app);
        assert_eq!(app.frames_done, 1, "the first frame after unlock pays it");

        // Mutter's dummy flip still serves a shown window in power save.
        frame(&queue);
        sync(&mut comp, &conn, &mut queue, &mut app);
        assert!(power_save_pending(&comp.state, &manager, &unlocked));
        assert!(power_save_flip(&mut comp.state, &manager, &unlocked));
        sync(&mut comp, &conn, &mut queue, &mut app);
        assert_eq!(app.frames_done, 2);

        // An empty throttled set models a pending configure, which normally
        // keeps a hidden window at full rate. Tabs still get no callbacks.
        frame(&queue);
        sync(&mut comp, &conn, &mut queue, &mut app);
        let before_tab = app.frames_done;
        let tab_hidden = [manager
            .surface_of(manager.window_ids().next().unwrap())
            .unwrap()];
        send_frame_callbacks_with_tab_hidden(&comp.state, &manager, &[], &tab_hidden);
        sync(&mut comp, &conn, &mut queue, &mut app);
        assert_eq!(
            app.frames_done, before_tab,
            "inactive tab got a frame callback"
        );
        assert_eq!(
            hidden_callback_candidates(&tab_hidden, &[], &[]),
            tab_hidden,
            "ordinary hidden windows should remain eligible for the hidden beat"
        );
        assert!(
            hidden_callback_candidates(&tab_hidden, &[], &tab_hidden).is_empty(),
            "inactive tab remained eligible for the hidden-window beat"
        );
        send_frame_callbacks_with_tab_hidden(&comp.state, &manager, &[], &[]);
        sync(&mut comp, &conn, &mut queue, &mut app);
        assert_eq!(
            app.frames_done,
            before_tab + 1,
            "active tab did not resume callbacks"
        );
    }
}

#[cfg(test)]
#[path = "runtime_surface_order_tests.rs"]
mod surface_order_tests;

#[cfg(all(test, feature = "xwayland"))]
#[path = "runtime_x11_menu_clip_tests.rs"]
mod x11_menu_clip_tests;

/// Whether the input thread must move no cursor and leave it to the main
/// loop: session lock, an active or eligible Wayland pointer constraint, or
/// active InputCapture (#1931).
#[cfg(feature = "drm")]
fn pointer_motion_constrained(
    locked: bool,
    manager: &WindowManager,
    state: &State,
    input_captured: bool,
) -> bool {
    locked || manager.pointer_constraint_owns_motion(state) || input_captured
}

#[cfg(feature = "drm")]
impl Runtime {
    /// Mirror the main loop's constraint/lock/capture state and authoritative
    /// pointer position into the DRM backend's shared cursor state (#1931).
    fn sync_drm_pointer(&mut self) {
        let constrained = pointer_motion_constrained(
            self.is_locked(),
            &self.manager,
            &self.state,
            self.input_capture.is_capturing(),
        );
        let motion_pending = self.motion_queue.pending();
        let pos = self.manager.pointer_pos();
        if let Backend::Drm(drm) = &mut self.backend {
            drm.set_pointer_constrained(constrained);
            if !motion_pending {
                drm.set_pointer(pos);
            }
        }
    }
}

#[cfg(all(test, feature = "drm"))]
mod cursor_constraint_sync_tests {
    use super::pointer_motion_constrained;
    use crate::drm::cursor_thread::SharedPointer;
    use crate::windows::{ManagerInput, WindowManager};
    use crate::{State, TestCompositor};
    use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
    use smithay::utils::{Logical, Point, Rectangle};
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;
    use wayland_client::protocol::{
        wl_buffer::WlBuffer, wl_callback::WlCallback, wl_compositor::WlCompositor,
        wl_pointer::WlPointer, wl_registry::WlRegistry, wl_seat::WlSeat, wl_shm::WlShm,
        wl_shm_pool::WlShmPool, wl_surface::WlSurface,
    };
    use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
    use wayland_protocols::wp::pointer_constraints::zv1::client::{
        zwp_confined_pointer_v1::ZwpConfinedPointerV1,
        zwp_locked_pointer_v1::ZwpLockedPointerV1,
        zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
    };
    use wayland_protocols::xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
        xdg_wm_base::{self, XdgWmBase},
    };

    #[derive(Default)]
    struct App {
        compositor: Option<WlCompositor>,
        shm: Option<WlShm>,
        wm_base: Option<XdgWmBase>,
        seat: Option<WlSeat>,
        pointer: Option<WlPointer>,
        constraints: Option<ZwpPointerConstraintsV1>,
        configure: Option<u32>,
        synced: bool,
    }

    impl Dispatch<WlRegistry, ()> for App {
        fn event(
            app: &mut Self,
            registry: &WlRegistry,
            event: wayland_client::protocol::wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wayland_client::protocol::wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                match interface.as_str() {
                    "wl_compositor" => app.compositor = Some(registry.bind(name, 4, qh, ())),
                    "wl_shm" => app.shm = Some(registry.bind(name, 1, qh, ())),
                    "xdg_wm_base" => app.wm_base = Some(registry.bind(name, 1, qh, ())),
                    "wl_seat" => {
                        let seat: WlSeat = registry.bind(name, version.min(5), qh, ());
                        app.pointer = Some(seat.get_pointer(qh, ()));
                        app.seat = Some(seat);
                    }
                    "zwp_pointer_constraints_v1" => {
                        app.constraints = Some(registry.bind(name, 1, qh, ()));
                    }
                    _ => {}
                }
            }
        }
    }

    impl Dispatch<WlCallback, ()> for App {
        fn event(
            app: &mut Self,
            _: &WlCallback,
            _: wayland_client::protocol::wl_callback::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            app.synced = true;
        }
    }

    impl Dispatch<XdgWmBase, ()> for App {
        fn event(
            _: &mut Self,
            base: &XdgWmBase,
            event: xdg_wm_base::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_wm_base::Event::Ping { serial } = event {
                base.pong(serial);
            }
        }
    }

    impl Dispatch<XdgSurface, ()> for App {
        fn event(
            app: &mut Self,
            _: &XdgSurface,
            event: xdg_surface::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_surface::Event::Configure { serial } = event {
                app.configure = Some(serial);
            }
        }
    }

    wayland_client::delegate_noop!(App: ignore WlCompositor);
    wayland_client::delegate_noop!(App: ignore WlSurface);
    wayland_client::delegate_noop!(App: ignore WlShm);
    wayland_client::delegate_noop!(App: ignore WlShmPool);
    wayland_client::delegate_noop!(App: ignore WlBuffer);
    wayland_client::delegate_noop!(App: ignore WlSeat);
    wayland_client::delegate_noop!(App: ignore WlPointer);
    wayland_client::delegate_noop!(App: ignore XdgToplevel);
    wayland_client::delegate_noop!(App: ignore ZwpPointerConstraintsV1);
    wayland_client::delegate_noop!(App: ignore ZwpLockedPointerV1);
    wayland_client::delegate_noop!(App: ignore ZwpConfinedPointerV1);

    fn sync(
        comp: &mut TestCompositor,
        manager: &mut WindowManager,
        conn: &Connection,
        queue: &mut EventQueue<App>,
        app: &mut App,
    ) {
        app.synced = false;
        conn.display().sync(&queue.handle(), ());
        for _ in 0..200 {
            queue.flush().unwrap();
            comp.pump();
            manager.reconcile(&mut comp.state);
            if let Some(guard) = queue.prepare_read() {
                let _ = guard.read();
            }
            queue.dispatch_pending(app).unwrap();
            if app.synced {
                return;
            }
        }
        panic!("the compositor never answered the sync");
    }

    fn sync_shared(
        shared: &SharedPointer,
        locked: bool,
        manager: &WindowManager,
        state: &State,
        input_captured: bool,
    ) {
        shared.set_constrained(pointer_motion_constrained(
            locked,
            manager,
            state,
            input_captured,
        ));
        shared.resync(manager.pointer_pos());
    }

    #[test]
    fn lock_screen_input_capture_and_wayland_constraints_hand_motion_back_to_main_loop() {
        let mut comp = TestCompositor::new();
        let output = Output::new(
            "tuna-0".to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Tuna Desktop".to_owned(),
                model: "Test".to_owned(),
            },
        );
        let mode = Mode {
            size: (1280, 800).into(),
            refresh: 60_000,
        };
        output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
        comp.state.add_output("tuna-0", Some(output), 1280, 800);
        let mut manager = comp.window_manager();

        let (server, client) = UnixStream::pair().unwrap();
        comp.add_client(server);
        let conn = Connection::from_socket(client).unwrap();
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = App::default();
        conn.display().get_registry(&qh, ());
        sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);

        let surface = app.compositor.as_ref().unwrap().create_surface(&qh, ());
        let xdg = app
            .wm_base
            .as_ref()
            .unwrap()
            .get_xdg_surface(&surface, &qh, ());
        let _toplevel = xdg.get_toplevel(&qh, ());
        surface.commit();
        sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);
        sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);
        xdg.ack_configure(app.configure.expect("initial configure"));

        let file = tempfile::tempfile().unwrap();
        file.set_len((200 * 200 * 4) as u64).unwrap();
        let pool = app
            .shm
            .as_ref()
            .unwrap()
            .create_pool(file.as_fd(), 200 * 200 * 4, &qh, ());
        let buffer = pool.create_buffer(
            0,
            200,
            200,
            200 * 4,
            wayland_client::protocol::wl_shm::Format::Xrgb8888,
            &qh,
            (),
        );
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, 200, 200);
        surface.commit();
        sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);
        sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);
        if let Some(serial) = app.configure.take() {
            xdg.ack_configure(serial);
            surface.commit();
            sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);
        }

        let (_, geometry) = manager.visible_windows()[0].clone();
        let inside: Point<f64, Logical> = (geometry.loc + Point::from((50, 50))).to_f64();
        manager.on_input(
            &mut comp.state,
            ManagerInput::Motion {
                pos: inside,
                time: 1,
            },
        );
        sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);

        let shared = SharedPointer::new(
            manager.pointer_pos(),
            vec![Rectangle::new((0, 0).into(), (1280, 800).into())],
        );

        // Unlocked, unconstrained, uncaptured: the input thread moves freely.
        sync_shared(&shared, false, &manager, &comp.state, false);
        assert!(!shared.is_constrained());
        assert_eq!(
            shared.apply_motion((10.0, 5.0).into()),
            Some((inside.x + 10.0, inside.y + 5.0).into())
        );

        // Session lock and InputCapture both hand motion back to the main loop.
        sync_shared(&shared, true, &manager, &comp.state, false);
        assert!(shared.is_constrained());
        assert_eq!(shared.apply_motion((10.0, 0.0).into()), None);
        sync_shared(&shared, false, &manager, &comp.state, true);
        assert!(shared.is_constrained());
        assert_eq!(shared.apply_motion((10.0, 0.0).into()), None);
        sync_shared(&shared, false, &manager, &comp.state, false);
        assert!(!shared.is_constrained());

        // Real Wayland pointer lock and confine hand motion back even without
        // another pointer event, and destroying them returns motion to the thread.
        let pointer = app.pointer.clone().unwrap();
        let constraints = app.constraints.clone().unwrap();
        let locked =
            constraints.lock_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh, ());
        surface.commit();
        sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);
        sync_shared(&shared, false, &manager, &comp.state, false);
        assert!(shared.is_constrained());
        assert_eq!(shared.apply_motion((5.0, 5.0).into()), None);
        locked.destroy();
        sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);
        sync_shared(&shared, false, &manager, &comp.state, false);
        assert!(!shared.is_constrained());
        assert!(shared.apply_motion((5.0, 5.0).into()).is_some());

        let confined =
            constraints.confine_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh, ());
        surface.commit();
        sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);
        sync_shared(&shared, false, &manager, &comp.state, false);
        assert!(shared.is_constrained());
        assert_eq!(shared.apply_motion((5.0, 5.0).into()), None);
        confined.destroy();
        sync(&mut comp, &mut manager, &conn, &mut queue, &mut app);
        sync_shared(&shared, false, &manager, &comp.state, false);
        assert!(!shared.is_constrained());
        assert!(shared.apply_motion((5.0, 5.0).into()).is_some());
    }
}

#[cfg(test)]
mod overlay_planes_tests {
    use super::{filter_scene_slots, write_overlay_planes_state};

    #[test]
    fn scene_skip_placed_filters_elements_remaps_indices_and_returns_owners() {
        let mut items = vec!["top_layer", "win_a", "win_b", "win_c"];
        let mut owners = vec![None, Some(10), Some(20), Some(30)];
        let mut brightness = vec![1.0, 1.0, 1.0, 1.0];
        let mut above = 2usize;
        let mut blur_indices = vec![2usize];
        let mut snapshot_indices = vec![1usize, 3usize];
        let mut bell_targets = vec![Some(0usize), Some(1usize)];

        let placed_owners = filter_scene_slots(
            &[1, 3],
            &mut items,
            &mut owners,
            &mut brightness,
            &mut above,
            &mut blur_indices,
            &mut snapshot_indices,
            &mut bell_targets,
        );

        assert_eq!(placed_owners, vec![10, 30]);
        assert_eq!(items, vec!["top_layer", "win_b"]);
        assert_eq!(owners, vec![None, Some(20)]);
        assert_eq!(brightness, vec![1.0, 1.0]);
        assert_eq!(above, 1);
        assert_eq!(blur_indices, vec![1]);
        assert_eq!(snapshot_indices, vec![1, 2]);
        assert_eq!(bell_targets, vec![Some(0), None]);
    }

    #[test]
    fn compositor_state_omits_overlay_planes_when_none_and_includes_when_some() {
        let mut doc = serde_json::json!({});
        write_overlay_planes_state(&mut doc, None);
        assert!(doc.get("overlay_planes").is_none());

        let outputs = vec![serde_json::json!({
            "output": "DP-1",
            "planes": [10],
            "in_use": true,
            "placements": [{"element": 0, "plane": 10}],
            "frames": 1,
            "composited_frames": 0,
            "composited": [],
        })];
        write_overlay_planes_state(&mut doc, Some(outputs));
        assert_eq!(doc["overlay_planes"][0]["output"], "DP-1");
        assert_eq!(doc["overlay_planes"][0]["in_use"], true);
        assert_eq!(doc["overlay_planes"][0]["frames"], 1);
    }

    #[cfg(feature = "drm")]
    #[test]
    fn scene_skip_placed_updates_real_scene_including_stills_blur_snapshots_and_bell() {
        use crate::background_blur::{Behind, EffectParams};
        use crate::TestCompositor;
        use smithay::backend::allocator::Fourcc;
        use smithay::backend::egl::native::EGLSurfacelessDisplay;
        use smithay::backend::egl::{EGLContext, EGLDisplay};
        use smithay::backend::renderer::element::memory::{
            MemoryRenderBuffer, MemoryRenderBufferRenderElement,
        };
        use smithay::backend::renderer::element::solid::{
            SolidColorBuffer, SolidColorRenderElement,
        };
        use smithay::backend::renderer::element::surface::{
            render_elements_from_surface_tree, WaylandSurfaceRenderElement,
        };
        use smithay::backend::renderer::element::texture::TextureRenderElement;
        use smithay::backend::renderer::element::{Element, Id, Kind};
        use smithay::backend::renderer::gles::GlesRenderer;
        use smithay::backend::renderer::{Color32F, ImportMem, Renderer};
        use smithay::utils::{Rectangle, Transform};
        use std::os::fd::AsFd;
        use std::os::unix::net::UnixStream;
        use wayland_client::protocol::{
            wl_buffer::WlBuffer, wl_callback::WlCallback, wl_compositor::WlCompositor,
            wl_registry::WlRegistry, wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_surface::WlSurface,
        };
        use wayland_client::{Connection, Dispatch, QueueHandle};
        use wayland_protocols::xdg::shell::client::{
            xdg_surface::{self, XdgSurface},
            xdg_toplevel::XdgToplevel,
            xdg_wm_base::{self, XdgWmBase},
        };

        #[derive(Default)]
        struct ShmApp {
            compositor: Option<WlCompositor>,
            shm: Option<WlShm>,
            wm_base: Option<XdgWmBase>,
            configures: Vec<u32>,
            synced: bool,
        }

        impl Dispatch<WlRegistry, ()> for ShmApp {
            fn event(
                app: &mut Self,
                registry: &WlRegistry,
                event: wayland_client::protocol::wl_registry::Event,
                _: &(),
                _: &Connection,
                qh: &QueueHandle<Self>,
            ) {
                if let wayland_client::protocol::wl_registry::Event::Global {
                    name,
                    interface,
                    ..
                } = event
                {
                    match interface.as_str() {
                        "wl_compositor" => app.compositor = Some(registry.bind(name, 4, qh, ())),
                        "wl_shm" => app.shm = Some(registry.bind(name, 1, qh, ())),
                        "xdg_wm_base" => app.wm_base = Some(registry.bind(name, 1, qh, ())),
                        _ => {}
                    }
                }
            }
        }

        impl Dispatch<WlCallback, ()> for ShmApp {
            fn event(
                app: &mut Self,
                _: &WlCallback,
                _: wayland_client::protocol::wl_callback::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                app.synced = true;
            }
        }

        impl Dispatch<XdgWmBase, ()> for ShmApp {
            fn event(
                _: &mut Self,
                base: &XdgWmBase,
                event: xdg_wm_base::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let xdg_wm_base::Event::Ping { serial } = event {
                    base.pong(serial);
                }
            }
        }

        impl Dispatch<XdgSurface, ()> for ShmApp {
            fn event(
                app: &mut Self,
                _: &XdgSurface,
                event: xdg_surface::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let xdg_surface::Event::Configure { serial } = event {
                    app.configures.push(serial);
                }
            }
        }

        wayland_client::delegate_noop!(ShmApp: ignore WlCompositor);
        wayland_client::delegate_noop!(ShmApp: ignore WlSurface);
        wayland_client::delegate_noop!(ShmApp: ignore WlShm);
        wayland_client::delegate_noop!(ShmApp: ignore WlShmPool);
        wayland_client::delegate_noop!(ShmApp: ignore WlBuffer);
        wayland_client::delegate_noop!(ShmApp: ignore XdgToplevel);

        let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.expect("EGL display");
        let context = EGLContext::new(&display).expect("EGL context");
        let mut renderer = unsafe { GlesRenderer::new(context) }.expect("GLES renderer");

        let mut comp = TestCompositor::new();
        let (server, client) = UnixStream::pair().unwrap();
        comp.add_client(server);
        let conn = Connection::from_socket(client).unwrap();
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = ShmApp::default();
        let sync = |comp: &mut TestCompositor,
                    queue: &mut wayland_client::EventQueue<ShmApp>,
                    app: &mut ShmApp| {
            app.synced = false;
            conn.display().sync(&qh, ());
            while !app.synced {
                queue.flush().unwrap();
                comp.pump();
                if let Some(guard) = queue.prepare_read() {
                    let _ = guard.read();
                }
                queue.dispatch_pending(app).unwrap();
            }
        };
        conn.display().get_registry(&qh, ());
        sync(&mut comp, &mut queue, &mut app);

        let file = tempfile::tempfile().unwrap();
        file.set_len((8 * 8 * 4) as u64).unwrap();
        let pool = app
            .shm
            .as_ref()
            .unwrap()
            .create_pool(file.as_fd(), 8 * 8 * 4, &qh, ());
        let buffer = pool.create_buffer(
            0,
            8,
            8,
            8 * 4,
            wayland_client::protocol::wl_shm::Format::Argb8888,
            &qh,
            (),
        );

        let mut client_surfaces = Vec::new();
        let mut xdg_surfaces = Vec::new();
        let mut toplevels = Vec::new();
        for _ in 0..4 {
            let s = app.compositor.as_ref().unwrap().create_surface(&qh, ());
            let xdg = app.wm_base.as_ref().unwrap().get_xdg_surface(&s, &qh, ());
            let tl = xdg.get_toplevel(&qh, ());
            s.commit();
            client_surfaces.push(s);
            xdg_surfaces.push(xdg);
            toplevels.push(tl);
        }
        sync(&mut comp, &mut queue, &mut app);
        sync(&mut comp, &mut queue, &mut app);
        for (xdg, serial) in xdg_surfaces.iter().zip(app.configures.drain(..)) {
            xdg.ack_configure(serial);
        }
        for s in &client_surfaces {
            s.attach(Some(&buffer), 0, 0);
            s.damage_buffer(0, 0, 8, 8);
            s.commit();
        }
        sync(&mut comp, &mut queue, &mut app);

        let server_toplevels = comp.state.toplevels();
        assert_eq!(server_toplevels.len(), 4);

        let mut wayland_elements = Vec::new();
        for tl in &server_toplevels {
            let elems: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    &mut renderer,
                    tl.wl_surface(),
                    (0, 0),
                    1.0,
                    1.0,
                    Kind::Unspecified,
                );
            wayland_elements.extend(elems);
        }
        assert_eq!(wayland_elements.len(), 4);
        let kept_id_0 = wayland_elements[0].id().clone();
        let kept_id_2 = wayland_elements[2].id().clone();

        let mut scene = super::Scene::flat(wayland_elements);
        scene.owners = vec![None, Some(10), Some(20), Some(30)];
        scene.brightness = vec![1.0, 0.9, 0.8, 0.7];
        scene.above = 3;

        scene.blur.push(Behind {
            index: 2,
            rects: vec![Rectangle::new((0, 0).into(), (8, 8).into())],
            radius: 4.0,
            alpha: 1.0,
            brightness: 1.0,
            effects: EffectParams::default(),
            look: None,
            still: None,
            marker: Id::new(),
            commit: 1,
            retain: None,
            round: Vec::new(),
        });

        let snap_tex = renderer
            .import_memory(&[0u8; 4 * 4 * 4], Fourcc::Abgr8888, (4, 4).into(), false)
            .unwrap();
        let snap_elem = TextureRenderElement::from_static_texture(
            Id::new(),
            renderer.context_id(),
            (0.0, 0.0),
            snap_tex,
            1,
            Transform::Normal,
            Some(1.0),
            None,
            None,
            None,
            Kind::Unspecified,
        );
        scene.snapshots.push((3, snap_elem, 1.0));

        let bell_buf = SolidColorBuffer::new((4, 4), Color32F::BLACK);
        scene.bell.push((
            Some(0),
            SolidColorRenderElement::from_buffer(&bell_buf, (0, 0), 1.0, 1.0, Kind::Unspecified),
        ));
        scene.bell.push((
            Some(1),
            SolidColorRenderElement::from_buffer(&bell_buf, (0, 0), 1.0, 1.0, Kind::Unspecified),
        ));

        let still_buf = MemoryRenderBuffer::from_slice(
            &[0u8; 4 * 4 * 4],
            Fourcc::Abgr8888,
            (4, 4),
            1,
            Transform::Normal,
            None,
        );
        let mut mk_still = || {
            MemoryRenderBufferRenderElement::from_buffer(
                &mut renderer,
                (0.0, 0.0),
                &still_buf,
                None,
                None,
                None,
                Kind::Unspecified,
            )
            .unwrap()
        };
        // Still on kept element 2, placed element 1, and stale index 99.
        scene.stills.push((2, mk_still()));
        scene.stills.push((1, mk_still()));
        scene.stills.push((99, mk_still()));

        // Duplicate placed index (1) and out-of-range placed index (99) must not panic.
        let placed_owners = scene.skip_placed(&[1, 1, 3, 99]);
        assert_eq!(placed_owners, vec![10, 30]);
        assert_eq!(scene.elements.len(), 2);
        assert_eq!(scene.elements[0].id(), &kept_id_0);
        assert_eq!(scene.elements[1].id(), &kept_id_2);
        assert_eq!(scene.owners, vec![None, Some(20)]);
        assert_eq!(scene.brightness, vec![1.0, 0.8]);
        assert_eq!(scene.above, 2);
        assert_eq!(scene.blur[0].index, 1);
        assert_eq!(scene.snapshots[0].0, 2);
        assert_eq!(scene.bell[0].0, Some(0));
        assert_eq!(scene.bell[1].0, None);
        assert_eq!(scene.stills.len(), 1);
        assert_eq!(scene.stills[0].0, 1);
    }

    #[cfg(feature = "drm")]
    #[test]
    fn runtime_overlay_wiring_skips_placed_marks_shown_and_recovers_on_commit_error() {
        use super::{apply_overlay_plan, finish_overlay_queue, Scene};
        use crate::drm::direct_scanout::{Fallback, SurfaceError};
        use crate::drm::overlay_planes::{OverlayPlanes, Placement, Plane, Reason};
        use crate::native_repaint::FrameSignature;
        use crate::occlusion::FrameCost;
        use smithay::backend::allocator::{Fourcc, Modifier};
        use smithay::backend::renderer::damage::OutputDamageTracker;
        use smithay::backend::renderer::Color32F;
        use smithay::reexports::drm::control::framebuffer;
        use smithay::utils::Transform;

        #[derive(Debug)]
        struct FakeFb(framebuffer::Handle);
        impl AsRef<framebuffer::Handle> for FakeFb {
            fn as_ref(&self) -> &framebuffer::Handle {
                &self.0
            }
        }

        let argb = smithay::backend::allocator::Format {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        };
        let mut overlays: OverlayPlanes<FakeFb> = OverlayPlanes::for_test(
            "DP-1",
            vec![Plane {
                id: 11,
                formats: [argb].into_iter().collect(),
            }],
        );
        let mut scene = Scene::flat(Vec::new());
        scene.owners = vec![None, Some(10), Some(20)];
        scene.brightness = vec![1.0, 1.0, 1.0];
        scene.above = 3;

        // With no elements in `scene.elements`, `skip_placed` safely ignores out-of-range
        // indices without panicking; pass the placed owner into `FrameCost::mark_shown`
        // and verify `finish_overlay_queue` success and error recovery.
        let placed = vec![Placement {
            element: 1,
            plane: 11,
        }];
        let placed_formats = vec![(1, 11, argb)];
        let composited = vec![(2, Reason::NoFreePlane)];

        let mut cost = FrameCost {
            drawn_windows: vec![20],
            culled_windows: vec![10],
            ..FrameCost::default()
        };
        let placed_owners = apply_overlay_plan(&placed, &mut scene);
        assert!(placed_owners.is_empty());
        cost.mark_shown([10]);
        assert_eq!(cost.drawn_windows, vec![10, 20]);
        assert!(cost.culled_windows.is_empty());

        let sig = FrameSignature {
            effects: Vec::new(),
            size: (1280, 800),
            location: (0, 0),
            scale: 1.0,
            transform: 0,
            locked: false,
            background: Color32F::BLACK,
            blank_alpha: 0.0,
            accent: [0.0; 3],
            decor: Vec::new(),
            under_tile: 0,
            dimmed: Vec::new(),
            groups: Vec::new(),
        };
        let mut last_frame = Some(sig.clone());
        let mut damage_tracker = Some(OutputDamageTracker::new(
            (1280, 800),
            1.0,
            Transform::Normal,
        ));
        let mut owed = false;

        // Success path records queued placement in OverlayPlanes snapshot.
        assert!(finish_overlay_queue(
            Some(&mut overlays),
            placed.clone(),
            placed_formats.clone(),
            composited.clone(),
            true,
            &mut last_frame,
            &mut damage_tracker,
            &mut owed,
            Ok(()),
        ));
        assert!(!owed);
        assert!(last_frame.is_some());
        assert_eq!(overlays.snapshot()["in_use"], true);
        assert_eq!(overlays.snapshot()["frames"], 1);

        // Failure path marks owed = true, clears last_frame/damage_tracker, and updates refused/composited.
        let err = SurfaceError::GbmError(std::io::Error::from_raw_os_error(libc::EINVAL));
        assert!(!finish_overlay_queue(
            Some(&mut overlays),
            placed,
            placed_formats,
            composited,
            true,
            &mut last_frame,
            &mut damage_tracker,
            &mut owed,
            Err(&err),
        ));
        assert!(owed);
        assert!(last_frame.is_none());
        assert!(damage_tracker.is_none());
        assert_eq!(overlays.snapshot()["in_use"], false);
        assert_eq!(
            overlays.snapshot()["composited"],
            serde_json::json!([
                {"element": 1, "reason": format!("{:?}", Fallback::Refused)},
                {"element": 2, "reason": "NoFreePlane"},
            ])
        );
    }
}

#[cfg(test)]
mod overview_revert_publish_tests {
    use super::{
        overview_preview_base_ready, publish_overview_previews_when_ready,
        republish_after_overview_revert_into, OverviewShown,
    };
    use crate::control::ControlHub;
    use crate::overview::{
        layout, OverviewCues, OverviewMotion, OverviewWindow, DRAG_SCALE_MS, REVERT_MS,
    };
    use crate::state::{StateModel, TokenStore};
    use smithay::utils::{Point, Rectangle};
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::rc::Rc;
    use std::time::Duration;
    use tuna_shell_control::motion::MotionLevel;
    use tuna_shell_control::{decode_frame, encode_frame, Message, MotionPolicy, CURRENT_VERSION};

    fn write_msg(stream: &mut UnixStream, msg: &Message) {
        stream.write_all(&encode_frame(msg)).unwrap();
        stream.flush().unwrap();
    }

    fn read_msg(stream: &mut UnixStream) -> Message {
        let mut prefix = [0u8; 4];
        stream.read_exact(&mut prefix).unwrap();
        let len = u32::from_le_bytes(prefix) as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).unwrap();
        let mut frame = prefix.to_vec();
        frame.extend_from_slice(&body);
        match decode_frame(&frame).unwrap() {
            Message::Features { .. } => read_msg(stream),
            message => message,
        }
    }

    fn drain_msgs(stream: &mut UnixStream) -> Vec<Message> {
        stream.set_nonblocking(true).unwrap();
        let mut out = Vec::new();
        loop {
            let mut prefix = [0u8; 4];
            match stream.read_exact(&mut prefix) {
                Ok(()) => {
                    stream.set_nonblocking(false).unwrap();
                    let len = u32::from_le_bytes(prefix) as usize;
                    let mut body = vec![0u8; len];
                    stream.read_exact(&mut body).unwrap();
                    let mut frame = prefix.to_vec();
                    frame.extend_from_slice(&body);
                    out.push(decode_frame(&frame).unwrap());
                    stream.set_nonblocking(true).unwrap();
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => panic!("unexpected read error: {e}"),
            }
        }
        stream.set_nonblocking(false).unwrap();
        out
    }

    #[test]
    fn a_preview_cut_off_by_its_clip_is_not_published_to_the_shell() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut hub = ControlHub::bind(
            dir.path().join("control.sock"),
            Rc::new(TokenStore::new()),
            crate::SEAT_NAME,
        )
        .unwrap();
        hub.set_overview(true);
        let output = Rectangle::new((0, 0).into(), (1280, 800).into());
        let geometry = Rectangle::new((0, 100).into(), (560, 420).into());
        let windows = [OverviewWindow {
            id: 1,
            workspace: 0,
            geometry,
            origin: (0, 0).into(),
            drawn: geometry,
            shown: true,
            depth: 0,
        }];
        let base = layout(output, 32, &[0], 0, &windows);
        let cues = OverviewCues {
            open: true,
            search: false,
            app_grid: false,
            motion: MotionPolicy::default(),
        };
        let away = Point::from((0.0, 0.0));
        let mut motion = OverviewMotion::default();
        motion.snap(true);
        motion.step_scene(0.0, &base, cues, None, away);
        let rect = base.previews.iter().find(|p| p.id == 1).unwrap().rect;
        let published = |hub: &mut ControlHub, clip| {
            let mut scene = base.clone();
            scene.previews.iter_mut().for_each(|p| p.clip = clip);
            publish_overview_previews_when_ready(hub, &motion, false, false, || scene, None, away);
            hub.overview_previews().0.len()
        };
        assert_eq!(published(&mut hub, None), 1);
        assert_eq!(published(&mut hub, Some(rect)), 1);
        let mut cut = rect;
        cut.size.w /= 2;
        assert_eq!(published(&mut hub, Some(cut)), 0);
    }

    #[test]
    fn a_drag_revert_publishes_the_preview_opacity_gnome_51_drew() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut hub = ControlHub::bind(
            dir.path().join("control.sock"),
            Rc::new(TokenStore::new()),
            crate::SEAT_NAME,
        )
        .unwrap();
        hub.set_overview(true);
        let output = Rectangle::new((0, 0).into(), (1280, 800).into());
        let geometry = Rectangle::new((0, 100).into(), (560, 420).into());
        let windows = [OverviewWindow {
            id: 1,
            workspace: 0,
            geometry,
            origin: (0, 0).into(),
            drawn: geometry,
            shown: true,
            depth: 0,
        }];
        let base = layout(output, 32, &[0], 0, &windows);
        let cues = OverviewCues {
            open: true,
            search: false,
            app_grid: false,
            motion: MotionPolicy::default(),
        };
        let away = Point::from((0.0, 0.0));
        let mut motion = OverviewMotion::default();
        motion.snap(true);
        motion.step_scene(0.0, &base, cues, None, away);
        motion.drag_revert(1, MotionPolicy::default());

        // GNOME 51.2's `drag-revert` capture (run 52192615687), then settled.
        let mut at = 0.0;
        for (ms, gnome) in [
            (0.0, Some(0)),
            (125.0, Some(77)),
            (250.0, Some(141)),
            (375.0, Some(191)),
            (500.0, Some(226)),
            (625.0, Some(247)),
            (749.0, Some(254)),
            (750.0, None),
            (950.0, None),
        ] {
            let was_reverting = motion.reverting();
            motion.step_scene(ms - at, &base, cues, None, away);
            at = ms;
            // The post-render republish `Runtime::tick` makes.
            let ended = republish_after_overview_revert_into(
                was_reverting,
                &mut hub,
                &motion,
                OverviewShown {
                    search: false,
                    app_grid: false,
                },
                || base.clone(),
                None,
                away,
            );
            assert_eq!(ended, ms == 750.0, "{ms} ms");
            let expected: Vec<(u64, u8)> = gnome.map(|a| (1, a)).into_iter().collect();
            assert_eq!(
                hub.overview_preview_opacities().previews,
                expected,
                "{ms} ms"
            );
        }
    }

    #[test]
    fn a_drop_onto_nothing_publishes_the_preview_opacity_through_the_snap_back() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut hub = ControlHub::bind(
            dir.path().join("control.sock"),
            Rc::new(TokenStore::new()),
            crate::SEAT_NAME,
        )
        .unwrap();
        hub.set_overview(true);
        let output = Rectangle::new((0, 0).into(), (1280, 800).into());
        let geometry = Rectangle::new((0, 100).into(), (560, 420).into());
        let windows = [OverviewWindow {
            id: 1,
            workspace: 0,
            geometry,
            origin: (0, 0).into(),
            drawn: geometry,
            shown: true,
            depth: 0,
        }];
        let base = layout(output, 32, &[0], 0, &windows);
        let cues = OverviewCues {
            open: true,
            search: false,
            app_grid: false,
            motion: MotionPolicy::default(),
        };
        let start = Point::from((640.0, 400.0));
        let away = Point::from((20.0, 700.0));
        let mut motion = OverviewMotion::default();
        motion.snap(true);
        motion.step_scene(0.0, &base, cues, None, start);
        motion.drag_begin(MotionPolicy::default());
        let was_fading = motion.preview_opacity().is_some();
        motion.step_scene(DRAG_SCALE_MS, &base, cues, Some((1, start)), away);
        // The held preview's icon is published after the frame that drew
        // it, and the preview itself stays out of the list.
        let dragged = Some((1, start));
        assert!(!republish_after_overview_revert_into(
            was_fading,
            &mut hub,
            &motion,
            OverviewShown {
                search: false,
                app_grid: false,
            },
            || base.clone(),
            dragged,
            away,
        ));
        assert_eq!(hub.overview_previews().0, []);
        assert_eq!(hub.overview_preview_opacities().previews, [(1, 100)]);
        let held = hub.overview_preview_glide().expect("the held preview");
        assert_eq!(held.window, 1);
        assert_eq!(held.width.max(held.height), 256.0);
        motion.drag_snap_back(MotionPolicy::default());

        // GNOME 51.2's `drag-cancel` capture, then settled.
        let mut at = 0.0;
        for (ms, gnome) in [
            (0.0, Some(100)),
            (125.0, Some(216)),
            (250.0, None),
            (300.0, None),
        ] {
            let was_fading = motion.preview_opacity().is_some();
            motion.step_scene(ms - at, &base, cues, None, away);
            at = ms;
            let ended = republish_after_overview_revert_into(
                was_fading,
                &mut hub,
                &motion,
                OverviewShown {
                    search: false,
                    app_grid: false,
                },
                || base.clone(),
                None,
                away,
            );
            assert_eq!(ended, ms == 250.0, "{ms} ms");
            let expected: Vec<(u64, u8)> = gnome.map(|a| (1, a)).into_iter().collect();
            assert_eq!(
                hub.overview_preview_opacities().previews,
                expected,
                "{ms} ms"
            );
            if was_fading {
                assert_eq!(hub.overview_previews().0.len(), 1, "{ms} ms");
            }
            // The icon's place goes with it, and the preview list keeps the
            // slot's.
            let glide = hub.overview_preview_glide();
            assert_eq!(glide, motion.snap_back_glide(&base), "{ms} ms");
            assert_eq!(glide.map(|g| g.window), gnome.map(|_| 1), "{ms} ms");
            let slot = base.previews[0].rect;
            for p in hub.overview_previews().0 {
                assert_eq!((p.x, p.y), (slot.loc.x, slot.loc.y), "{ms} ms");
            }
        }

        // Search takes the previews away mid-glide, and the icon with them.
        motion.drag_begin(MotionPolicy::default());
        motion.step_scene(DRAG_SCALE_MS, &base, cues, Some((1, start)), away);
        motion.drag_snap_back(MotionPolicy::default());
        for (search, gliding) in [(false, true), (true, false)] {
            let build = || base.clone();
            publish_overview_previews_when_ready(
                &mut hub, &motion, search, false, build, None, away,
            );
            let glide = hub.overview_preview_glide();
            assert_eq!(glide.is_some(), gliding, "search {search}");
        }
    }

    #[test]
    fn republish_after_overview_revert_into_updates_control_hub_and_requests_state_publish() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket_path = dir.path().join("control.sock");
        let mut model = StateModel::new();
        let mut hub = ControlHub::bind(
            socket_path.clone(),
            Rc::new(TokenStore::new()),
            crate::SEAT_NAME,
        )
        .unwrap();

        let mut client = UnixStream::connect(&socket_path).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write_msg(
            &mut client,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        for _ in 0..50 {
            hub.poll(&mut model);
            if hub.session_count() == 1 {
                break;
            }
        }
        assert_eq!(hub.session_count(), 1);
        assert!(matches!(read_msg(&mut client), Message::Hello { .. }));
        assert!(matches!(read_msg(&mut client), Message::Snapshot { .. }));
        let _ = drain_msgs(&mut client);

        let output = Rectangle::new((0, 0).into(), (1280, 800).into());
        let win = |id, x| {
            let geometry = Rectangle::new((x, 100).into(), (560, 420).into());
            OverviewWindow {
                id,
                workspace: 0,
                geometry,
                origin: (0, 0).into(),
                drawn: geometry,
                shown: true,
                depth: 0,
            }
        };
        let windows = [win(1, 40), win(2, 660)];
        let base = layout(output, 32, &[0], 0, &windows);
        let p1 = base.previews[0].rect;
        let p2 = base.previews[1].rect;
        let start = Point::from((
            f64::from(p1.loc.x) + f64::from(p1.size.w) / 2.0,
            f64::from(p1.loc.y) + f64::from(p1.size.h) / 2.0,
        ));
        let over_two = Point::from((
            f64::from(p2.loc.x) + f64::from(p2.size.w) / 2.0,
            f64::from(p2.loc.y) + f64::from(p2.size.h) / 2.0,
        ));

        for policy in [
            MotionPolicy::new(MotionLevel::Full, 1.0),
            MotionPolicy::new(MotionLevel::FadeOnly, 1.0),
        ] {
            hub.set_overview(true);
            let cues = OverviewCues {
                open: true,
                app_grid: false,
                search: false,
                motion: policy,
            };
            let mut motion = OverviewMotion::default();
            motion.step_progress(0.0, true, policy);
            motion.step_progress(250.0, true, policy);
            motion.step_scene(0.0, &base, cues, None, start);
            motion.drag_begin(policy);
            motion.step_scene(DRAG_SCALE_MS, &base, cues, Some((1, start)), over_two);
            motion.drag_revert(1, policy);
            motion.step_scene(0.0, &base, cues, None, over_two);

            // 749 ms: pre-render publish sees reverting(), render step leaves it
            // reverting, and the post-render helper republishes the previews
            // and opacity but does not request publish_state.
            assert!(overview_preview_base_ready(&hub, &motion, false, false));
            assert!(!overview_preview_base_ready(&hub, &motion, true, false));
            assert!(!overview_preview_base_ready(&hub, &motion, false, true));
            publish_overview_previews_when_ready(
                &mut hub,
                &motion,
                false,
                false,
                || base.clone(),
                None,
                over_two,
            );
            let was_reverting = motion.reverting();
            assert!(was_reverting);
            motion.step_scene(REVERT_MS - 1.0, &base, cues, None, over_two);
            assert!(motion.reverting());
            assert!(!republish_after_overview_revert_into(
                was_reverting,
                &mut hub,
                &motion,
                OverviewShown {
                    search: false,
                    app_grid: false,
                },
                || base.clone(),
                None,
                over_two,
            ));
            hub.flush(&model);
            let at_749 = drain_msgs(&mut client);
            assert_eq!(hub.overview_preview_opacities().previews, [(1, 254)]);
            assert_eq!(hub.overview_previews().1, None);
            assert!(at_749
                .iter()
                .any(|m| matches!(m, Message::OverviewPreviews { hovered: None, .. })));
            assert!(at_749
                .iter()
                .any(|m| matches!(m, Message::OverviewWindowDrag { dragging: true })));

            // 750 ms: pre-render still sees `reverting() == true`, then
            // `step_scene` ends the revert and `republish_after_overview_revert_into`
            // updates `ControlHub` with `hovered: Some(2)` and
            // `OverviewWindowDrag(false)` and requests `publish_state`.
            publish_overview_previews_when_ready(
                &mut hub,
                &motion,
                false,
                false,
                || base.clone(),
                None,
                over_two,
            );
            assert_eq!(hub.overview_previews().1, None);
            let was_reverting = motion.reverting();
            assert!(was_reverting);
            motion.step_scene(1.0, &base, cues, None, over_two);
            assert!(!motion.reverting());
            assert!(republish_after_overview_revert_into(
                was_reverting,
                &mut hub,
                &motion,
                OverviewShown {
                    search: false,
                    app_grid: false,
                },
                || base.clone(),
                None,
                over_two,
            ));
            hub.flush(&model);
            let at_750 = drain_msgs(&mut client);
            assert_eq!(hub.overview_preview_opacities().previews, []);
            assert_eq!(hub.overview_previews().1, Some(2));
            assert!(
                at_750.iter().any(|m| matches!(
                    m,
                    Message::OverviewPreviews {
                        hovered: Some(2),
                        ..
                    }
                )),
                "750 ms revert-end republish must flush hovered: Some(2), got {at_750:?}"
            );
            assert!(
                at_750
                    .iter()
                    .any(|m| matches!(m, Message::OverviewWindowDrag { dragging: false })),
                "750 ms revert-end republish must flush OverviewWindowDrag(false), got {at_750:?}"
            );

            // Subsequent settled step does not republish or request publish_state.
            let was_reverting = motion.reverting();
            assert!(!was_reverting);
            assert!(!republish_after_overview_revert_into(
                was_reverting,
                &mut hub,
                &motion,
                OverviewShown {
                    search: false,
                    app_grid: false,
                },
                || unreachable!("settled step must not rebuild overview base"),
                None,
                over_two,
            ));
            hub.flush(&model);
            assert!(drain_msgs(&mut client).is_empty());

            hub.set_overview(false);
            publish_overview_previews_when_ready(
                &mut hub,
                &motion,
                false,
                false,
                || unreachable!("closed overview must not rebuild overview base"),
                None,
                over_two,
            );
            hub.flush(&model);
            let _ = drain_msgs(&mut client);
        }
    }
}

#[cfg(test)]
mod input_tick_tests {
    use super::{input_tick_suffices, may_defer_input, DispatchKind, FullTickHolds, FRAME_BUDGET};
    use std::time::Duration;

    const PURE_INPUT: DispatchKind = DispatchKind {
        input: true,
        input_alone: true,
    };
    const RECENT: Option<Duration> = Some(Duration::from_millis(1));

    #[test]
    fn pure_input_within_a_frame_of_a_full_tick_only_flushes() {
        assert!(input_tick_suffices(
            PURE_INPUT,
            FullTickHolds::default(),
            RECENT
        ));
    }

    #[test]
    fn a_commit_or_control_request_beside_fast_input_is_never_deferred() {
        let other_source = DispatchKind {
            input: true,
            input_alone: false,
        };
        assert!(!input_tick_suffices(
            other_source,
            FullTickHolds::default(),
            RECENT
        ));
        let control = FullTickHolds {
            control_pending: true,
            ..Default::default()
        };
        assert!(!input_tick_suffices(PURE_INPUT, control, RECENT));
    }

    #[test]
    fn animation_due_motion_or_a_manual_clock_runs_the_full_tick() {
        for held in [
            FullTickHolds {
                animating: true,
                ..Default::default()
            },
            FullTickHolds {
                motion_due: true,
                ..Default::default()
            },
            FullTickHolds {
                manual_clock: true,
                ..Default::default()
            },
        ] {
            assert!(!input_tick_suffices(PURE_INPUT, held, RECENT));
        }
    }

    #[test]
    fn a_nested_session_waits_in_the_dispatch_and_never_defers_input() {
        // Winit buffers events its descriptor does not report; only the
        // dispatch's `before_sleep` finds them.
        assert!(!may_defer_input(true));
        assert!(may_defer_input(false));
    }

    #[test]
    fn deferral_never_exceeds_one_frame() {
        let held = FullTickHolds::default();
        assert!(!input_tick_suffices(PURE_INPUT, held, Some(FRAME_BUDGET)));
        assert!(!input_tick_suffices(PURE_INPUT, held, None));
        let no_input = DispatchKind {
            input: false,
            input_alone: true,
        };
        assert!(!input_tick_suffices(no_input, held, RECENT));
    }
}

#[cfg(test)]
mod scroll_gesture_end_tests {
    use super::*;
    use crate::overview::WheelSteps;
    use crate::windows::{AxisStop, ScrollSource};

    fn scroll(horizontal: f64, vertical: f64, stop: AxisStop, time: u32) -> ManagerInput {
        ManagerInput::Axis {
            horizontal,
            vertical,
            source: ScrollSource::Finger,
            inverted: false,
            stop,
            time,
        }
    }

    /// A touchpad ends a gesture with an axis event of no distance and
    /// `stop` set. It has to clear the distance the gesture gathered, or
    /// two separate 30 px gestures add up to one 60 px pan step (#4159).
    #[test]
    fn a_stopped_sideways_gesture_does_not_carry_into_the_next() {
        let sideways_stop = AxisStop {
            horizontal: true,
            vertical: false,
        };
        let (mut vertical, mut pan) = (WheelSteps::default(), WheelSteps::default());
        let feed = |pan: &mut WheelSteps, input: &ManagerInput| {
            let (sideways, source, stop, time) = sideways_scroll(input).unwrap();
            pan.feed(sideways, source, stop, time)
        };
        let half = scroll(30.0, 0.0, AxisStop::NONE, 1000);
        assert_eq!(feed(&mut pan, &half), 0);
        // The lift is not a sideways scroll, so it takes its own path.
        let lift = scroll(0.0, 0.0, sideways_stop, 1010);
        assert!(sideways_scroll(&lift).is_none());
        end_scroll_gestures(&mut vertical, &mut pan, &lift);
        let again = scroll(30.0, 0.0, AxisStop::NONE, 1500);
        assert_eq!(feed(&mut pan, &again), 0, "the 30 px did not carry over");
        // Without the lift the same two halves make a step.
        assert_eq!(feed(&mut pan, &scroll(30.0, 0.0, AxisStop::NONE, 2000)), 1);
    }

    /// The vertical wheel ends its gestures the same way.
    #[test]
    fn a_stopped_vertical_gesture_does_not_carry_into_the_next() {
        let (mut vertical, mut pan) = (WheelSteps::default(), WheelSteps::default());
        assert_eq!(vertical.feed(30.0, ScrollSource::Finger, false, 1000), 0);
        let lift = scroll(
            0.0,
            0.0,
            AxisStop {
                horizontal: false,
                vertical: true,
            },
            1010,
        );
        end_scroll_gestures(&mut vertical, &mut pan, &lift);
        assert_eq!(vertical.feed(30.0, ScrollSource::Finger, false, 1500), 0);
        // A stop on the other axis leaves it alone.
        let other = scroll(
            0.0,
            0.0,
            AxisStop {
                horizontal: true,
                vertical: false,
            },
            1510,
        );
        end_scroll_gestures(&mut vertical, &mut pan, &other);
        assert_eq!(vertical.feed(30.0, ScrollSource::Finger, false, 2000), 1);
    }
}
