//! The window manager's side of mutter's alive checks (#1035): xdg-shell
//! pings on GNOME's schedule, pongs, the close dialog's placement for the
//! shell, and Force Quit. The bookkeeping and the GNOME sources it follows
//! are in [`crate::unresponsive`].
//!
//! Ping triggers, as mutter 51 sends them through `meta_window_check_alive`:
//! activation (`window.c` `meta_window_activate_full`), a button press on a
//! window (`meta_window_handle_ungrabbed_event`), pointer motion over it
//! (`events.c` → `meta_window_check_alive_on_event`) and a close request
//! (`delete.c` `meta_window_delete`). The shell's own surfaces are layer
//! and lock surfaces, never pinged; a toplevel of the supervised shell
//! process would be skipped too. Pongs are Smithay's
//! `XdgShellHandler::client_pong` (mutter's `xdg_wm_base_pong` →
//! `meta_display_pong_for_serial`). X11 windows that list `_NET_WM_PING`
//! in `WM_PROTOCOLS` are pinged with it and answer through the root
//! window (`meta_window_x11_ping`); X11 windows without it are never
//! pinged, as in Mutter.
//!
//! The dialog: gnome-shell parents it to the window actor, so it covers
//! the window, follows it and hides with it. The shell's GTK dialog is a
//! layer surface, so the compositor sends the window's frame (output
//! local) whenever it changes and hides the dialog while the window is
//! not on screen (minimized, another workspace, the overview). The surface
//! names its window, so the compositor draws it right above that window
//! (`scene_elements`), gives it the input there, and gives it the keyboard
//! while its window has focus (`meta_window_focus` and
//! `meta_window_show_close_dialog` → closeDialog.js `vfunc_focus`). While
//! the shell fades a hidden dialog out (`vfunc_hide`) its surface is still
//! drawn there, but asks for no keyboard and has an empty input region.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource as _};
use smithay::utils::{Logical, Point, Rectangle, Size, SERIAL_COUNTER};
use smithay::wayland::shell::xdg::ToplevelSurface;
use smithay::wayland::shell::PingError;
use tuna_shell_control::{CloseDialogResponse, Message, MAX_CLOSE_DIALOG_SIDE};

use super::{WindowManager, WindowSurface};
use crate::popup::SurfacePlacement;
use crate::unresponsive::{self, AliveChecks, Event, Response};
use crate::State;

/// Where a window's pings go.
enum PingTarget {
    /// `xdg_wm_base.ping` to the toplevel's client.
    Xdg(ToplevelSurface),
    /// `_NET_WM_PING` to an X11 window that supports it.
    #[cfg(feature = "xwayland")]
    X11(smithay::xwayland::X11Surface),
}

/// A close dialog as a frame draws it.
pub(crate) struct DrawnCloseDialog {
    pub(crate) surface: WlSurface,
    /// Its own size, unscaled.
    pub(crate) size: Size<i32, Logical>,
    pub(crate) placement: SurfacePlacement,
    pub(crate) alpha: f32,
}

/// Where a shown close dialog sits, as last sent to the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Placement {
    app_id: Option<String>,
    connector: Option<String>,
    /// The window's frame, local to `connector`'s output.
    frame: Rectangle<i32, Logical>,
}

/// The manager's alive-check state.
pub(super) struct AliveState {
    checks: AliveChecks,
    /// Client credentials for the shell exemption and Force Quit.
    display: DisplayHandle,
    /// The supervised shell's pid: never pinged, never killed.
    shell_pid: Option<u32>,
    /// Close-dialog messages for the shell, drained by the runtime.
    outbox: Vec<Message>,
    /// Every shown dialog and where the shell has it (`None`: hidden
    /// because its window is off screen).
    placed: HashMap<u64, Option<Placement>>,
    /// Windows whose dialog was told to hide: the shell keeps it up for
    /// closeDialog.js `vfunc_hide`'s animation, and it takes no input.
    hiding: HashSet<u64>,
}

impl AliveState {
    /// Have the shell hide `id`'s dialog, which takes no input from now.
    fn hide_dialog(&mut self, id: u64) {
        self.hiding.insert(id);
        self.outbox.push(Message::HideCloseDialog { window: id });
    }

    pub(super) fn new(state: &State) -> Self {
        Self {
            checks: AliveChecks::new(),
            display: state.dh.clone(),
            shell_pid: None,
            outbox: Vec::new(),
            placed: HashMap::new(),
            hiding: HashSet::new(),
        }
    }

    /// The pid of `surface`'s client from its socket credentials
    /// (`meta_wayland_client_get_pid`).
    fn client_pid(&self, surface: &WlSurface) -> Option<i32> {
        let client = self.display.get_client(surface.id()).ok()?;
        client
            .get_credentials(&self.display)
            .ok()
            .map(|credentials| credentials.pid)
    }
}

impl WindowManager {
    /// `org.gnome.mutter check-alive-timeout` in milliseconds; 0 disables
    /// the check.
    pub fn set_check_alive_timeout(&mut self, ms: u32) {
        self.alive.checks.set_timeout_ms(ms);
    }

    /// The supervised shell's pid, whose windows are never pinged.
    pub fn set_shell_pid(&mut self, pid: Option<u32>) {
        self.alive.shell_pid = pid;
    }

    /// Where `id`'s pings go: none for the shell's own windows or an X11
    /// window that does not list `_NET_WM_PING`.
    fn ping_target(&self, id: u64) -> Option<PingTarget> {
        let window = self.windows.get(&id)?;
        match window.surface.underlying_surface() {
            WindowSurface::Wayland(_) => {
                let toplevel = window.surface.toplevel()?.clone();
                let shell = self.alive.shell_pid.and_then(|pid| i32::try_from(pid).ok());
                if shell.is_some() && self.alive.client_pid(toplevel.wl_surface()) == shell {
                    return None;
                }
                Some(PingTarget::Xdg(toplevel))
            }
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(surface) => surface
                .supports_ping()
                .then(|| PingTarget::X11(surface.clone())),
        }
    }

    /// An X11 window answered `_NET_WM_PING`.
    pub(super) fn x11_pong(&mut self, id: u64) {
        self.alive.checks.pong(id);
    }

    /// `meta_window_check_alive`: ping `id` unless the check is disabled,
    /// the session is locked or a ping is already out. Pointer motion
    /// calls this per event, so the cheap checks come first.
    pub(super) fn check_alive(&mut self, id: u64) {
        if self.lock_input_active || !self.alive.checks.can_ping(id) {
            return;
        }
        let Some(target) = self.ping_target(id) else {
            return;
        };
        if self.alive.checks.check_alive(id, Instant::now()) {
            self.ping(id, &target);
        }
    }

    /// `meta_window_wayland_ping`: `xdg_wm_base.ping` to the window's
    /// client. A client with a ping already out shares it (Smithay keeps
    /// one per client); a gone client cancels the check.
    /// `meta_window_x11_ping`: `_NET_WM_PING` with a fresh serial as its
    /// timestamp; a window gone from the X server cancels the check.
    fn ping(&mut self, id: u64, target: &PingTarget) {
        match target {
            PingTarget::Xdg(toplevel) => {
                match toplevel.client().send_ping(SERIAL_COUNTER.next_serial()) {
                    Ok(()) | Err(PingError::PingAlreadyPending(_)) => {}
                    Err(PingError::DeadSurface) => self.alive.checks.cancel_ping(id),
                }
            }
            #[cfg(feature = "xwayland")]
            PingTarget::X11(surface) => {
                let serial: u32 = SERIAL_COUNTER.next_serial().into();
                if !matches!(surface.ping(serial), Ok(true)) {
                    self.alive.checks.cancel_ping(id);
                }
            }
        }
    }

    /// One round of the checks at `now`: apply the pongs that arrived,
    /// forget gone windows, run the timers, and bring the shell's dialogs
    /// up to date. While `locked` nothing pings or shows.
    pub fn run_alive_checks(&mut self, state: &mut State, now: Instant, locked: bool) {
        self.alive
            .checks
            .set_suspended(locked || self.lock_input_active);
        let pongs = std::mem::take(&mut state.pongs);
        if !pongs.is_empty() {
            let answered: Vec<u64> = self
                .alive
                .checks
                .tracked()
                .filter(|id| {
                    self.windows
                        .get(id)
                        .and_then(|window| window.surface.toplevel())
                        .is_some_and(|toplevel| {
                            let client = toplevel.client();
                            pongs.contains(&client)
                        })
                })
                .collect();
            for id in answered {
                self.alive.checks.pong(id);
            }
        }
        let windows = &self.windows;
        self.alive.checks.retain(|id| windows.contains_key(&id));
        self.alive.hiding.retain(|id| windows.contains_key(id));
        for event in self.alive.checks.tick(now) {
            if let Event::Ping(id) = event {
                match self.ping_target(id) {
                    Some(target) => self.ping(id, &target),
                    None => self.alive.checks.cancel_ping(id),
                }
            }
        }
        self.place_close_dialogs(state);
    }

    /// The earliest alive-check timer, for the event loop's wake-up.
    pub fn alive_deadline(&self) -> Option<Instant> {
        self.alive.checks.next_deadline()
    }

    /// Whether `id` answered its last ping (`MetaWindow.is-alive`).
    pub fn is_alive(&self, id: u64) -> bool {
        self.alive.checks.is_alive(id)
    }

    /// Whether an alive check or a close dialog still names window `id`.
    pub(super) fn alive_holds(&self, id: u64) -> bool {
        self.alive.checks.tracked().any(|tracked| tracked == id)
            || self.alive.placed.contains_key(&id)
    }

    /// `ShowCloseDialog` / `HideCloseDialog` messages for the shell.
    pub fn take_close_dialogs(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.alive.outbox)
    }

    /// The shell's answer for `id`'s dialog (`close_dialog_response_cb`):
    /// Wait re-arms it, Force Quit kills the client (`meta_window_kill`).
    /// False when no dialog was shown for `id`.
    pub fn close_dialog_response(&mut self, id: u64, response: CloseDialogResponse) -> bool {
        let outcome = self.alive.checks.respond(id, response, Instant::now());
        if outcome == Response::Ignored {
            return false;
        }
        // The answering shell hid it already; any other one hides too.
        if let Some(Some(_)) = self.alive.placed.remove(&id) {
            self.alive.hide_dialog(id);
        }
        if outcome == Response::ForceClose {
            self.kill_window(id);
        }
        true
    }

    /// `meta_window_kill`: SIGKILL to the client's process, else (no pid,
    /// our own process, the shell, or kill failed) the protocol error
    /// `meta_window_wayland_kill` posts on the window's surface.
    fn kill_window(&self, id: u64) {
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        #[cfg(feature = "xwayland")]
        if let WindowSurface::X11(surface) = window.surface.underlying_surface() {
            self.kill_x11_window(id, surface);
            return;
        }
        let Some(toplevel) = window.surface.toplevel() else {
            return;
        };
        let surface = toplevel.wl_surface();
        let pid = unresponsive::kill_target(
            self.alive.client_pid(surface),
            std::process::id(),
            self.alive.shell_pid,
        );
        if let Some(pid) = pid.and_then(rustix::process::Pid::from_raw) {
            if rustix::process::kill_process(pid, rustix::process::Signal::KILL).is_ok() {
                eprintln!("tuna-compositor: window {id} not responding; killed its client");
                return;
            }
        }
        surface.post_error(
            unresponsive::WL_DISPLAY_ERROR_NO_MEMORY,
            unresponsive::KILL_MESSAGE,
        );
        eprintln!("tuna-compositor: window {id} not responding; disconnected its client");
    }

    /// `meta_window_x11_kill`: SIGKILL to the client's process when its
    /// pid is known (XRes), else `XKillClient`.
    #[cfg(feature = "xwayland")]
    fn kill_x11_window(&self, id: u64, surface: &smithay::xwayland::X11Surface) {
        let pid = unresponsive::kill_target(
            surface
                .get_client_pid()
                .ok()
                .and_then(|pid| i32::try_from(pid).ok()),
            std::process::id(),
            self.alive.shell_pid,
        );
        if let Some(pid) = pid.and_then(rustix::process::Pid::from_raw) {
            if rustix::process::kill_process(pid, rustix::process::Signal::KILL).is_ok() {
                eprintln!("tuna-compositor: X11 window {id} not responding; killed its client");
                return;
            }
        }
        match surface.kill_client() {
            Ok(()) => eprintln!("tuna-compositor: X11 window {id} not responding; XKillClient"),
            Err(error) => {
                eprintln!("tuna-compositor: X11 window {id} not responding; kill failed: {error}")
            }
        }
    }

    /// Where `id`'s dialog belongs: over its frame on the output it
    /// overlaps most, or nowhere while the window is off screen or only a
    /// miniature in Mosaic's stash.
    fn close_dialog_placement(&self, state: &State, id: u64) -> Option<Placement> {
        if self.overview_open || self.mosaic_stash(id).is_some() {
            return None;
        }
        let (_, _, geometry) = self
            .visible_entries()
            .into_iter()
            .find(|(visible, _, _)| *visible == id)?;
        let frame = self.shifted(id, geometry);
        if frame.size.w <= 0 || frame.size.h <= 0 {
            return None;
        }
        // A strip column's dialog is on the strip's output with it.
        let home = self.strip_home_output(id);
        let output = state
            .output_slices()
            .into_iter()
            .filter(|(name, _)| home.as_ref().is_none_or(|home| home == name))
            .max_by_key(|(_, area)| {
                area.intersection(frame)
                    .map_or(0_i64, |i| i64::from(i.size.w) * i64::from(i.size.h))
            });
        let (connector, origin) = match output {
            Some((name, area)) => (Some(name), area.loc),
            None => (None, (0, 0).into()),
        };
        let side = |n: i32| n.clamp(1, MAX_CLOSE_DIALOG_SIDE);
        Some(Placement {
            app_id: self.model.window(id).and_then(|entry| entry.app_id.clone()),
            connector,
            frame: Rectangle::new(
                (frame.loc.x - origin.x, frame.loc.y - origin.y).into(),
                (side(frame.size.w), side(frame.size.h)).into(),
            ),
        })
    }

    /// `id`'s close dialog where the shell placed it, over its window at
    /// rest: none in the overview or over a miniature in Mosaic's stash.
    pub(crate) fn close_dialog_over(
        &self,
        state: &State,
        id: u64,
    ) -> Option<(WlSurface, Rectangle<i32, Logical>)> {
        if self.overview_open || self.mosaic_stash(id).is_some() {
            return None;
        }
        crate::layer::close_dialog_layer(state, id)
    }

    /// [`Self::close_dialog_over`] while it takes input: not once it is told
    /// to hide (closeDialog.js `vfunc_hide` makes it inactive, then
    /// animates), even before the shell's own surface says so.
    fn close_dialog_active(&self, state: &State, id: u64) -> Option<WlSurface> {
        if self.alive.hiding.contains(&id) {
            return None;
        }
        self.close_dialog_over(state, id).map(|(dialog, _)| dialog)
    }

    /// `id`'s close dialog as this frame draws it. Drawing, hit-testing
    /// and input all go by this. A child of the window actor in GNOME, it
    /// moves, scales and fades with its window: along with a workspace
    /// switch, a mosaic spring, a size change and the restore and map
    /// effects. None while the window minimizes: the shell hides it then.
    pub(crate) fn close_dialog_drawn(&self, state: &State, id: u64) -> Option<DrawnCloseDialog> {
        let (surface, rect) = self.close_dialog_over(state, id)?;
        let window = self.windows.get(&id)?;
        let effects = &self.window_lifecycle;
        if effects.is_minimizing(id) {
            return None;
        }
        // The window's frame at rest, and where that is drawn.
        let rest = self.shifted(id, window.geometry);
        let slide = self.slide_offset(id).to_f64();
        let drawn = self.drawn(id, window.geometry).to_f64();
        let from = drawn.loc + slide;
        let mut alpha = self.render_alpha(&window.surface);
        let (to, scale) = if let Some((frame, _)) = self.size_changes.frame(id) {
            (frame.live.loc + slide, frame.live_scale)
        } else if effects.arriving(id) {
            // These effects scale the whole buffer, shadows included.
            let root = self.surface_of(id)?;
            let size = crate::windows::buffer_size(&root).unwrap_or(rest.size);
            let shadow = crate::popup::window_geometry_loc(&root).to_f64();
            let buffer = Rectangle::new(from - shadow, size.to_f64());
            let (r, fade) = effects.restoring_frame(id, buffer).or_else(|| {
                let frame = effects.opening_frame(id)?;
                let r = crate::window_lifecycle::rect(buffer.to_i32_round(), frame);
                Some((r, frame.alpha))
            })?;
            alpha *= fade;
            let scale = (r.size.w / buffer.size.w, r.size.h / buffer.size.h);
            let shadow = Point::from((shadow.x * scale.0, shadow.y * scale.1));
            (r.loc + shadow, scale)
        } else {
            // Scaled only by a mosaic spring.
            let rest = rest.size.to_f64();
            (from, (drawn.size.w / rest.w, drawn.size.h / rest.h))
        };
        if !(scale.0.is_finite() && scale.1.is_finite() && scale.0 > 0.0 && scale.1 > 0.0) {
            return None;
        }
        // At its window's own place, not where the shell last put it: the
        // shell hears of a move a frame late.
        Some(DrawnCloseDialog {
            surface,
            size: rect.size,
            placement: SurfacePlacement { origin: to, scale },
            alpha,
        })
    }

    /// Where every close dialog is drawn, for the pointer's repick: they
    /// move with their windows' effects, under a pointer at rest too.
    pub(super) fn close_dialog_places(&self, state: &State) -> Vec<(u64, SurfacePlacement)> {
        state
            .panel_surfaces
            .iter()
            .filter_map(|record| record.window)
            .filter(|id| self.close_dialog_active(state, *id).is_some())
            .filter_map(|id| Some((id, self.close_dialog_drawn(state, id)?.placement)))
            .collect()
    }

    /// The close dialog of `id`, the window at `pos`, where it takes the
    /// input there, with the origin to report for it.
    pub(crate) fn close_dialog_hit(
        &self,
        state: &State,
        id: u64,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.close_dialog_active(state, id)?;
        let dialog = self.close_dialog_drawn(state, id)?;
        let local = dialog.placement.to_local(pos);
        (Rectangle::from_size(dialog.size).to_f64().contains(local)
            && crate::layer::accepts_input(&dialog.surface, local.to_i32_floor().into()))
        .then(|| (dialog.surface, dialog.placement.focus(pos)))
    }

    /// Whether `id`'s attached modal dialog keeps a press at `pos` from
    /// it. The close dialog is the shell's, not the blocked window's.
    pub(super) fn modal_blocks(&self, state: &State, id: u64, pos: Point<f64, Logical>) -> bool {
        self.modal_target(id) != id && self.close_dialog_hit(state, id, pos).is_none()
    }

    /// `id`'s close dialog where it takes the keyboard: not one that the
    /// shell is fading out.
    fn close_dialog_keyboard(&self, state: &State, id: u64) -> Option<WlSurface> {
        self.close_dialog_active(state, id)
            .filter(crate::layer::surface_takes_keyboard_on_press)
    }

    /// The surface that has the keyboard while `id` has focus: its close
    /// dialog, else its own.
    pub(super) fn keyboard_surface(&self, state: &State, id: u64) -> Option<WlSurface> {
        self.close_dialog_keyboard(state, id)
            .or_else(|| self.surface_of(id))
    }

    /// Give the focused window's close dialog the keyboard as it shows,
    /// and the window as it hides. Whoever else holds the keyboard (the
    /// lock, the overview, a menu, a dialog of the shell) keeps it.
    pub(super) fn reconcile_close_dialog_focus(&mut self, state: &mut State) {
        if self.session_locked
            || self.overview_open
            || self.overview_held.is_some()
            || self.exclusive_held.is_some()
            || state.popup_grab_active()
        {
            return;
        }
        let focused = self.model.focused();
        let dialog = focused.and_then(|id| self.close_dialog_keyboard(state, id));
        if dialog == self.close_dialog_held {
            return;
        }
        let previous = std::mem::replace(&mut self.close_dialog_held, dialog);
        let Some(keyboard) = self.keyboard.clone() else {
            return;
        };
        let holder = keyboard.current_focus();
        let window = focused.and_then(|id| self.surface_of(id));
        if holder.is_some() && holder != previous && holder != window {
            return;
        }
        let target = self.close_dialog_held.clone().or(window);
        if holder != target {
            keyboard.set_focus(state, target.clone(), SERIAL_COUNTER.next_serial());
            state.sync_selection_focus(target.as_ref());
        }
    }

    /// Bring the shell's dialogs in line with the shown ones: show new
    /// ones, move ones whose window moved, hide ones whose window left
    /// the screen, answered, went away, or the lock took.
    fn place_close_dialogs(&mut self, state: &State) {
        let shown: Vec<u64> = self.alive.checks.shown().collect();
        let gone: Vec<u64> = self
            .alive
            .placed
            .keys()
            .copied()
            .filter(|id| !shown.contains(id))
            .collect();
        for id in gone {
            if let Some(Some(_)) = self.alive.placed.remove(&id) {
                self.alive.hide_dialog(id);
            }
        }
        for id in shown {
            let placement = self.close_dialog_placement(state, id);
            let previous = self.alive.placed.get(&id);
            if previous == Some(&placement) {
                continue;
            }
            match &placement {
                Some(placement) => {
                    self.alive.hiding.remove(&id);
                    self.alive.outbox.push(Message::ShowCloseDialog {
                        window: id,
                        app_id: placement.app_id.clone(),
                        connector: placement.connector.clone(),
                        x: placement.frame.loc.x,
                        y: placement.frame.loc.y,
                        width: placement.frame.size.w,
                        height: placement.frame.size.h,
                    });
                }
                None => {
                    if previous.is_some_and(Option::is_some) {
                        self.alive.hide_dialog(id);
                    }
                }
            }
            self.alive.placed.insert(id, placement);
        }
    }
}
