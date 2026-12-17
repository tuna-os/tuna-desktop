//! `tuna-ext-syncthing`: Sync Folder Toggle as a Tuna extension
//! (docs/extension-ports.md).

fn main() -> std::io::Result<()> {
    tuna_extension_ports::syncthing::main()
}
