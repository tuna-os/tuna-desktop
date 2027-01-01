//! The stand-in EIS server of `scripts/tuna-assist-apps-proof`: the tests' one,
//! serving the socket on standard input, with the region given as
//! `x y width height`. It prints what the sender asks, one line each, and
//! `closed` once the sender is gone.

#[path = "../src/service/tests/eis_server.rs"]
mod eis_server;

use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let region = std::env::args()
        .skip(1)
        .map(|value| value.parse())
        .collect::<Result<Vec<u32>, _>>()?;
    let [x, y, width, height] = region[..] else {
        return Err("usage: assist-apps-proof-eis X Y WIDTH HEIGHT".into());
    };
    let socket = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    let received = eis_server::Received::default();
    eis_server::serve(socket, vec![(x, y, width, height)], received.clone());
    let mut printed = 0;
    loop {
        std::thread::sleep(Duration::from_millis(20));
        let lines = received.lock().unwrap().clone();
        for line in &lines[printed..] {
            println!("{line}");
            if line == "closed" {
                return Ok(());
            }
        }
        printed = lines.len();
    }
}
