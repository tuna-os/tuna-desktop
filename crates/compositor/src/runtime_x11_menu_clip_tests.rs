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

#[test]
fn an_x11_strip_windows_menu_stays_off_the_neighbouring_output() {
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
    map(&x, editor);
    until(&mut session, &mut manager, "the column", |_, manager| {
        manager.model().focused().is_some()
    });
    // A menu of the editor's reaching 150 px past the primary's edge.
    let menu = create(&x, true, (750, 100));
    x.change_property32(
        PropMode::REPLACE,
        menu,
        AtomEnum::WM_TRANSIENT_FOR,
        AtomEnum::WINDOW,
        &[editor],
    )
    .unwrap();
    map(&x, menu);
    until(&mut session, &mut manager, "the menu", |_, manager| {
        manager
            .x11_unmanaged_entries()
            .first()
            .is_some_and(|(surface, _)| {
                crate::windows::buffer_size(surface) == Some((200, 100).into())
            })
    });
    let surface = manager.x11_unmanaged_entries()[0].0.clone();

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
        .collect();
    assert_eq!(drawn, [Rectangle::new((750, 100).into(), (50, 100).into())]);

    let pointer = session.state.seat.get_pointer().unwrap();
    manager.pointer_motion(&mut session.state, (770.0, 150.0).into(), 1);
    assert_eq!(pointer.current_focus().as_ref(), Some(&surface));
    let later = Duration::from_millis(2).as_millis() as u32;
    manager.pointer_motion(&mut session.state, (850.0, 150.0).into(), later);
    assert_ne!(pointer.current_focus().as_ref(), Some(&surface));
}
