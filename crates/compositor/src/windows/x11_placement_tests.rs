//! Placement of X11 windows on a second output (#2641), on a real Xwayland
//! with Smithay's X11 window manager and the window manager of this crate.

use x11rb::{
    connection::Connection,
    protocol::xproto::{ConnectionExt as _, CreateWindowAux, WindowClass},
    COPY_DEPTH_FROM_PARENT,
};

use super::*;
use crate::xwayland_grab::xwayland_tests::Session;

/// An X11 window mapped while the pointer is on the second output opens
/// inside that output, and stays there when it is large enough to open
/// maximized. The layout is V-PICKER-OUTPUTS': 1280x800 beside 1536x864.
/// Its caller asks for 1100x700, which GTK doubles to 2200x1400 under the
/// `UiScalingFactor` 2 of a 125% output.
#[test]
fn x11_windows_open_on_the_second_output_under_the_pointer() {
    let second: Rectangle<i32, Logical> = Rectangle::new((1280, 0).into(), (1536, 864).into());
    let work: Rectangle<i32, Logical> = Rectangle::new((1280, 32).into(), (1536, 832).into());
    let mut session = Session::start();
    let mut manager = WindowManager::new(&mut session.state);
    session.state.add_output("Virtual-1", None, 1280, 800);
    session.state.add_output("Virtual-2", None, 1536, 864);
    manager.pointer_motion(&mut session.state, (2048.0, 432.0).into(), 0);
    for (size, layout) in [
        ((1100, 700), WindowLayout::Floating),
        ((2200, 1400), WindowLayout::Maximized),
    ] {
        let x = &session.x;
        let window = x.generate_id().unwrap();
        x.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            session.root,
            0,
            0,
            size.0,
            size.1,
            0,
            WindowClass::INPUT_OUTPUT,
            x.setup().roots[0].root_visual,
            &CreateWindowAux::new(),
        )
        .unwrap();
        x.map_window(window).unwrap();
        x.flush().unwrap();
        session.until("the managed X11 window", |session| {
            manager.reconcile(&mut session.state);
            manager.x11.contains(window)
        });
        let id = manager.x11.id_of(window).unwrap();
        assert_eq!(manager.window_layout(id), Some(layout), "{size:?}");
        let geometry = manager.geometry(id).unwrap();
        if layout == WindowLayout::Maximized {
            assert_eq!(geometry, work, "{size:?}");
        } else {
            assert_eq!(
                (geometry.size.w, geometry.size.h),
                (i32::from(size.0), i32::from(size.1))
            );
            assert!(second.contains_rect(geometry), "{size:?}: {geometry:?}");
        }
    }
}
