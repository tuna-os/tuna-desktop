//! ADR 0019 slice 2: the override-redirect menu of an X11 strip window is
//! drawn and takes the pointer only on the strip's output. A real Xwayland,
//! with the X11 client's managed window and menu.

use std::time::{Duration, Instant};

use smithay::backend::renderer::element::Element;
use x11rb::{
    connection::Connection,
    protocol::xproto::{AtomEnum, ConnectionExt as _, CreateWindowAux, PropMode, WindowClass},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    COPY_DEPTH_FROM_PARENT,
};

use super::*;
use crate::xwayland_grab::xwayland_tests::{Session, LIMIT};

fn create(x: &RustConnection, override_redirect: bool, at: (i16, i16)) -> u32 {
    let window = x.generate_id().unwrap();
    let screen = &x.setup().roots[0];
    x.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        screen.root,
        at.0,
        at.1,
        200,
        100,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(screen.white_pixel)
            .override_redirect(u32::from(override_redirect)),
    )
    .unwrap();
    window
}

fn map(x: &RustConnection, window: u32) {
    x.map_window(window).unwrap();
    x.flush().unwrap();
}

fn until(
    session: &mut Session,
    manager: &mut WindowManager,
    what: &str,
    mut done: impl FnMut(&mut Session, &mut WindowManager) -> bool,
) {
    let deadline = Instant::now() + LIMIT;
    while !done(session, manager) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        session.pump();
        manager.reconcile(&mut session.state);
    }
}

/// How an override-redirect window of the strip window's client is tied to
/// it.
#[derive(Clone, Copy, PartialEq)]
enum Tie {
    /// `WM_TRANSIENT_FOR` the window.
    Transient,
    /// `WM_TRANSIENT_FOR` another menu that is transient for the window.
    Submenu,
    /// Only `_NET_WM_PID`.
    Pid,
}

fn set(x: &RustConnection, window: u32, property: &str, kind: AtomEnum, value: u32) {
    let property = x.intern_atom(false, property.as_bytes()).unwrap();
    let property = property.reply().unwrap().atom;
    x.change_property32(PropMode::REPLACE, window, property, kind, &[value])
        .unwrap();
}

/// An override-redirect window of `kind` reaching 150 px past the edge of
/// the primary, where its client's strip column is, must be drawn and take
/// the pointer on the secondary only if `cut` is false.
fn check_override_redirect(kind: Option<&str>, tie: Tie, cut: bool) {
    use smithay::backend::egl::{native::EGLSurfacelessDisplay, EGLContext, EGLDisplay};
    let renderer = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }
        .and_then(|display| EGLContext::new(&display))
        .ok()
        .and_then(|context| unsafe { GlesRenderer::new(context) }.ok());
    let Some(mut renderer) = renderer else {
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let mut session = Session::start();
    let mut manager = WindowManager::new(&mut session.state);
    session.state.add_output("tuna-0", None, 800, 600);
    session.state.add_output("secondary", None, 800, 600);
    session.state.set_output_location("secondary", (800, 0));
    manager.set_scroll(&mut session.state, true);
    let (x, _) = RustConnection::connect(Some(&session.display_name)).unwrap();

    let editor = create(&x, false, (0, 0));
    set(&x, editor, "_NET_WM_PID", AtomEnum::CARDINAL, 4242);
    map(&x, editor);
    until(&mut session, &mut manager, "the column", |_, manager| {
        manager.model().focused().is_some()
    });
    let column = manager.model().focused();

    let window = create(&x, true, (750, 100));
    set(&x, window, "_NET_WM_PID", AtomEnum::CARDINAL, 4242);
    if let Some(kind) = kind {
        let kind = x.intern_atom(false, kind.as_bytes()).unwrap();
        let kind = kind.reply().unwrap().atom;
        set(&x, window, "_NET_WM_WINDOW_TYPE", AtomEnum::ATOM, kind);
    }
    let parent = match tie {
        Tie::Transient => Some(editor),
        Tie::Submenu => {
            // Off to the left, out of the way.
            let menu = create(&x, true, (10, 300));
            set(&x, menu, "WM_TRANSIENT_FOR", AtomEnum::WINDOW, editor);
            map(&x, menu);
            Some(menu)
        }
        Tie::Pid => None,
    };
    if let Some(parent) = parent {
        set(&x, window, "WM_TRANSIENT_FOR", AtomEnum::WINDOW, parent);
    }
    map(&x, window);
    let top = |manager: &WindowManager| {
        manager
            .x11_unmanaged_entries()
            .into_iter()
            .find(|(_, rect)| rect.loc.x == 750)
            .filter(|(surface, _)| crate::windows::buffer_size(surface) == Some((200, 100).into()))
    };
    until(&mut session, &mut manager, "the window", |_, manager| {
        top(manager).is_some()
    });
    let surface = top(&manager).unwrap().0;
    assert!(
        manager
            .x11_unmanaged_state()
            .iter()
            .all(|entry| entry.2 == column),
        "the column owns it"
    );

    let scene = scene_elements(
        &mut renderer,
        &manager,
        &mut Default::default(),
        &Default::default(),
        &session.state,
        View {
            offset: (0, 0),
            scale: 1.0,
        },
        true,
        None,
        None,
        None,
        Ghosts::Omitted,
        &HashSet::new(),
    );
    let drawn: Vec<_> = scene
        .elements
        .iter()
        .zip(&scene.owners)
        .filter(|(_, owner)| owner.is_none())
        .map(|(element, _)| element.geometry(1.0.into()))
        .filter(|rect| rect.loc.x == 750)
        .collect();
    let width = if cut { 50 } else { 200 };
    assert_eq!(
        drawn,
        [Rectangle::new((750, 100).into(), (width, 100).into())]
    );

    let pointer = session.state.seat.get_pointer().unwrap();
    manager.pointer_motion(&mut session.state, (770.0, 150.0).into(), 1);
    assert_eq!(pointer.current_focus().as_ref(), Some(&surface));
    let later = Duration::from_millis(2).as_millis() as u32;
    manager.pointer_motion(&mut session.state, (850.0, 150.0).into(), later);
    assert_eq!(pointer.current_focus().as_ref() == Some(&surface), !cut);
}

#[test]
fn an_x11_strip_windows_menu_stays_off_the_neighbouring_output() {
    for kind in [
        "_NET_WM_WINDOW_TYPE_POPUP_MENU",
        "_NET_WM_WINDOW_TYPE_DROPDOWN_MENU",
        "_NET_WM_WINDOW_TYPE_MENU",
        "_NET_WM_WINDOW_TYPE_COMBO",
    ] {
        check_override_redirect(Some(kind), Tie::Transient, true);
    }
    check_override_redirect(Some("_NET_WM_WINDOW_TYPE_POPUP_MENU"), Tie::Submenu, true);
}

#[test]
fn an_x11_strip_windows_drag_icon_notification_and_tooltip_are_not_clipped() {
    for kind in [
        Some("_NET_WM_WINDOW_TYPE_DND"),
        Some("_NET_WM_WINDOW_TYPE_NOTIFICATION"),
        Some("_NET_WM_WINDOW_TYPE_TOOLTIP"),
        None,
    ] {
        check_override_redirect(kind, Tie::Transient, false);
    }
}

#[test]
fn an_x11_menu_owned_only_by_process_is_not_clipped_to_a_strip() {
    check_override_redirect(Some("_NET_WM_WINDOW_TYPE_POPUP_MENU"), Tie::Pid, false);
}
