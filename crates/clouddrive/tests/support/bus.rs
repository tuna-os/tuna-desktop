//! A private bus.

use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use zbus::connection::Builder;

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
