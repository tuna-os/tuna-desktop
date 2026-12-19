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
        if !on_active(id) || self.hidden_by_minimize().contains(&id) {
            return true;
        }
        self.stacking
            .iter()
            .rev()
            .take_while(|other| **other != id)
            .filter(|other| on_active(**other))
            .filter_map(|other| self.windows.get(other))
            .any(|other| other.geometry.overlaps(window.geometry))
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
        let Some(id) = self.x11_index.get(&xid).copied() else {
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
    /// the same process, and demands attention otherwise.
    #[cfg(feature = "xwayland")]
    pub(super) fn x11_activate_request(&mut self, state: &mut State, xid: u32, source: u32) {
        let Some(id) = self.x11_index.get(&xid).copied() else {
            return;
        };
        if self.x11_may_activate(id, source) {
            self.activate(state, Some(id), self.focus_policy.raise_on_click);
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
