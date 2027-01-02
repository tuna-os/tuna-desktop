//! The Rust side of the D-Bus comparison: the same program as blood/dbus, on zbus.
use std::time::Instant;
use zbus::{block_on, connection, Connection};

const NAME: &str = "org.tuna.Blood";
const PATH: &str = "/org/tuna/Blood";

struct Blood;

#[zbus::interface(name = "org.tuna.Blood")]
impl Blood {
    fn echo(&self, text: String) -> String {
        text
    }
    fn add(&self, a: i32, b: i32) -> i32 {
        a.wrapping_add(b)
    }
    #[zbus(property)]
    fn version(&self) -> &str {
        "0.1"
    }
}

fn main() -> zbus::Result<()> {
    block_on(run())
}

async fn run() -> zbus::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("ping");
    if mode == "serve" {
        let _connection = connection::Builder::session()
            .serve_at(PATH, Blood)
            .name(NAME)
            .build()
            .await?;
        std::future::pending::<()>().await;
    }
    let count: u64 = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(10000);
    let connection = Connection::session().await?;
    let started = Instant::now();
    for _ in 0..count {
        if mode == "call" {
            let reply = connection.call_method(Some(NAME), PATH, Some(NAME), "Echo", &("hello from Blood",)).await?;
            let _: String = reply.body().deserialize()?;
        } else {
            let reply = connection.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .await?;
            let _: String = reply.body().deserialize()?;
        }
    }
    let ns = started.elapsed().as_nanos() as u64;
    eprintln!("{mode}: {count} calls in {} ms, {} us each", ns / 1_000_000, ns / count.max(1) / 1000);
    Ok(())
}
