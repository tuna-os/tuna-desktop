//! X11 modal roles dim their parent (#498), on a real Xwayland with
//! Smithay's X11 window manager and the window manager of this crate.

use std::time::Duration;

use tuna_shell_control::motion::MotionPolicy;
use x11rb::{
    connection::Connection,
    protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
        WindowClass,
    },
    wrapper::ConnectionExt as _,
    COPY_DEPTH_FROM_PARENT,
};

use super::*;
use crate::{modal_dim::DIM_MULTIPLIER, xwayland_grab::xwayland_tests::Session};

struct Desktop {
    session: Session,
    manager: WindowManager,
}

impl Desktop {
    fn start() -> Self {
        let mut session = Session::start();
        let manager = WindowManager::new(&mut session.state);
        Self { session, manager }
    }

    fn atom(&self, name: &str) -> u32 {
        let cookie = self.session.x.intern_atom(false, name.as_bytes()).unwrap();
        cookie.reply().unwrap().atom
    }

    /// Map a window of EWMH `kind` (`_NET_WM_WINDOW_TYPE_*`, or none),
    /// transient for `parent`, with `modal` in its initial `_NET_WM_STATE`.
    fn map(&mut self, kind: Option<&str>, parent: Option<u32>, modal: bool) -> (u32, u64) {
        let kind = kind.map(|kind| self.atom(&format!("_NET_WM_WINDOW_TYPE_{kind}")));
        let (type_atom, state_atom, modal_atom) = (
            self.atom("_NET_WM_WINDOW_TYPE"),
            self.atom("_NET_WM_STATE"),
            self.atom("_NET_WM_STATE_MODAL"),
        );
        let x = &self.session.x;
        let window = x.generate_id().unwrap();
        x.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            self.session.root,
            0,
            0,
            200,
            100,
            0,
            WindowClass::INPUT_OUTPUT,
            x.setup().roots[0].root_visual,
            &CreateWindowAux::new(),
        )
        .unwrap();
        let set = |property: u32, kind: AtomEnum, value: u32| {
            x.change_property32(PropMode::REPLACE, window, property, kind, &[value])
                .unwrap();
        };
        if let Some(kind) = kind {
            set(type_atom, AtomEnum::ATOM, kind);
        }
        if let Some(parent) = parent {
            set(AtomEnum::WM_TRANSIENT_FOR.into(), AtomEnum::WINDOW, parent);
        }
        if modal {
            set(state_atom, AtomEnum::ATOM, modal_atom);
        }
        x.map_window(window).unwrap();
        x.flush().unwrap();
        let manager = &mut self.manager;
        self.session.until("the managed X11 window", |session| {
            manager.reconcile(&mut session.state);
            manager.x11_index.contains_key(&window)
        });
        (window, self.manager.x11_index[&window])
    }

    /// EWMH `_NET_WM_STATE` request (0 removes, 1 adds, 2 toggles) from
    /// `window`'s client, as `gtk_window_set_modal` sends it once mapped.
    fn request_modal(&mut self, window: u32, action: u32) {
        let (state, modal) = (self.atom("_NET_WM_STATE"), self.atom("_NET_WM_STATE_MODAL"));
        let x = &self.session.x;
        x.send_event(
            false,
            self.session.root,
            EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
            ClientMessageEvent::new(32, window, state, [action, modal, 0, 1, 0]),
        )
        .unwrap();
        x.flush().unwrap();
    }

    fn step(&mut self) {
        self.manager.reconcile(&mut self.session.state);
        self.manager
            .step_modal_dim(Duration::ZERO, MotionPolicy::default(), false, true);
    }

    fn brightness(&mut self, id: u64) -> f32 {
        self.step();
        self.manager.modal_dim().multiplier(id)
    }

    fn until_brightness(&mut self, id: u64, expected: f32, what: &str) {
        let manager = &mut self.manager;
        self.session.until(what, |session| {
            manager.reconcile(&mut session.state);
            manager.step_modal_dim(Duration::ZERO, MotionPolicy::default(), false, true);
            manager.modal_dim().multiplier(id) == expected
        });
    }
}

#[test]
fn x11_modal_dialogs_dim_their_parent_as_mutter_attaches_them() {
    let mut desktop = Desktop::start();
    let (parent, id) = desktop.map(Some("NORMAL"), None, false);

    // Transient alone is no modal role, whatever the type.
    let (dialog, dialog_id) = desktop.map(Some("DIALOG"), Some(parent), false);
    assert_eq!(desktop.manager.transient_parent(dialog_id), Some(id));
    assert_eq!(desktop.brightness(id), 1.0);
    // Nor is the modal state without a dialog type
    // (meta_window_x11_recalc_window_type).
    desktop.map(Some("UTILITY"), Some(parent), true);
    desktop.map(Some("NORMAL"), Some(parent), true);
    assert_eq!(desktop.brightness(id), 1.0);

    // Modal set and removed live.
    desktop.request_modal(dialog, 1);
    desktop.until_brightness(id, DIM_MULTIPLIER, "the live modal request");
    desktop.request_modal(dialog, 0);
    desktop.until_brightness(id, 1.0, "the modal state's removal");
    desktop.request_modal(dialog, 2);
    desktop.until_brightness(id, DIM_MULTIPLIER, "the modal toggle");
    desktop.request_modal(dialog, 2);
    desktop.until_brightness(id, 1.0, "the second modal toggle");

    // Modal before the map; an untyped transient is a dialog. The dim
    // ends with the dialog's window.
    let (untyped, untyped_id) = desktop.map(None, Some(parent), true);
    assert_eq!(desktop.brightness(id), DIM_MULTIPLIER);
    assert_eq!(desktop.brightness(untyped_id), 1.0);
    desktop.session.x.destroy_window(untyped).unwrap();
    desktop.session.x.flush().unwrap();
    desktop.until_brightness(id, 1.0, "the closed dialog");

    // A modal dialog without a managed parent dims nothing.
    desktop.map(Some("DIALOG"), None, true);
    desktop.step();
    assert_eq!(
        desktop.manager.modal_dim().to_json()["parents"],
        serde_json::json!([])
    );
}
