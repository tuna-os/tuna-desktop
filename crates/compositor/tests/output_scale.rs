//! Mixed-DPI (#59): a window gets the scale of the output it overlaps
//! most, as niri sends it.

use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::utils::Rectangle;
use tuna_compositor::TestCompositor;

fn output(name: &str, scale: f64) -> Output {
    let out = Output::new(
        name.to_owned(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "test".into(),
            model: name.into(),
        },
    );
    out.change_current_state(
        Some(Mode {
            size: (1920, 1080).into(),
            refresh: 60_000,
        }),
        None,
        Some(Scale::Fractional(scale)),
        None,
    );
    out
}

#[test]
fn windows_take_the_scale_of_the_output_they_overlap_most() {
    let mut comp = TestCompositor::new();
    // A 150 percent laptop on the left, a 100 percent monitor to its right.
    comp.state
        .add_output("eDP-1", Some(output("eDP-1", 1.5)), 1280, 720);
    comp.state
        .add_output("HDMI-A-1", Some(output("HDMI-A-1", 1.0)), 1920, 1080);
    let on_laptop = Rectangle::new((100, 100).into(), (400, 300).into());
    let mostly_monitor = Rectangle::new((1200, 100).into(), (600, 300).into());
    let nowhere = Rectangle::new((-5000, -5000).into(), (10, 10).into());
    assert_eq!(comp.state.scale_for(on_laptop).fractional_scale(), 1.5);
    assert_eq!(comp.state.scale_for(mostly_monitor).fractional_scale(), 1.0);
    assert_eq!(
        comp.state.scale_for(nowhere).fractional_scale(),
        1.5,
        "off-screen falls back to the primary"
    );

    // monitors.xml can stack them vertically instead.
    comp.state.set_output_location("HDMI-A-1", (0, 720));
    let below = Rectangle::new((100, 800).into(), (400, 300).into());
    assert_eq!(comp.state.scale_for(below).fractional_scale(), 1.0);
}

#[test]
fn new_windows_start_at_the_scale_of_the_output_under_the_pointer() {
    use tuna_compositor::windows::WindowManager;
    let mut comp = TestCompositor::new();
    comp.state
        .add_output("eDP-1", Some(output("eDP-1", 1.5)), 1280, 720);
    comp.state
        .add_output("HDMI-A-1", Some(output("HDMI-A-1", 1.0)), 1920, 1080);
    let mut manager = WindowManager::new(&mut comp.state);
    manager.pointer_motion(&mut comp.state, (1400.0, 100.0).into(), 0);
    assert_eq!(comp.state.initial_window_scale(), 1.0);
    manager.pointer_motion(&mut comp.state, (100.0, 100.0).into(), 1);
    assert_eq!(comp.state.initial_window_scale(), 1.5);
    // Vertical monitor arrangements use the same logical coordinates.
    comp.state.set_output_location("HDMI-A-1", (0, 720));
    manager.pointer_motion(&mut comp.state, (100.0, 800.0).into(), 2);
    assert_eq!(comp.state.initial_window_scale(), 1.0);
    manager.pointer_motion(&mut comp.state, (-100.0, -100.0).into(), 3);
    assert_eq!(comp.state.initial_window_scale(), 1.5);
}

mod first_event {
    use super::*;
    use std::os::unix::net::UnixStream;
    use wayland_client::{
        protocol::{
            wl_compositor::WlCompositor, wl_registry, wl_registry::WlRegistry,
            wl_surface::WlSurface,
        },
        Connection, Dispatch, QueueHandle,
    };
    use wayland_protocols::wp::fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    };

    #[derive(Default)]
    struct Client {
        compositor: Option<WlCompositor>,
        manager: Option<WpFractionalScaleManagerV1>,
        scales: Vec<u32>,
    }

    impl Dispatch<WlRegistry, ()> for Client {
        fn event(
            state: &mut Self,
            registry: &WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                match interface.as_str() {
                    "wl_compositor" => {
                        state.compositor = Some(registry.bind(name, version, qh, ()))
                    }
                    "wp_fractional_scale_manager_v1" => {
                        state.manager = Some(registry.bind(name, 1, qh, ()))
                    }
                    _ => {}
                }
            }
        }
    }
    impl Dispatch<WpFractionalScaleV1, ()> for Client {
        fn event(
            state: &mut Self,
            _: &WpFractionalScaleV1,
            event: wp_fractional_scale_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
                state.scales.push(scale);
            }
        }
    }
    wayland_client::delegate_noop!(Client: ignore WlCompositor);
    wayland_client::delegate_noop!(Client: ignore WlSurface);
    wayland_client::delegate_noop!(Client: ignore WpFractionalScaleManagerV1);

    #[test]
    fn first_fractional_scale_event_uses_the_target_output() {
        use tuna_compositor::windows::WindowManager;
        let mut comp = TestCompositor::new();
        comp.state
            .add_output("left", Some(output("left", 1.0)), 1280, 720);
        comp.state
            .add_output("right", Some(output("right", 1.75)), 1280, 720);
        let mut windows = WindowManager::new(&mut comp.state);
        windows.pointer_motion(&mut comp.state, (1500.0, 100.0).into(), 0);
        let (server, stream) = UnixStream::pair().unwrap();
        comp.add_client(server);
        let connection = Connection::from_socket(stream).unwrap();
        let mut queue = connection.new_event_queue();
        let qh = queue.handle();
        connection.display().get_registry(&qh, ());
        let mut client = Client::default();
        let mut pump = |client: &mut Client| {
            for _ in 0..10 {
                queue.flush().unwrap();
                comp.pump();
                if let Some(guard) = queue.prepare_read() {
                    let _ = guard.read();
                }
                queue.dispatch_pending(client).unwrap();
            }
        };
        pump(&mut client);
        let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        let _scale = client
            .manager
            .as_ref()
            .unwrap()
            .get_fractional_scale(&surface, &qh, ());
        pump(&mut client);
        assert_eq!(
            client.scales,
            vec![210],
            "first event is 175%, before any buffer or placement"
        );
    }
}

#[test]
fn hot_corner_regions_use_logical_pixels_at_fractional_output_scales() {
    use tuna_compositor::windows::{ManagerInput, TriggerAction as A, TriggerState};
    let mut comp = TestCompositor::new();
    comp.state
        .add_output("laptop", Some(output("laptop", 1.5)), 1280, 720);
    comp.state
        .add_output("external", Some(output("external", 2.0)), 960, 540);
    comp.state.set_output_location("external", (-960, 0));
    let mut triggers = TriggerState::default();
    for (x, expected) in [
        (-960.0, A::Open),
        (-952.5, A::Open),
        (-952.0, A::None),
        (-961.0, A::None),
    ] {
        let input = ManagerInput::Motion {
            pos: (x, 2.0).into(),
            time: 0,
        };
        assert_eq!(
            comp.state
                .overview_trigger_action(&mut triggers, &input, false, (x, 2.0).into()),
            expected
        );
    }
}

#[test]
fn rtl_hot_corner_width_remains_logical_at_fractional_scale() {
    use tuna_compositor::windows::{ManagerInput, TriggerAction as A, TriggerState};
    let mut comp = TestCompositor::new();
    comp.state
        .add_output("laptop", Some(output("laptop", 1.5)), 1280, 720);
    comp.state.set_output_location("laptop", (-1280, 0));
    let mut triggers = TriggerState::default();
    triggers.set_right_to_left(true);
    for (x, expected) in [
        (-8.0, A::Open),
        (-0.5, A::Open),
        (-8.5, A::None),
        (0.0, A::None),
    ] {
        assert_eq!(
            comp.state.overview_trigger_action(
                &mut triggers,
                &ManagerInput::Motion {
                    pos: (x, 2.0).into(),
                    time: 0
                },
                false,
                (x, 2.0).into()
            ),
            expected
        );
    }
}

#[test]
fn native_pressure_barrier_uses_live_logical_scale_geometry() {
    let mut comp = TestCompositor::new();
    comp.state
        .add_output("laptop", Some(output("laptop", 2.0)), 640, 400);
    comp.state.set_output_location("laptop", (-640, -200));
    let mut pressure = tuna_compositor::corner_pressure::CornerPressure::default();
    let layout = comp.state.hot_corner_outputs();
    let (position, triggered) = pressure.motion(
        (-638.0, -190.0).into(),
        (-100.0, 0.0).into(),
        0,
        &layout,
        false,
        true,
    );
    assert_eq!(position, (-640.0, -190.0).into());
    assert!(triggered.is_some());
    pressure.reset();
    let (position, triggered) = pressure.motion(
        (-638.0, -150.0).into(),
        (-100.0, 0.0).into(),
        1,
        &layout,
        false,
        true,
    );
    assert_eq!(
        position,
        (-738.0, -150.0).into(),
        "barrier height must not double at scale two"
    );
    assert!(triggered.is_none());
}

/// P-SY-03: 100/125/150/200 percent outputs side by side. A rectangle
/// takes the scale of the output it overlaps most, on both sides of every
/// boundary, and an unplugged output's neighbours keep their own scales
/// while it comes back at its own.
#[test]
fn four_scales_side_by_side_resolve_per_boundary_and_survive_hotplug() {
    let mut comp = TestCompositor::new();
    let scales = [("A", 1.0), ("B", 1.25), ("C", 1.5), ("D", 2.0)];
    for (name, scale) in scales {
        comp.state
            .add_output(name, Some(output(name, scale)), 1000, 600);
    }
    // add_output lays them out left to right: A 0, B 1000, C 2000, D 3000.
    for (i, (name, scale)) in scales.iter().enumerate() {
        let edge = i as i32 * 1000;
        let inside = Rectangle::new((edge + 100, 50).into(), (200, 200).into());
        assert_eq!(
            comp.state.scale_for(inside).fractional_scale(),
            *scale,
            "{name}"
        );
        if i > 0 {
            let (_, left) = scales[i - 1];
            // 60 px on the left output, 140 px on this one, and the reverse.
            let mostly_here = Rectangle::new((edge - 60, 50).into(), (200, 200).into());
            let mostly_left = Rectangle::new((edge - 140, 50).into(), (200, 200).into());
            assert_eq!(comp.state.scale_for(mostly_here).fractional_scale(), *scale);
            assert_eq!(comp.state.scale_for(mostly_left).fractional_scale(), left);
        }
    }

    // Unplug C: D keeps 200 percent at its own location, B keeps 125.
    assert!(comp.state.remove_output("C"));
    let on_d = Rectangle::new((3100, 50).into(), (200, 200).into());
    let on_b = Rectangle::new((1100, 50).into(), (200, 200).into());
    assert_eq!(comp.state.scale_for(on_d).fractional_scale(), 2.0);
    assert_eq!(comp.state.scale_for(on_b).fractional_scale(), 1.25);

    // Plug it back in: it returns at 150 percent.
    comp.state
        .add_output("C", Some(output("C", 1.5)), 1000, 600);
    comp.state.set_output_location("C", (2000, 0));
    let on_c = Rectangle::new((2100, 50).into(), (200, 200).into());
    assert_eq!(comp.state.scale_for(on_c).fractional_scale(), 1.5);
    assert_eq!(comp.state.scale_for(on_d).fractional_scale(), 2.0);
}

#[test]
fn mixed_dpi_boundary_drag_does_not_snap_to_primary() {
    use tuna_compositor::windows::{snap_target_for_outputs, Snap, TileSide};

    let mut comp = TestCompositor::new();
    comp.state
        .add_output("A", Some(output("A", 1.5)), 1280, 720);
    comp.state.add_output("B", Some(output("B", 2.0)), 960, 540);
    let slices = comp.state.output_slices();
    let primary_w = comp.state.primary_size().w;

    // Shared boundary between A and B and interior of B never snap.
    assert_eq!(
        snap_target_for_outputs((1279.0, 240.0).into(), &slices, primary_w),
        None
    );
    assert_eq!(
        snap_target_for_outputs((1280.0, 240.0).into(), &slices, primary_w),
        None
    );
    assert_eq!(
        snap_target_for_outputs((1352.0, 240.0).into(), &slices, primary_w),
        None
    );

    // Outer edges still snap on the output holding the pointer.
    assert_eq!(
        snap_target_for_outputs((1.0, 240.0).into(), &slices, primary_w),
        Some(Snap::Tile(TileSide::Left))
    );
    assert_eq!(
        snap_target_for_outputs((2238.0, 240.0).into(), &slices, primary_w),
        Some(Snap::Tile(TileSide::Right))
    );
    assert_eq!(
        snap_target_for_outputs((1500.0, 10.0).into(), &slices, primary_w),
        Some(Snap::Maximize)
    );
}
