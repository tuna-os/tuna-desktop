//! The Rust side of the Varlink comparison: the same program as blood/varlink, on the `varlink`
//! crate and its code generator.
use std::time::Instant;

#[allow(dead_code, non_camel_case_types, non_snake_case, unused_imports, clippy::all)]
mod org_tuna_blood {
    include!(concat!(env!("OUT_DIR"), "/org.tuna.blood.rs"));
}
use org_tuna_blood::{new, Call_Count, Call_Later, Call_Ping, Call_SetMood, Mood, VarlinkClient, VarlinkClientInterface, VarlinkInterface};

struct Blood;

impl VarlinkInterface for Blood {
    fn count(&self, call: &mut dyn Call_Count, to: i64) -> varlink::Result<()> {
        call.reply(to)
    }
    fn later(&self, call: &mut dyn Call_Later) -> varlink::Result<()> {
        call.reply()
    }
    fn ping(&self, call: &mut dyn Call_Ping, ping: String) -> varlink::Result<()> {
        call.reply(ping)
    }
    fn set_mood(&self, call: &mut dyn Call_SetMood, _mood: Mood, _note: Option<String>) -> varlink::Result<()> {
        call.reply()
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("");
    let address = format!("unix:{}", args.get(2).ok_or("need a socket path")?);
    if mode == "serve" {
        let service = varlink::VarlinkService::new(
            "Tuna",
            "Blood",
            "0.1",
            "https://github.com/tuna-os/tuna-desktop",
            vec![Box::new(new(Box::new(Blood)))],
        );
        varlink::listen(service, &address, &varlink::ListenConfig::default())?;
        return Ok(());
    }
    let count: u64 = args.get(3).and_then(|n| n.parse().ok()).unwrap_or(10000);
    let connection = varlink::Connection::with_address(&address)?;
    let mut client = VarlinkClient::new(connection);
    let started = Instant::now();
    for _ in 0..count {
        client.ping("hello from Blood".to_string()).call()?;
    }
    let ns = started.elapsed().as_nanos() as u64;
    eprintln!("varlink: {count} calls in {} ms, {} us each", ns / 1_000_000, ns / count.max(1) / 1000);
    Ok(())
}
