//! A private bus.

use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use zbus::connection::Builder;
use zbus::Connection;

/// A `dbus-daemon` of this test's own.
pub struct Bus {
    daemon: Child,
    pub address: String,
}

impl Bus {
    pub fn start() -> Self {
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("private test bus starts");
        let output = daemon.stdout.take().unwrap();
        let mut bus = Self {
            daemon,
            address: String::new(),
        };
        std::io::BufReader::new(output)
            .read_line(&mut bus.address)
            .unwrap();
        bus.address.truncate(bus.address.trim_end().len());
        bus
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

pub fn connect(address: &str) -> Builder<'_> {
    Builder::address(address).method_timeout(Duration::from_secs(10))
}

/// Calls the cloud drive service. An error is its name and text.
pub fn call<B, R>(client: &Connection, method: &str, body: &B) -> Result<R, String>
where
    B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    let reply = zbus::block_on(client.call_method(
        Some("org.tuna.CloudDrive"),
        "/org/tuna/CloudDrive",
        Some("org.tuna.CloudDrive1"),
        method,
        body,
    ));
    match reply {
        Ok(reply) => Ok(reply.body().deserialize().unwrap()),
        Err(zbus::Error::MethodError(name, text, _)) => {
            Err(format!("{name}: {}", text.unwrap_or_default()))
        }
        // Of the bus itself, such as that there is no service.
        Err(zbus::Error::FDO(error)) => Err(error.to_string()),
        Err(error) => panic!("{method}: {error}"),
    }
}
