//! `tuna-ext-agent-quota`: AI agents' remaining quota in the top bar
//! (`tuna_extension_ports::agent_quota`, docs/extension-ports.md).

use tuna_extension::sdk::Extension;
use tuna_extension_ports::agent_quota::{run, Config, ID, SCHEMA};

thread_local! {
    // Made on the worker thread, the only one that reads it.
    static SETTINGS: Option<gio::Settings> = tuna_extension_ports::settings(SCHEMA);
}

fn config() -> Config {
    // Pick up dconf's change notifications before reading.
    let context = glib::MainContext::default();
    while context.pending() {
        context.iteration(false);
    }
    SETTINGS.with(|s| s.as_ref().map(Config::read).unwrap_or_default())
}

fn main() -> std::io::Result<()> {
    let mut ext = Extension::connect(ID)?;
    run(&mut ext, config)
}
