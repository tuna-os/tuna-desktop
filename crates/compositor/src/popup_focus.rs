//! The leave a closed panel menu owes the panel (#352).
//!
//! GTK counts a popover's keyboard focus as its window's. GDK, though,
//! drops every event of an unmapped surface (`gdk_surface_handle_event`,
//! gdksurface.c, GTK 4.22), so the `wl_keyboard.leave` of a popover that
//! has already closed never reaches GTK: the panel window stays active, on
//! AT-SPI too, while an application has the keyboard, and a screen reader
//! started then begins at the top bar. GTK has no call to clear that state.
//!
//! So the panel's own surface, still mapped, hears an enter (no change to
//! GTK, which believes the window active) and at once a leave. The seat's
//! focus is not involved: it went to its owner when the menu closed, and
//! no key is lost or delivered twice.
//!
//! The pair waits [`PANEL_LEAVE_DELAY`], because closing the menu puts
//! GTK's focus on the panel button and Orca looks the button up after the
//! event: gone inactive by then, the button is not focused and Orca skips
//! the "System", "menu." it owes the user.

use std::time::{Duration, Instant};

use smithay::{
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::SERIAL_COUNTER,
    wayland::{compositor::get_role, shell::wlr_layer::LAYER_SURFACE_ROLE},
};

use crate::State;

/// How long the panel stays active after its menu closed.
pub const PANEL_LEAVE_DELAY: Duration = Duration::from_secs(1);

/// The layer surfaces whose grabbed popups took the keyboard.
#[derive(Debug, Default)]
pub(crate) struct PanelLeaves {
    /// The layer surface the newest popup grab hangs from; `None` for an
    /// application's popup, whose window gets the keyboard back itself.
    grab: Option<WlSurface>,
    /// Surfaces owed a leave, and when.
    owed: Vec<(WlSurface, Instant)>,
}

/// What to do with an owed leave, by where the keyboard is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owed {
    /// The surface has the keyboard and will hear its real leave.
    Settled,
    /// The same client has the keyboard on another surface: an enter now
    /// would misplace GDK's keyboard focus.
    Wait,
    /// Nothing of the client has the keyboard.
    Send,
}

fn owed(on_surface: bool, on_client: bool) -> Owed {
    match (on_surface, on_client) {
        (true, _) => Owed::Settled,
        (false, true) => Owed::Wait,
        (false, false) => Owed::Send,
    }
}

impl State {
    /// A popup took the grab: remember the layer surface it hangs from,
    /// which is active again and owed nothing until this grab ends.
    pub(crate) fn note_popup_grab_layer(&mut self) {
        let layer = self
            .popup_grab_root()
            .filter(|root| get_role(root) == Some(LAYER_SURFACE_ROLE));
        self.panel_leaves
            .owed
            .retain(|(surface, _)| Some(surface) != layer.as_ref());
        self.panel_leaves.grab = layer;
    }

    /// The last grabbed popup is gone and the keyboard is back with its
    /// owner: the popup's layer surface is owed a leave.
    pub(crate) fn owe_panel_leave(&mut self, now: Instant) {
        if let Some(layer) = self.panel_leaves.grab.take() {
            self.panel_leaves
                .owed
                .push((layer, now + PANEL_LEAVE_DELAY));
        }
    }

    fn owed_state(&self, surface: &WlSurface) -> Owed {
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        owed(
            focus.as_ref() == Some(surface),
            focus.is_some_and(|focus| focus.id().same_client_as(&surface.id())),
        )
    }

    /// Send the leaves due at `now`.
    pub fn send_panel_leaves(&mut self, now: Instant) {
        if self.panel_leaves.owed.is_empty() {
            return;
        }
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let mut waiting = std::mem::take(&mut self.panel_leaves.owed);
        waiting.retain(|(surface, due)| {
            let Some(client) = surface.client().filter(|_| surface.is_alive()) else {
                return false;
            };
            match self.owed_state(surface) {
                Owed::Settled => return false,
                Owed::Send if *due <= now => {}
                Owed::Send | Owed::Wait => return true,
            }
            for bound in keyboard.client_keyboards(&client) {
                bound.enter(SERIAL_COUNTER.next_serial().into(), surface, Vec::new());
                bound.leave(SERIAL_COUNTER.next_serial().into(), surface);
            }
            false
        });
        self.panel_leaves.owed = waiting;
    }

    /// When [`Self::send_panel_leaves`] next has something to send. A leave
    /// waiting for the keyboard to move has no time: the move is a tick.
    pub(crate) fn panel_leave_deadline(&self) -> Option<Instant> {
        self.panel_leaves
            .owed
            .iter()
            .filter(|(surface, _)| self.owed_state(surface) == Owed::Send)
            .map(|(_, due)| *due)
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leave_is_sent_only_while_the_client_has_no_keyboard() {
        assert_eq!(owed(true, true), Owed::Settled);
        assert_eq!(owed(false, true), Owed::Wait);
        assert_eq!(owed(false, false), Owed::Send);
    }
}
