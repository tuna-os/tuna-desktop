//! Test bridge for `scripts/tuna-launcher-proof`: binds a Wayland listener
//! socket under `wp_security_context_v1` with an explicit `app_id` so real
//! clients connecting to `--socket` carry verified sandbox identity.
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

use wayland_client::{protocol::wl_registry, Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::security_context::v1::client::{
    wp_security_context_manager_v1::WpSecurityContextManagerV1,
    wp_security_context_v1::WpSecurityContextV1,
};

#[derive(Default)]
struct Peer {
    contexts: Option<WpSecurityContextManagerV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Peer {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            if interface == "wp_security_context_manager_v1" {
                state.contexts = Some(registry.bind(name, 1, qh, ()));
            }
        }
    }
}

wayland_client::delegate_noop!(Peer: ignore WpSecurityContextManagerV1);
wayland_client::delegate_noop!(Peer: ignore WpSecurityContextV1);

fn main() {
    let mut socket: Option<PathBuf> = None;
    let mut app_id: Option<String> = None;
    let mut ready_file: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = Some(PathBuf::from(args.next().expect("missing --socket"))),
            "--app-id" => app_id = Some(args.next().expect("missing --app-id")),
            "--ready-file" => {
                ready_file = Some(PathBuf::from(args.next().expect("missing --ready-file")))
            }
            other => panic!("unknown argument: {other}"),
        }
    }
    let socket = socket.expect("usage: tuna-launcher-bridge --socket PATH --app-id ID");
    let _ = std::fs::remove_file(&socket);

    let conn = Connection::connect_to_env().expect("connect WAYLAND_DISPLAY");
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut peer = Peer::default();
    conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut peer).expect("registry roundtrip");

    let contexts = peer
        .contexts
        .as_ref()
        .expect("wp_security_context_manager_v1 advertised");
    let listener = UnixListener::bind(&socket).expect("bind security-context listener");
    let (close_fd, _engine_end) = UnixStream::pair().expect("close_fd socketpair");
    let context = contexts.create_listener(listener.as_fd(), close_fd.as_fd(), &qh, ());
    context.set_sandbox_engine("org.flatpak".into());
    if let Some(app_id) = app_id {
        context.set_app_id(app_id);
    }
    context.set_instance_id("1".into());
    context.commit();
    queue.roundtrip(&mut peer).expect("commit roundtrip");
    // Drop the local listener fd once the compositor has duplicated it,
    // keeping `_engine_end` open until the bridge exits.
    drop(listener);
    drop(close_fd);

    if let Some(ready) = ready_file {
        std::fs::write(ready, "ready\n").expect("write ready file");
    }
    println!("ready");

    while queue.blocking_dispatch(&mut peer).is_ok() {}
}
