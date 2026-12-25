//! `org.tuna.Shell.Identity1` (#3174, ADR 0020 "The path to the person"):
//! tells the cloud drive service which session-bus names the supervised
//! shell declared (`DeclareBusName`, ADR 0010), so it shows a share
//! confirmation only in that shell.
//!
//! The service trusts whoever owns [`NAME`] to run a person's session, so
//! only the DRM backend outside greeter mode takes it. A nested compositor
//! would let a program feed input to a genuine shell of its own. The name
//! is requested without `AllowReplacement`, before the shell starts, and
//! the connection lives as long as the session.

use zbus::Connection;

use crate::capture_security::Authority;

pub(crate) const NAME: &str = "org.tuna.Shell.Identity";
const PATH: &str = "/org/tuna/Shell/Identity";

struct Identity {
    authority: Authority,
}

#[zbus::interface(name = "org.tuna.Shell.Identity1")]
impl Identity {
    /// The unique names of the live supervised shell, empty without one.
    fn list_shell_names(&self) -> Vec<String> {
        self.authority.shell_names()
    }
}

/// Whether this compositor may take [`NAME`]: `hardware` is the DRM
/// backend, and `greeter` covers the login screen and initial setup.
fn takes_identity(hardware: bool, greeter: bool) -> bool {
    hardware && !greeter
}

/// Serve the interface; `None` when this compositor must not take the name
/// or another process owns it.
fn serve(
    builder: zbus::connection::Builder<'_>,
    authority: Authority,
    hardware: bool,
    greeter: bool,
) -> zbus::Result<Option<Connection>> {
    if !takes_identity(hardware, greeter) {
        return Ok(None);
    }
    let conn = zbus::block_on(builder.serve_at(PATH, Identity { authority }).build())?;
    // No `AllowReplacement`: nothing takes the name from this session.
    let flags = zbus::fdo::RequestNameFlags::DO_NOT_QUEUE;
    match zbus::block_on(conn.request_name_with_flags(NAME, flags)) {
        Ok(zbus::fdo::RequestNameReply::PrimaryOwner) => Ok(Some(conn)),
        Ok(_) | Err(zbus::Error::NameTaken) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Take `org.tuna.Shell.Identity` on the session bus where allowed. Keep the
/// connection for the whole session: dropping it releases the name.
pub(crate) fn start(authority: Authority, hardware: bool, greeter: bool) -> Option<Connection> {
    if !takes_identity(hardware, greeter) {
        return None;
    }
    match serve(
        zbus::connection::Builder::session(),
        authority,
        hardware,
        greeter,
    ) {
        Ok(Some(conn)) => {
            eprintln!("tuna-compositor: serving {NAME}");
            Some(conn)
        }
        Ok(None) => {
            eprintln!("tuna-compositor: {NAME} is taken; no share confirmation");
            None
        }
        Err(e) => {
            eprintln!("tuna-compositor: {NAME}: no session bus: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use zbus::fdo::{RequestNameFlags, RequestNameReply};

    struct Bus(Child, String);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn private_bus() -> Bus {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("private test bus starts");
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Bus(child, address.trim().to_owned())
    }

    fn connect(bus: &Bus) -> Connection {
        zbus::block_on(zbus::connection::Builder::address(bus.1.as_str()).build()).unwrap()
    }

    fn serve_on(
        bus: &Bus,
        authority: &Authority,
        hardware: bool,
        greeter: bool,
    ) -> Option<Connection> {
        serve(
            zbus::connection::Builder::address(bus.1.as_str()),
            authority.clone(),
            hardware,
            greeter,
        )
        .expect("the private bus answers")
    }

    fn owned(client: &Connection) -> bool {
        zbus::block_on(async {
            zbus::fdo::DBusProxy::new(client)
                .await?
                .name_has_owner(NAME.try_into()?)
                .await
                .map_err(zbus::Error::from)
        })
        .unwrap()
    }

    fn list(client: &Connection) -> Vec<String> {
        zbus::block_on(client.call_method(
            Some(NAME),
            PATH,
            Some("org.tuna.Shell.Identity1"),
            "ListShellNames",
            &(),
        ))
        .unwrap()
        .body()
        .deserialize()
        .unwrap()
    }

    #[test]
    fn only_the_live_supervised_shells_names_are_listed() {
        let bus = private_bus();
        let authority = Authority::default();
        let _identity = serve_on(&bus, &authority, true, false).expect("name taken");
        let client = connect(&bus);
        assert!(list(&client).is_empty(), "no shell has declared a name");
        authority.publish(false, [":1.7", ":1.9"]);
        assert_eq!(list(&client), [":1.7", ":1.9"]);
        // The service still needs them to warn while the session is locked.
        authority.publish(true, [":1.9"]);
        assert_eq!(list(&client), [":1.9"]);
        // The shell exited: the runtime publishes no names.
        authority.publish(false, []);
        assert!(list(&client).is_empty());
    }

    #[test]
    fn the_name_cannot_be_replaced() {
        let bus = private_bus();
        let identity = serve_on(&bus, &Authority::default(), true, false).expect("name taken");
        let other = connect(&bus);
        let flags = RequestNameFlags::REPLACE_EXISTING | RequestNameFlags::DO_NOT_QUEUE;
        let reply = zbus::block_on(other.request_name_with_flags(NAME, flags));
        assert!(
            matches!(
                reply,
                Err(zbus::Error::NameTaken) | Ok(RequestNameReply::Exists)
            ),
            "{reply:?}"
        );
        let owner = zbus::block_on(async {
            zbus::fdo::DBusProxy::new(&other)
                .await?
                .get_name_owner(NAME.try_into()?)
                .await
                .map_err(zbus::Error::from)
        })
        .unwrap();
        assert_eq!(
            Some(owner.as_str()),
            identity.unique_name().map(|n| n.as_str())
        );
    }

    #[test]
    fn a_name_someone_else_owns_is_not_waited_for() {
        let bus = private_bus();
        let squatter = connect(&bus);
        zbus::block_on(squatter.request_name(NAME)).unwrap();
        assert!(serve_on(&bus, &Authority::default(), true, false).is_none());
        zbus::block_on(squatter.release_name(NAME)).unwrap();
        assert!(!owned(&squatter), "the compositor did not queue for it");
    }

    #[test]
    fn nested_headless_and_greeter_compositors_do_not_take_the_name() {
        let bus = private_bus();
        let client = connect(&bus);
        // Nested and headless sessions run on the winit backend
        // (`hardware` false); the greeter flag covers initial setup.
        for (hardware, greeter) in [(false, false), (false, true), (true, true)] {
            let served = serve_on(&bus, &Authority::default(), hardware, greeter);
            assert!(served.is_none(), "hardware {hardware}, greeter {greeter}");
            assert!(!owned(&client), "hardware {hardware}, greeter {greeter}");
        }
    }
}
