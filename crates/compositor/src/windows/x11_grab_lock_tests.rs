//! `org.gnome.mutter.wayland xwayland-allow-grabs` (P-SY-09): a granted
//! Xwayland keyboard grab locks keyboard focus on an override-redirect
//! window, on a real Xwayland with Smithay's X11 window manager and the
//! window manager of this crate. The grabbing window belongs to an X11
//! connection of its own, so the keys it gets can be read.

use std::time::{Duration, Instant};

use x11rb::{
    connection::Connection,
    protocol::{
        xproto::{
            AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, GrabStatus,
            PropMode, WindowClass,
        },
        Event,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    COPY_DEPTH_FROM_PARENT, CURRENT_TIME,
};

use super::*;
use crate::xwayland_grab::xwayland_tests::{Session, LIMIT};

/// Evdev codes, and the X keycode of `A_KEY`.
const A_KEY: u32 = 30;
const X_A_KEY: u8 = 38;

struct Desktop {
    session: Session,
    manager: WindowManager,
    client: RustConnection,
}

/// An override-redirect window of the grabbing client.
struct Popup {
    window: u32,
    surface: WlSurface,
}

impl Desktop {
    fn start(allow_grabs: bool) -> Self {
        let mut session = Session::start();
        let manager = WindowManager::new(&mut session.state);
        session.state.set_xwayland_allow_grabs(allow_grabs);
        let (client, _) = RustConnection::connect(Some(&session.display_name)).unwrap();
        Self {
            session,
            manager,
            client,
        }
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + LIMIT;
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.tick();
        }
    }

    fn tick(&mut self) {
        self.session.pump();
        self.manager.reconcile(&mut self.session.state);
    }

    /// Ticks until whatever was requested had time to arrive.
    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            self.tick();
        }
    }

    fn create(&self, class: &str, override_redirect: bool) -> u32 {
        let x = &self.client;
        let window = x.generate_id().unwrap();
        let screen = &x.setup().roots[0];
        x.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            screen.root,
            10,
            10,
            200,
            100,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new()
                .background_pixel(screen.white_pixel)
                .override_redirect(u32::from(override_redirect))
                .event_mask(EventMask::KEY_PRESS),
        )
        .unwrap();
        x.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            format!("{class}\0{class}\0").as_bytes(),
        )
        .unwrap();
        x.map_window(window).unwrap();
        x.flush().unwrap();
        window
    }

    /// A focused managed window; returns its surface.
    fn window(&mut self) -> WlSurface {
        let window = self.create("editor", false);
        self.until("the managed window's focus", |desktop| {
            desktop
                .manager
                .x11
                .id_of(window)
                .is_some_and(|id| desktop.manager.model.focused() == Some(id))
                && desktop.focus().is_some()
        });
        self.focus().unwrap()
    }

    fn popup(&mut self, class: &str) -> Popup {
        let window = self.create(class, true);
        self.until("the override-redirect window", |desktop| {
            desktop
                .manager
                .x11_unmanaged_state()
                .iter()
                .any(|entry| entry.0 == window && entry.3)
        });
        let surface = self.manager.x11_unmanaged_entries().pop().unwrap().0;
        Popup { window, surface }
    }

    /// `XGrabKeyboard` on the popup, then the compositor's decision.
    fn grab(&mut self, popup: &Popup) -> bool {
        let reply = self
            .client
            .grab_keyboard(
                false,
                popup.window,
                CURRENT_TIME,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!(reply.status, GrabStatus::SUCCESS);
        let mut decided = None;
        self.until("the grab decision", |desktop| {
            decided = desktop
                .session
                .state
                .protocols
                .xwayland_grabs
                .decision(&popup.surface);
            decided.is_some()
        });
        self.settle();
        decided.unwrap()
    }

    fn focus(&self) -> Option<WlSurface> {
        self.session
            .state
            .seat
            .get_keyboard()
            .unwrap()
            .current_focus()
    }

    fn key(&mut self, keycode: u32, pressed: bool) {
        self.manager.on_input(
            &mut self.session.state,
            ManagerInput::Key {
                keycode,
                pressed,
                time: 1,
            },
        );
    }

    /// Press `A_KEY` and wait for `window`'s client to get it.
    fn key_reaches(&mut self, window: u32) {
        self.key(A_KEY, true);
        self.key(A_KEY, false);
        self.until("the key at the grabbing window", |desktop| {
            std::iter::from_fn(|| desktop.client.poll_for_event().unwrap()).any(|event| {
                matches!(event, Event::KeyPress(key) if key.event == window && key.detail == X_A_KEY)
            })
        });
    }
}

#[test]
fn without_xwayland_allow_grabs_an_override_redirect_grab_takes_no_focus() {
    let mut desktop = Desktop::start(false);
    let editor = desktop.window();
    let popup = desktop.popup("remote-viewer");
    assert!(desktop.grab(&popup), "granted, by the built-in rules");
    assert_eq!(desktop.focus(), Some(editor));
    assert!(!desktop.session.state.shortcuts_inhibited());
}

#[test]
fn a_denied_window_is_never_locked_onto() {
    let mut desktop = Desktop::start(true);
    let editor = desktop.window();
    let unlisted = desktop.popup("xterm");
    assert!(!desktop.grab(&unlisted));
    assert_eq!(desktop.focus(), Some(editor.clone()));
    desktop.client.ungrab_keyboard(CURRENT_TIME).unwrap();
    desktop.settle();
    desktop
        .session
        .state
        .set_xwayland_grab_access_rules(crate::xwayland_grab::AccessRules::new(&[
            "!remote-viewer".to_owned(),
        ]));
    let denied = desktop.popup("remote-viewer");
    assert!(!desktop.grab(&denied));
    assert_eq!(desktop.focus(), Some(editor));
}

#[test]
fn an_allowed_grab_locks_focus_until_the_grab_is_destroyed() {
    let mut desktop = Desktop::start(true);
    let editor = desktop.window();
    let focused = desktop.manager.model.focused();
    let popup = desktop.popup("remote-viewer");
    assert!(desktop.grab(&popup));
    assert_eq!(desktop.focus(), Some(popup.surface.clone()));
    assert!(desktop.session.state.shortcuts_inhibited());
    // Mutter moves the keyboard alone, not the focus window.
    assert_eq!(desktop.manager.model.focused(), focused);
    desktop.key_reaches(popup.window);

    // Another window taking focus does not take the keyboard.
    let other = desktop.create("other", false);
    desktop.until("the second window's focus", |desktop| {
        desktop
            .manager
            .x11
            .id_of(other)
            .is_some_and(|id| desktop.manager.model.focused() == Some(id))
    });
    desktop.settle();
    assert_eq!(desktop.focus(), Some(popup.surface.clone()));

    desktop.client.ungrab_keyboard(CURRENT_TIME).unwrap();
    desktop.client.flush().unwrap();
    desktop.until("the keyboard's return", |desktop| {
        desktop.focus() != Some(popup.surface.clone())
    });
    let now = desktop.manager.model.focused().unwrap();
    assert_eq!(Some(now), desktop.manager.x11.id_of(other));
    assert_eq!(desktop.focus(), desktop.manager.surface_of(now));
    assert_ne!(desktop.focus(), Some(editor));
}

#[test]
fn unmapping_or_destroying_the_locked_window_gives_the_keyboard_back() {
    let mut desktop = Desktop::start(true);
    let editor = desktop.window();
    for destroy in [false, true] {
        let popup = desktop.popup("remote-viewer");
        assert!(desktop.grab(&popup));
        assert_eq!(desktop.focus(), Some(popup.surface.clone()));
        if destroy {
            desktop.client.destroy_window(popup.window).unwrap();
        } else {
            desktop.client.unmap_window(popup.window).unwrap();
        }
        desktop.client.flush().unwrap();
        desktop.until("the keyboard's return", |desktop| {
            desktop.focus() == Some(editor.clone())
        });
    }
}

#[test]
fn super_escape_ends_the_focus_lock() {
    let mut desktop = Desktop::start(true);
    let editor = desktop.window();
    let popup = desktop.popup("remote-viewer");
    assert!(desktop.grab(&popup));
    assert_eq!(desktop.focus(), Some(popup.surface.clone()));
    desktop.key(SUPER_LEFT_KEYCODE, true);
    desktop.key(ESCAPE_KEYCODE, true);
    desktop.key(ESCAPE_KEYCODE, false);
    desktop.key(SUPER_LEFT_KEYCODE, false);
    desktop.settle();
    assert_eq!(desktop.focus(), Some(editor));
    assert!(!desktop.session.state.shortcuts_inhibited());
}

#[test]
fn the_lock_screen_keeps_its_keys_and_ends_the_focus_lock() {
    let mut desktop = Desktop::start(true);
    let editor = desktop.window();
    let popup = desktop.popup("remote-viewer");
    assert!(desktop.grab(&popup));
    assert_eq!(desktop.focus(), Some(popup.surface.clone()));
    desktop
        .manager
        .hold_lock_focus(&mut desktop.session.state, None);
    desktop.settle();
    assert_eq!(desktop.focus(), None, "nothing behind the lock has focus");
    desktop.manager.unlock_input(&mut desktop.session.state);
    desktop.settle();
    assert_eq!(desktop.focus(), Some(editor));
}
