//! `tuna-ext-tailscale`: Tailscale in Quick Settings
//! (`tuna_extension_ports::tailscale`, docs/extension-ports.md).

use tuna_extension::sdk::Extension;
use tuna_extension_ports::tailscale::{run, Desktop, LocalApi, ID};

fn main() -> std::io::Result<()> {
    let mut ext = Extension::connect(ID)?;
    let user = std::env::var("USER").unwrap_or_default();
    run(&mut ext, &LocalApi::from_env(), &user, &Desktop::from_env())
}
