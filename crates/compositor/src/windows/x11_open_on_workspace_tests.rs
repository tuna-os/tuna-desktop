//! `org.tuna.shell.strip open-on-workspace` (#2006) with X11 windows, on a
//! real Xwayland with Smithay's X11 window manager and the window manager
//! of this crate.

use std::time::{Duration, Instant};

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
use crate::xwayland_grab::xwayland_tests::Session;

struct Desktop {
    session: Session,
    manager: WindowManager,
}

impl Desktop {
    /// Scroll mode with 'Mail' the second workspace, where `XMail` opens.
    fn start() -> Self {
        let mut session = Session::start();
        let mut manager = WindowManager::new(&mut session.state);
        manager.set_scroll(&mut session.state, true);
        manager.set_kept_workspaces(2);
        manager.reconcile_dynamic_workspaces(
            false,
            Duration::ZERO,
            (1280, 800),
            tuna_shell_control::motion::MotionPolicy::default(),
        );
        assert_eq!(manager.model.workspaces(), &[0, 1, 2]);
        manager.set_open_on_workspace(
            [("XMail".to_owned(), "Mail".to_owned())].into(),
            ["", "Mail"].map(String::from).to_vec(),
        );
        Self { session, manager }
    }

    fn set_class(&self, window: u32, class: &str) {
        let x = &self.session.x;
        x.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            format!("{class}\0{class}\0").as_bytes(),
        )
        .unwrap();
        x.flush().unwrap();
    }

    /// Map a window with this `WM_CLASS`, or none, and an own process id,
    /// the same for all; returns its X11 and model ids.
    fn map(&mut self, class: Option<&str>) -> (u32, u64) {
        let pid = self.atom("_NET_WM_PID");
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
        x.change_property32(PropMode::REPLACE, window, pid, AtomEnum::CARDINAL, &[4242])
            .unwrap();
        if let Some(class) = class {
            self.set_class(window, class);
        }
        let x = &self.session.x;
        x.map_window(window).unwrap();
        x.flush().unwrap();
        self.until("the managed X11 window", |manager| {
            manager.x11.contains(window)
        });
        (window, self.manager.x11.id_of(window).unwrap())
    }

    fn atom(&self, name: &str) -> u32 {
        let cookie = self.session.x.intern_atom(false, name.as_bytes()).unwrap();
        cookie.reply().unwrap().atom
    }

    fn until(&mut self, what: &str, done: impl Fn(&WindowManager) -> bool) {
        let manager = &mut self.manager;
        self.session.until(what, |session| {
            manager.reconcile(&mut session.state);
            done(manager)
        });
    }

    /// `window`'s client asks to be activated (EWMH `_NET_ACTIVE_WINDOW`
    /// from an application).
    fn request_activation(&self, window: u32) {
        let active = self.atom("_NET_ACTIVE_WINDOW");
        let x = &self.session.x;
        x.send_event(
            false,
            self.session.root,
            EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
            ClientMessageEvent::new(32, window, active, [1, 0, 0, 0, 0]),
        )
        .unwrap();
        x.flush().unwrap();
    }

    fn workspace(&self, id: u64) -> u32 {
        self.manager.model.window(id).unwrap().workspace
    }
}

/// An X11 window is matched by its `WM_CLASS`, at map time or when the
/// class arrives later, once; its launch activation demands attention and a
/// later one takes focus.
#[test]
fn open_on_workspace_places_x11_windows_by_class() {
    let mut desktop = Desktop::start();
    let (_, other) = desktop.map(Some("XTerm"));
    assert_eq!(desktop.workspace(other), 0);
    assert_eq!(desktop.manager.model.focused(), Some(other));

    // The class is there when the window maps.
    let (window, mail) = desktop.map(Some("XMail"));
    assert_eq!(desktop.workspace(mail), 1);
    assert_eq!(desktop.manager.model.focused(), Some(other));

    // The focused window is of the same process, so this would activate.
    desktop.request_activation(window);
    desktop.until("the launch activation", |manager| {
        manager.demands_attention(mail)
    });
    assert_eq!(desktop.manager.model.active_workspace(), 0);
    assert_eq!(desktop.manager.model.focused(), Some(other));

    // The class comes after the window mapped, focused.
    let (late_window, late) = desktop.map(None);
    assert_eq!(desktop.workspace(late), 0);
    assert_eq!(desktop.manager.model.focused(), Some(late));
    desktop.set_class(late_window, "XMail");
    desktop.until("the late class", |manager| {
        manager
            .model
            .window(late)
            .is_some_and(|w| w.app_id.is_some())
    });
    assert_eq!(desktop.workspace(late), 1);
    assert_eq!(desktop.manager.model.focused(), Some(other));

    // Placed once: a later class change leaves the user's move alone.
    let state = &mut desktop.session.state;
    assert!(desktop.manager.move_to_workspace(state, late, 0));
    for class in ["XOther", "XMail"] {
        desktop.set_class(late_window, class);
        desktop.until("the class change", |manager| {
            manager.model.window(late).unwrap().app_id.as_deref() == Some(class)
        });
        assert_eq!(desktop.workspace(late), 0, "{class}");
    }

    // Once the launch is over, an activation is the user's.
    let past = Instant::now() - 2 * LAUNCH_ACTIVATION_GRACE;
    desktop.manager.set_open_rule(mail, OpenRule::Sent(past));
    desktop.request_activation(window);
    desktop.until("the later activation", |manager| {
        manager.model.focused() == Some(mail)
    });
    assert_eq!(desktop.manager.model.active_workspace(), 1);
}
