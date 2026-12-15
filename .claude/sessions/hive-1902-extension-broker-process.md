# #1902 broker out of the shell

- Moved registry.rs, sessions, process launch and heartbeat from `tuna-shell-gtk` into `tuna-extension` (`service.rs`, binary `tuna-extension-broker`); the shell is a client over `link.rs`.
- Verified here: `cargo test -p tuna-extension` (incl. `tests/broker_process.rs`: pid unchanged across a dropped link, snapshot replay), clippy, crate-boundaries.
- NOT built here: `tuna-shell-gtk` (no GTK dev libs or vendored crates in the authoring environment). The shell side was written against the old code and needs CI's compile.
