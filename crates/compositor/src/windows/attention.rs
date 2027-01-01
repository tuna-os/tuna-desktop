//! Mutter 51's window attention flags, which gnome-shell's
//! `windowAttentionHandler.js` turns into the "“%s” is ready"
//! notification (the shell's half is `tuna-shell-gtk`'s
//! `window_attention`).
//!
//! - `demands-attention` (`window.c` `wm_state_demands_attention`): set by
//!   `meta_window_set_demands_attention` when an xdg-activation token
//!   fails `token_can_activate` (`meta-wayland-activation.c`
//!   `maybe_activate`), and by an X11 client's `_NET_WM_STATE` message
//!   adding or toggling `_NET_WM_STATE_DEMANDS_ATTENTION`. Mutter sets it
//!   only on a window that is at least partly obscured: on another
//!   workspace, minimized, or overlapped by a window above it. Cleared
//!   when the window takes focus, by the client's removing message, or
//!   when the window goes. X11 windows carry it in `_NET_WM_STATE`
//!   (`set_net_wm_state`).
//! - `urgent` (`meta_window_set_urgent`): the X11 `WM_HINTS` urgency
//!   hint, read at map and whenever `WM_HINTS` changes.
//!
//! The shell hears both for every flagged window the taskbar does not
//! skip (`Message::WindowAttention`, `meta_window_is_skip_taskbar`).
//! Not modelled: an X11 client's own `_NET_WM_STATE_SKIP_TASKBAR` and
//! `_NET_WM_STATE_DEMANDS_ATTENTION` in its initial `_NET_WM_STATE`
//! (smithay does not keep a client's initial state), and stale
//! `_NET_ACTIVE_WINDOW` requests (see `x11_activate_request`).

use std::collections::{BTreeMap, HashSet};

use smithay::desktop::WindowSurface;
#[cfg(feature = "xwayland")]
use smithay::xwayland::xwm::WmWindowType;

use super::{read_modal, WindowManager};
#[cfg(feature = "xwayland")]
use crate::State;

/// The flagged windows, by model id.
#[derive(Debug, Default)]
pub(super) struct Attention {
    /// `wm_state_demands_attention`.
    demands: HashSet<u64>,
    /// `urgent`.
    urgent: HashSet<u64>,
}

impl WindowManager {
    /// `meta_window_set_demands_attention`: flag `id` unless it is in
    /// full view, where "there's no point setting the flag".
    pub(crate) fn set_demands_attention(&mut self, id: u64) {
        if !self.windows.contains_key(&id)
            || self.attention.demands.contains(&id)
            || !self.obscured(id)
        {
            return;
        }
        self.attention.demands.insert(id);
        self.sync_x11_demands_attention(id);
    }

    /// `meta_window_unset_demands_attention`.
    pub(super) fn unset_demands_attention(&mut self, id: u64) {
        if self.attention.demands.remove(&id) {
            self.sync_x11_demands_attention(id);
        }
    }

    /// A window that went: nothing of it is left to report.
    pub(super) fn forget_attention(&mut self, id: u64) {
        self.attention.demands.remove(&id);
        self.attention.urgent.remove(&id);
    }

    /// Whether `id` demands attention (mutter's `demands-attention`).
    pub fn demands_attention(&self, id: u64) -> bool {
        self.attention.demands.contains(&id)
    }

    /// Whether `id` carries the X11 urgency hint (mutter's `urgent`).
    pub fn is_urgent(&self, id: u64) -> bool {
        self.attention.urgent.contains(&id)
    }

    /// What the shell hears (`Message::WindowAttention`): each flagged
    /// window the taskbar does not skip, with `(demands_attention,
    /// urgent)`.
    pub fn attention(&self) -> BTreeMap<u64, (bool, bool)> {
        self.attention
            .demands
            .iter()
            .chain(&self.attention.urgent)
            .copied()
            .filter(|id| !self.skips_taskbar(*id))
            .map(|id| (id, (self.demands_attention(id), self.is_urgent(id))))
            .collect()
    }

    /// The obscured test of `meta_window_set_demands_attention`: a window
    /// off the active workspace or minimized is obscured, else one is
    /// when a window above it on the active workspace overlaps its frame.
    /// Frames count only where they show ([`WindowManager::shown_in`]): a
    /// window showing nowhere is obscured and covers nothing.
    /// Mutter walks its whole stack there, minimized windows included.
    fn obscured(&self, id: u64) -> bool {
        let active = self.model.active_workspace();
        let on_active = |id: u64| {
            self.on_all_workspaces(id)
                || self
                    .model
                    .window(id)
                    .is_some_and(|entry| entry.workspace == active)
        };
        let Some(window) = self.windows.get(&id) else {
            return true;
        };
        if !on_active(id) || self.hidden_windows().contains(&id) {
            return true;
        }
        let Some(shown) = self.shown_in(id, window.geometry) else {
            return true;
        };
        self.stacking
            .iter()
            .rev()
            .take_while(|other| **other != id)
            .filter(|other| on_active(**other))
            .filter_map(|other| self.shown_in(*other, self.windows.get(other)?.geometry))
            .any(|other| other.overlaps(shown))
    }

    /// `meta_window_is_skip_taskbar` as `recalc_features` derives it: a
    /// modal dialog with a parent (xdg-dialog on Wayland; an X11 dialog,
    /// or a normal window mutter retypes as one, with `WM_TRANSIENT_FOR`)
    /// and every X11 type but normal and dialog.
    fn skips_taskbar(&self, id: u64) -> bool {
        if self.is_launcher(id) {
            return true;
        }
        let Some(window) = self.windows.get(&id) else {
            return true;
        };
        match window.surface.underlying_surface() {
            WindowSurface::Wayland(toplevel) => {
                read_modal(toplevel) && self.transient_parent(id).is_some()
            }
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(surface) => match surface.window_type() {
                None | Some(WmWindowType::Normal | WmWindowType::Dialog) => {
                    self.transient_parent(id).is_some()
                }
                Some(_) => true,
            },
        }
    }

    /// `set_net_wm_state`: an X11 window's `_NET_WM_STATE` carries
    /// `_NET_WM_STATE_DEMANDS_ATTENTION` while it demands attention.
    fn sync_x11_demands_attention(&self, id: u64) {
        #[cfg(feature = "xwayland")]
        if let Some(surface) = self.windows.get(&id).and_then(|w| w.surface.x11_surface()) {
            if let Err(error) = surface.set_demands_attention(self.demands_attention(id)) {
                eprintln!("tuna-compositor: X11 demands-attention state not set: {error}");
            }
        }
        #[cfg(not(feature = "xwayland"))]
        let _ = id;
    }

    /// The X11 urgency hint (`WM_HINTS` `UrgencyHint`), mutter's
    /// `meta_window_set_urgent` from `reload_wm_hints`.
    #[cfg(feature = "xwayland")]
    pub(super) fn sync_x11_urgency(&mut self, id: u64) {
        let urgent = self
            .windows
            .get(&id)
            .and_then(|w| w.surface.x11_surface())
            .and_then(|surface| surface.hints())
            .is_some_and(|hints| hints.urgent);
        if urgent {
            self.attention.urgent.insert(id);
        } else {
            self.attention.urgent.remove(&id);
        }
    }

    /// An X11 `_NET_WM_STATE` message adding, removing or toggling
    /// `_NET_WM_STATE_DEMANDS_ATTENTION` (window-x11.c
    /// `meta_window_x11_client_message`).
    #[cfg(feature = "xwayland")]
    pub(super) fn x11_demands_attention_request(&mut self, xid: u32, demands: bool) {
        let Some(id) = self.x11.id_of(xid) else {
            return;
        };
        if demands {
            self.set_demands_attention(id);
        } else {
            self.unset_demands_attention(id);
        }
    }

    /// A client's `_NET_ACTIVE_WINDOW` message (EWMH). Mutter's
    /// `window-x11.c` client_message_event hands it to
    /// `meta_window_activate_full`: a pager (source 2) activates, an
    /// application (source 1, or 0 from an old client) is subject to
    /// focus-stealing prevention and otherwise demands attention. Tuna
    /// has no X server user time to compare, so an application activates
    /// when nothing has focus or the focused window is an X11 window of
    /// the same process, and demands attention otherwise. So does one
    /// starting on the workspace `open-on-workspace` sent it to.
    #[cfg(feature = "xwayland")]
    pub(super) fn x11_activate_request(&mut self, state: &mut State, xid: u32, source: u32) {
        let Some(id) = self.x11.id_of(xid) else {
            return;
        };
        let launch = source != 2 && self.is_sent_launch_activation(id, std::time::Instant::now());
        if !launch && self.x11_may_activate(id, source) {
            self.activate_for_client(state, id);
        } else {
            self.set_demands_attention(id);
        }
    }

    #[cfg(feature = "xwayland")]
    fn x11_may_activate(&self, id: u64, source: u32) -> bool {
        if source == 2 {
            return true;
        }
        let Some(focused) = self.model.focused() else {
            return true;
        };
        if focused == id {
            return true;
        }
        let pid = |id: u64| match self.windows.get(&id)?.surface.underlying_surface() {
            WindowSurface::X11(surface) => surface.pid(),
            _ => None,
        };
        pid(id).is_some() && pid(id) == pid(focused)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface as ServerSurface;
    use smithay::utils::SERIAL_COUNTER;
    use wayland_client::{
        protocol::{
            wl_compositor::WlCompositor,
            wl_registry::{self, WlRegistry},
            wl_surface::WlSurface,
        },
        Connection, Dispatch, Proxy, QueueHandle,
    };

    use crate::{windows::FocusRing, TestCompositor};

    const ACCENT: [f32; 3] = [0.2, 0.4, 0.8];

    /// A client that only makes a surface.
    #[derive(Default)]
    struct Client {
        compositor: Option<WlCompositor>,
    }

    impl Dispatch<WlRegistry, ()> for Client {
        fn event(
            client: &mut Self,
            registry: &WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name, interface, ..
            } = event
            {
                if interface == "wl_compositor" {
                    client.compositor = Some(registry.bind(name, 4, qh, ()));
                }
            }
        }
    }
    wayland_client::delegate_noop!(Client: WlCompositor);
    wayland_client::delegate_noop!(Client: ignore WlSurface);

    /// #2027: unlike the ring, the border of any urgent window shows it,
    /// focused or not.
    #[test]
    fn strip_border_is_urgent_on_any_window_that_asks_for_attention() {
        const ACTIVE: [f32; 3] = [1.0, 0.0, 0.0];
        const INACTIVE: [f32; 3] = [0.0, 1.0, 0.0];
        const URGENT: [f32; 3] = [0.0, 0.0, 1.0];

        let mut comp = TestCompositor::new();
        let mut manager = comp.window_manager();
        let border = FocusRing::border_default().with_keys(4, "#ff0000", "#00ff00", "#0000ff");
        manager.set_strip_border(&mut comp.state, border);
        let workspace = manager.model.active_workspace();
        let focused = manager.model.insert("focused", None, workspace);
        let other = manager.model.insert("other", None, workspace);
        assert!(manager.model.set_focused(Some(focused)));

        for (id, calm) in [(focused, ACTIVE), (other, INACTIVE)] {
            assert_eq!(manager.strip_border_look(&comp.state, id).0, calm);
            manager.attention.urgent.insert(id);
            assert_eq!(manager.strip_border_look(&comp.state, id).0, URGENT);
            manager.attention.urgent.remove(&id);
            manager.attention.demands.insert(id);
            assert_eq!(manager.strip_border_look(&comp.state, id).0, URGENT);
            manager.unset_demands_attention(id);
            assert_eq!(manager.strip_border_look(&comp.state, id).0, calm);
        }
    }

    /// #2027: `focus-ring-urgent-color` while the focused window is
    /// `urgent` or demands attention, each on its own, whoever holds the
    /// keyboard; the colour before it once the flag clears.
    #[test]
    fn focus_ring_is_urgent_while_the_focused_window_asks_for_attention() {
        const ACTIVE: Option<[f32; 3]> = Some([1.0, 0.0, 0.0]);
        const INACTIVE: Option<[f32; 3]> = Some([0.0, 1.0, 0.0]);
        const URGENT: Option<[f32; 3]> = Some([0.0, 0.0, 1.0]);

        let mut comp = TestCompositor::new();
        let mut manager = comp.window_manager();
        manager.set_focus_ring(FocusRing::from_keys(4, "#ff0000", "#00ff00", "#0000ff"));
        let workspace = manager.model.active_workspace();
        let focused = manager.model.insert("focused", None, workspace);
        let other = manager.model.insert("other", None, workspace);
        assert!(manager.model.set_focused(Some(focused)));

        // The surface a shell menu would take the keyboard with.
        let (stream, server) = UnixStream::pair().unwrap();
        let server = comp.add_client(server);
        let conn = Connection::from_socket(stream).unwrap();
        let mut queue = conn.new_event_queue::<Client>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        conn.flush().unwrap();
        comp.pump();
        queue.prepare_read().unwrap().read().unwrap();
        let mut client = Client::default();
        queue.dispatch_pending(&mut client).unwrap();
        let menu = client.compositor.unwrap().create_surface(&qh, ());
        conn.flush().unwrap();
        comp.pump();
        let menu: ServerSurface = server
            .object_from_protocol_id(&comp.display.handle(), menu.id().protocol_id())
            .unwrap();

        for (keyboard, calm) in [(None, ACTIVE), (Some(menu), INACTIVE)] {
            let seat = comp.state.seat.get_keyboard().unwrap();
            seat.set_focus(&mut comp.state, keyboard, SERIAL_COUNTER.next_serial());
            assert_eq!(manager.focus_ring_color(&comp.state, ACCENT), calm);

            manager.attention.urgent.insert(focused);
            assert_eq!(manager.focus_ring_color(&comp.state, ACCENT), URGENT);
            manager.attention.urgent.remove(&focused);
            assert_eq!(manager.focus_ring_color(&comp.state, ACCENT), calm);

            manager.attention.demands.insert(focused);
            assert_eq!(manager.focus_ring_color(&comp.state, ACCENT), URGENT);
            manager.unset_demands_attention(focused);
            assert_eq!(manager.focus_ring_color(&comp.state, ACCENT), calm);

            // Another window's flags leave the ring alone.
            manager.attention.urgent.insert(other);
            manager.attention.demands.insert(other);
            assert_eq!(manager.focus_ring_color(&comp.state, ACCENT), calm);

            // Until strip navigation selects it and the ring moves there.
            manager.strip_preview = vec![other];
            assert_eq!(manager.strip_selected(), Some(other));
            assert_eq!(manager.focus_ring_color(&comp.state, ACCENT), URGENT);
            manager.forget_attention(other);
            assert_eq!(manager.focus_ring_color(&comp.state, ACCENT), calm);
            manager.strip_preview.clear();
        }
    }
}
