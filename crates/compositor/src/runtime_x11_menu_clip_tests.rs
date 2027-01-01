//! ADR 0019 slice 2: the override-redirect menu of an X11 strip window is
//! drawn and takes the pointer only on the strip's output. A real Xwayland,
//! with the X11 client's managed window and menu.

use std::time::{Duration, Instant};

use smithay::{
    backend::{
        input::{TabletToolCapabilities, TabletToolDescriptor, TabletToolType},
        renderer::element::Element,
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    wayland::tablet_manager::TabletDescriptor,
};
use x11rb::{
    connection::Connection,
    protocol::{
        xproto::{
            AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _,
            CreateWindowAux, EventMask, GrabMode, GrabStatus, PropMode, WindowClass,
        },
        Event,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    COPY_DEPTH_FROM_PARENT,
};

use super::*;
use crate::{
    tablet::TabletEvent,
    windows::{Scroll, ScrollSource},
    xwayland_grab::xwayland_tests::{Session, LIMIT},
};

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

/// The two outputs side by side, the second advertised to Xwayland as the
/// session's own is: the X screen covers both.
fn two_outputs(
    session: &mut Session,
    manager: &mut WindowManager,
    x: &RustConnection,
    height: i32,
) {
    let output = Output::new(
        "secondary".to_owned(),
        PhysicalProperties {
            size: (340, 190).into(),
            subpixel: Subpixel::Unknown,
            make: "Tuna Desktop".to_owned(),
            model: "Test".to_owned(),
        },
    );
    let mode = Mode {
        size: (800, height).into(),
        refresh: 60_000,
    };
    output.change_current_state(Some(mode), None, None, Some((800, 0).into()));
    output.set_preferred(mode);
    output.create_global::<State>(&session.state.dh);
    session.state.add_output("tuna-0", None, 800, 600);
    session
        .state
        .add_output("secondary", Some(output), 800, height);
    session.state.set_output_location("secondary", (800, 0));
    let root = x.setup().roots[0].root;
    until(session, manager, "an X screen of both", |_, _| {
        x.get_geometry(root).unwrap().reply().unwrap().width == 1600
    });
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
    let (x, _) = RustConnection::connect(Some(&session.display_name)).unwrap();
    two_outputs(&mut session, &mut manager, &x, 600);
    manager.set_scroll(&mut session.state, true);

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

/// What lies under the menu's cut-off part, on the secondary.
#[derive(Clone, Copy, PartialEq)]
enum Beneath {
    /// The bare desktop.
    Desktop,
    /// An override-redirect window that is not clipped.
    Tooltip,
    /// A window of the secondary's strip.
    Window,
}

/// A strip window on the primary with a popup menu 150 px past its edge,
/// the client selecting button events on both and on what is beneath.
struct Menu {
    session: Session,
    manager: WindowManager,
    x: RustConnection,
    menu: u32,
    /// The managed windows: the menu's owner, then the secondary's.
    columns: Vec<u32>,
    /// The secondary output's height.
    height: i32,
}

/// Where the menu is on the X screen.
const MENU: (i16, i16, i16, i16) = (750, 100, 200, 100);
/// A point of the menu on the primary, and one of the part cut off.
const SHOWN: (f64, f64) = (770.0, 150.0);
const CUT: (f64, f64) = (850.0, 150.0);

impl Menu {
    fn open(beneath: Beneath, submenu: bool) -> Self {
        Self::open_on(beneath, submenu, 600)
    }

    /// As [`Self::open`], the secondary output `height` px high.
    fn open_on(beneath: Beneath, submenu: bool, height: i32) -> Self {
        let mut session = Session::start();
        let mut manager = WindowManager::new(&mut session.state);
        manager.set_touch_capability(&mut session.state, true);
        let (x, _) = RustConnection::connect(Some(&session.display_name)).unwrap();
        two_outputs(&mut session, &mut manager, &x, height);
        manager.set_scroll(&mut session.state, true);
        let listen = |window| {
            let mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE;
            let mask = ChangeWindowAttributesAux::new().event_mask(mask);
            x.change_window_attributes(window, &mask).unwrap();
        };
        let column = |session: &mut Session, manager: &mut WindowManager| {
            let window = create(&x, false, (0, 0));
            listen(window);
            let before = manager.model().focused();
            map(&x, window);
            until(session, manager, "a column", |_, manager| {
                manager.model().focused() != before
            });
            window
        };
        let editor = column(&mut session, &mut manager);
        let mut columns = vec![editor];
        if beneath == Beneath::Window {
            // A press on the secondary's desktop opens the next one there.
            manager.pointer_motion(&mut session.state, (1200.0, 300.0).into(), 1);
            manager.pointer_button(&mut session.state, 0x110, true, 1);
            manager.pointer_button(&mut session.state, 0x110, false, 1);
            columns.push(column(&mut session, &mut manager));
            // A strip's only column is centred now, so the window above
            // sits in the middle of the secondary and the menu's cut-off
            // part falls on the bare desktop instead of on a window. A
            // second column keeps the first at the strip's start, where
            // these tests need a window under the cut-off part.
            column(&mut session, &mut manager);
        }
        let shown = |manager: &WindowManager, at: i32| {
            manager
                .x11_unmanaged_entries()
                .iter()
                .any(|(surface, rect)| {
                    rect.loc.x == at && crate::windows::buffer_size(surface).is_some()
                })
        };
        let popup = |session: &mut Session,
                     manager: &mut WindowManager,
                     at: (i16, i16),
                     kind: &str,
                     parent: u32| {
            let window = create(&x, true, at);
            listen(window);
            let kind = x.intern_atom(false, kind.as_bytes()).unwrap();
            let kind = kind.reply().unwrap().atom;
            set(&x, window, "_NET_WM_WINDOW_TYPE", AtomEnum::ATOM, kind);
            set(&x, window, "WM_TRANSIENT_FOR", AtomEnum::WINDOW, parent);
            map(&x, window);
            until(session, manager, "a popup", |_, manager| {
                shown(manager, at.0.into())
            });
            window
        };
        if beneath == Beneath::Tooltip {
            popup(
                &mut session,
                &mut manager,
                (800, 100),
                "_NET_WM_WINDOW_TYPE_TOOLTIP",
                editor,
            );
        }
        let kind = "_NET_WM_WINDOW_TYPE_POPUP_MENU";
        let menu = popup(&mut session, &mut manager, (MENU.0, MENU.1), kind, editor);
        if submenu {
            popup(&mut session, &mut manager, (10, 300), kind, menu);
        }
        Self {
            session,
            manager,
            x,
            menu,
            columns,
            height,
        }
    }

    /// `XGrabPointer` on the menu, as an open menu holds it.
    fn grab(&mut self) {
        let mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE;
        let reply = self
            .x
            .grab_pointer(
                true,
                self.menu,
                mask,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                x11rb::NONE,
                x11rb::NONE,
                x11rb::CURRENT_TIME,
            )
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!(reply.status, GrabStatus::SUCCESS);
    }

    /// The runtime's loop for a while: X and Wayland events, then the
    /// repick under a still pointer.
    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            self.session.pump();
            self.manager.reconcile(&mut self.session.state);
            self.manager.repick_pointer_window(&mut self.session.state);
        }
    }

    fn unmap_menu(&mut self) {
        self.x.unmap_window(self.menu).unwrap();
        self.x.flush().unwrap();
        self.settle();
    }

    fn map_menu(&mut self) {
        map(&self.x, self.menu);
        self.settle();
    }

    /// Where the X server has the pointer.
    fn position(&mut self) -> (i16, i16) {
        self.settle();
        let root = self.x.setup().roots[0].root;
        let reply = self.x.query_pointer(root).unwrap().reply().unwrap();
        (reply.root_x, reply.root_y)
    }

    fn wheel(&mut self) {
        self.manager.pointer_axis(
            &mut self.session.state,
            Scroll {
                horizontal: 0.0,
                vertical: 120.0,
                source: ScrollSource::Wheel,
                stop: Default::default(),
                inverted: false,
                time: 6,
            },
        );
    }

    /// Make the managed window `column` fullscreen.
    fn fullscreen(&mut self, column: usize) {
        let window = self.columns[column];
        let atom = |name: &str| {
            let cookie = self.x.intern_atom(false, name.as_bytes()).unwrap();
            cookie.reply().unwrap().atom
        };
        let event = ClientMessageEvent::new(
            32,
            window,
            atom("_NET_WM_STATE"),
            [1, atom("_NET_WM_STATE_FULLSCREEN"), 0, 1, 0],
        );
        let root = self.x.setup().roots[0].root;
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.x.send_event(false, root, mask, event).unwrap();
        self.x.flush().unwrap();
        self.settle();
        let size = self.x.get_geometry(window).unwrap().reply().unwrap();
        let height = if column == 0 { 600 } else { self.height };
        assert_eq!(
            (size.width, size.height),
            (800, height as u16),
            "fullscreen"
        );
    }

    fn pen(&mut self) -> Pen {
        let pen = Pen::new();
        self.tablet(TabletEvent::TabletAdded(pen.tablet.clone()));
        pen
    }

    /// Send a tablet event and collect the buttons heard of it. Xwayland
    /// binds the tablet and the tool as they are announced.
    fn tablet(&mut self, event: TabletEvent) -> Vec<(bool, bool)> {
        self.manager
            .tablet_input(&mut self.session.state, event, None);
        self.heard()
    }

    fn motion(&mut self, at: (f64, f64)) {
        self.manager
            .pointer_motion(&mut self.session.state, at.into(), 2);
    }

    fn button(&mut self, pressed: bool) {
        self.manager
            .pointer_button(&mut self.session.state, 0x110, pressed, 3);
    }

    fn input(&mut self, input: ManagerInput) {
        self.manager.on_input(&mut self.session.state, input);
    }

    /// The button events the client got: whether a press, and whether its
    /// position is inside the menu.
    fn heard(&mut self) -> Vec<(bool, bool)> {
        self.settle();
        let inside = |x: i16, y: i16| {
            (MENU.0..MENU.0 + MENU.2).contains(&x) && (MENU.1..MENU.1 + MENU.3).contains(&y)
        };
        std::iter::from_fn(|| self.x.poll_for_event().unwrap())
            .filter_map(|event| match event {
                Event::ButtonPress(b) => Some((true, inside(b.root_x, b.root_y))),
                Event::ButtonRelease(b) => Some((false, inside(b.root_x, b.root_y))),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_grabbed_menu_gets_a_press_on_its_cut_off_part_as_one_outside() {
    // Under a submenu too: the press is on the parent's hidden part.
    for submenu in [false, true] {
        let mut menu = Menu::open(Beneath::Desktop, submenu);
        menu.grab();
        menu.motion(CUT);
        menu.button(true);
        menu.button(false);
        // Both arrive, so the menu closes, neither inside it.
        assert_eq!(menu.heard(), [(true, false), (false, false)]);
        // The shown part is the menu's still.
        menu.motion(SHOWN);
        menu.button(true);
        menu.button(false);
        assert_eq!(menu.heard(), [(true, true), (false, true)]);
    }
}

#[test]
fn a_drag_released_on_a_menus_cut_off_part_does_not_release_inside_it() {
    let mut menu = Menu::open(Beneath::Desktop, false);
    menu.grab();
    menu.motion(SHOWN);
    menu.button(true);
    menu.motion(CUT);
    menu.button(false);
    assert_eq!(menu.heard(), [(true, true), (false, false)]);
}

#[test]
fn a_press_on_an_x11_window_under_a_menus_cut_off_part_does_not_reach_the_menu() {
    for beneath in [Beneath::Tooltip, Beneath::Window] {
        let mut menu = Menu::open(beneath, false);
        menu.motion(CUT);
        menu.button(true);
        menu.button(false);
        let heard = menu.heard();
        assert!(heard.iter().all(|(_, inside)| !inside), "{heard:?}");
    }
}

#[test]
fn a_touch_on_an_x11_window_under_a_menus_cut_off_part_does_not_reach_the_menu() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.grab();
    menu.input(ManagerInput::TouchDown {
        slot: 1,
        pos: CUT.into(),
        time: 4,
    });
    menu.input(ManagerInput::TouchFrame { time: 4 });
    menu.input(ManagerInput::TouchUp { slot: 1, time: 5 });
    menu.input(ManagerInput::TouchFrame { time: 5 });
    // It arrives, outside the menu.
    assert_eq!(menu.heard(), [(true, false), (false, false)]);
}

/// A pen over a tablet.
struct Pen {
    tablet: TabletDescriptor,
    tool: TabletToolDescriptor,
}

impl Pen {
    fn new() -> Self {
        Self {
            tablet: TabletDescriptor {
                name: "pen".to_owned(),
                usb_id: None,
                syspath: None,
            },
            tool: TabletToolDescriptor {
                tool_type: TabletToolType::Pen,
                hardware_serial: 1,
                hardware_id_wacom: 0,
                capabilities: TabletToolCapabilities::empty(),
            },
        }
    }

    fn proximity(&self, at: (f64, f64)) -> TabletEvent {
        TabletEvent::ProximityIn {
            tablet: self.tablet.clone(),
            tool: self.tool.clone(),
            pos: at.into(),
            axes: Default::default(),
            time: 4,
        }
    }

    fn tip(&self, down: bool, at: (f64, f64)) -> TabletEvent {
        TabletEvent::Tip {
            tablet: self.tablet.clone(),
            tool: self.tool.clone(),
            down,
            pos: at.into(),
            time: 5,
        }
    }
}

#[test]
fn a_pen_on_an_x11_window_under_a_menus_cut_off_part_does_not_reach_the_menu() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.grab();
    let pen = menu.pen();
    let mut heard = menu.tablet(pen.proximity(CUT));
    for down in [true, false] {
        heard.extend(menu.tablet(pen.tip(down, CUT)));
    }
    // It arrives, outside the menu.
    assert_eq!(heard, [(true, false), (false, false)]);
}

#[test]
fn a_wheel_turn_after_a_menu_opens_under_a_still_pointer_does_not_reach_it() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.unmap_menu();
    menu.motion(CUT);
    menu.map_menu();
    menu.wheel();
    let heard = menu.heard();
    assert!(heard.iter().all(|(_, inside)| !inside), "{heard:?}");
}

#[test]
fn a_menu_closing_under_a_still_pointer_gives_x11_the_real_position_again() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.motion(CUT);
    assert_ne!(menu.position(), (850, 150));
    menu.unmap_menu();
    assert_eq!(menu.position(), (850, 150));
}

#[test]
fn a_button_held_while_a_menu_opens_under_it_is_not_released_inside_it() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.unmap_menu();
    menu.motion(CUT);
    menu.button(true);
    assert_eq!(menu.heard(), [(true, true)], "on the window there");
    menu.map_menu();
    menu.button(false);
    assert_eq!(menu.heard(), [(false, false)]);
}

#[test]
fn a_finger_held_while_a_menu_opens_under_it_is_not_released_inside_it() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.unmap_menu();
    menu.input(ManagerInput::TouchDown {
        slot: 1,
        pos: CUT.into(),
        time: 4,
    });
    menu.input(ManagerInput::TouchFrame { time: 4 });
    // Where the menu will be, though no menu is there yet.
    assert_eq!(menu.heard(), [(true, true)], "on the window there");
    menu.map_menu();
    menu.input(ManagerInput::TouchUp { slot: 1, time: 5 });
    menu.input(ManagerInput::TouchFrame { time: 5 });
    assert_eq!(menu.heard(), [(false, false)]);
}

#[test]
fn a_pen_held_still_while_a_menu_opens_under_it_does_not_tip_inside_it() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.unmap_menu();
    let pen = menu.pen();
    menu.tablet(pen.proximity(CUT));
    menu.map_menu();
    menu.grab();
    let mut heard = menu.tablet(pen.tip(true, CUT));
    heard.extend(menu.tablet(pen.tip(false, CUT)));
    assert_eq!(heard, [(true, false), (false, false)]);
}

#[test]
fn a_pen_held_still_while_a_menu_opens_with_x11_windows_everywhere_does_not_tip_into_x11() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.unmap_menu();
    menu.fullscreen(1);
    menu.fullscreen(0);
    let pen = menu.pen();
    menu.tablet(pen.proximity(CUT));
    menu.map_menu();
    menu.grab();
    let mut heard = menu.tablet(pen.tip(true, CUT));
    heard.extend(menu.tablet(pen.tip(false, CUT)));
    assert_eq!(heard, []);
}

#[test]
fn a_press_on_a_menus_cut_off_part_reaches_no_window_under_a_fullscreen_owner() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.fullscreen(0);
    menu.motion(CUT);
    menu.button(true);
    menu.button(false);
    assert_eq!(menu.heard(), []);
}

#[test]
fn a_press_on_a_menus_cut_off_part_reaches_no_window_with_x11_windows_everywhere() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.fullscreen(1);
    menu.fullscreen(0);
    menu.motion(CUT);
    menu.button(true);
    menu.button(false);
    assert_eq!(menu.heard(), []);
}

#[test]
fn a_pen_tip_at_a_new_position_without_motion_is_told_to_xwayland_there() {
    let mut menu = Menu::open(Beneath::Window, false);
    let pen = menu.pen();
    menu.tablet(pen.proximity(SHOWN));
    menu.grab();
    let mut heard = menu.tablet(pen.tip(true, CUT));
    heard.extend(menu.tablet(pen.tip(false, CUT)));
    assert_eq!(heard, [(true, false), (false, false)]);
}

#[test]
fn a_pen_held_still_while_a_menu_opens_over_a_window_tips_into_the_menu() {
    let mut menu = Menu::open(Beneath::Window, false);
    menu.unmap_menu();
    let pen = menu.pen();
    menu.tablet(pen.proximity(SHOWN));
    menu.map_menu();
    menu.grab();
    let mut heard = menu.tablet(pen.tip(true, SHOWN));
    heard.extend(menu.tablet(pen.tip(false, SHOWN)));
    assert_eq!(heard, [(true, true), (false, true)]);
}

#[test]
fn a_press_on_a_menus_cut_off_part_reaches_no_window_under_a_fullscreen_owner_on_a_shorter_output()
{
    let mut menu = Menu::open_on(Beneath::Window, false, 900);
    menu.fullscreen(0);
    menu.motion(CUT);
    menu.button(true);
    menu.button(false);
    assert_eq!(menu.heard(), []);
}

#[test]
fn a_press_on_a_menus_cut_off_part_reaches_no_window_with_x11_windows_on_outputs_of_unequal_height()
{
    let mut menu = Menu::open_on(Beneath::Window, false, 900);
    menu.fullscreen(1);
    menu.fullscreen(0);
    menu.motion(CUT);
    menu.button(true);
    menu.button(false);
    assert_eq!(menu.heard(), []);
}
