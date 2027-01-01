//! Tokens that let an app come to the front because the user asked the shell for it: with a key, on
//! a notification or in the tray. The compositor gives them to the shell without a click to show
//! for it, and knows the shell by its process, so a connection of its own will do.

use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_token_v1::{
    self, XdgActivationTokenV1,
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

/// The shell waits no longer than this. Without a token the app can only ask for attention.
const PATIENCE: Duration = Duration::from_millis(500);

/// A token for `app`, or for whichever app it is given to.
pub fn mint(app: Option<&str>) -> Option<String> {
    ask(Connection::connect_to_env().ok()?, app, PATIENCE)
}

#[derive(Default)]
struct Asking {
    app: Option<String>,
    asked: bool,
    /// The answer: `Some(None)` when there is nobody to ask.
    token: Option<Option<String>>,
}

fn ask(connection: Connection, app: Option<&str>, patience: Duration) -> Option<String> {
    let end = Instant::now() + patience;
    let mut queue = connection.new_event_queue();
    connection.display().get_registry(&queue.handle(), ());
    // Its answer comes when all there is has been named.
    connection.display().sync(&queue.handle(), ());
    let mut asking = Asking {
        app: app.map(str::to_owned),
        ..Asking::default()
    };
    loop {
        queue.dispatch_pending(&mut asking).ok()?;
        if let Some(token) = asking.token {
            return token;
        }
        connection.flush().ok()?;
        let Some(read) = queue.prepare_read() else {
            continue;
        };
        let left = end.checked_duration_since(Instant::now())?;
        let left = Timespec::try_from(left).ok()?;
        let fd = read.connection_fd();
        match poll(&mut [PollFd::new(&fd, PollFlags::IN)], Some(&left)) {
            Ok(0) => return None,
            Ok(_) => _ = read.read().ok()?,
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return None,
        }
    }
}

impl Dispatch<WlRegistry, ()> for Asking {
    fn event(
        asking: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
            && interface == XdgActivationV1::interface().name
        {
            let activation: XdgActivationV1 = registry.bind(name, 1, queue, ());
            let token = activation.get_activation_token(queue, ());
            if let Some(app) = asking.app.take() {
                token.set_app_id(app);
            }
            token.commit();
            asking.asked = true;
        }
    }
}

impl Dispatch<WlCallback, ()> for Asking {
    fn event(
        asking: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if !asking.asked {
            asking.token = Some(None);
        }
    }
}

impl Dispatch<XdgActivationTokenV1, ()> for Asking {
    fn event(
        asking: &mut Self,
        _: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            asking.token = Some(Some(token));
        }
    }
}

delegate_noop!(Asking: XdgActivationV1);

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    use super::*;

    fn text(s: &str) -> Vec<u8> {
        let mut out = (s.len() as u32 + 1).to_ne_bytes().to_vec();
        out.extend(s.as_bytes());
        out.resize(4 + (s.len() + 1).next_multiple_of(4), 0);
        out
    }

    fn event(to: u32, code: u32, body: &[u8]) -> Vec<u8> {
        let size = (8 + body.len() as u32) << 16 | code;
        [&to.to_ne_bytes(), &size.to_ne_bytes(), body].concat()
    }

    /// A compositor that has these globals, and answers a committed token with the app's name.
    fn compositor(globals: &'static [&'static str]) -> Connection {
        let (ours, theirs) = UnixStream::pair().unwrap();
        std::thread::spawn(move || {
            let mut to = theirs.try_clone().unwrap();
            let mut from = theirs;
            // The objects the client makes, in its order: registry, callback, activation, token.
            let (registry, callback, token) = (2, 3, 5);
            let mut app = Vec::new();
            loop {
                let mut head = [0; 8];
                if from.read_exact(&mut head).is_err() {
                    return;
                }
                let word = |i: usize| u32::from_ne_bytes(head[i..i + 4].try_into().unwrap());
                let mut body = vec![0; (word(4) >> 16) as usize - 8];
                from.read_exact(&mut body).unwrap();
                let answer = match (word(0), word(4) & 0xffff) {
                    (1, 1) => (0u32..)
                        .zip(globals)
                        .flat_map(|(name, interface)| {
                            let (name, version) = (name.to_ne_bytes(), 1u32.to_ne_bytes());
                            let body = [&name[..], &text(interface), &version].concat();
                            event(registry, 0, &body)
                        })
                        .collect(),
                    (1, 0) => event(callback, 0, &7u32.to_ne_bytes()),
                    // `set_app_id`, then `commit`.
                    (5, 1) => {
                        app = body;
                        continue;
                    }
                    (5, 3) => event(token, 0, &app),
                    _ => continue,
                };
                if to.write_all(&answer).is_err() {
                    return;
                }
            }
        });
        Connection::from_socket(ours).unwrap()
    }

    const LONG: Duration = Duration::from_secs(10);

    #[test]
    fn the_compositor_gives_a_token_for_the_app() {
        let there = compositor(&["wl_compositor", "xdg_activation_v1"]);
        let token = ask(there, Some("org.example.App"), LONG);
        assert_eq!(token.as_deref(), Some("org.example.App"));
    }

    #[test]
    fn without_the_protocol_there_is_none_at_once() {
        let start = Instant::now();
        assert_eq!(ask(compositor(&["wl_compositor"]), None, LONG), None);
        assert!(start.elapsed() < LONG);
    }

    #[test]
    fn a_compositor_that_says_nothing_is_not_waited_for() {
        let (ours, _theirs) = UnixStream::pair().unwrap();
        let there = Connection::from_socket(ours).unwrap();
        assert_eq!(ask(there, None, Duration::from_millis(20)), None);
    }
}
