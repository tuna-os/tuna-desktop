//! `tuna-mcp`: a Model Context Protocol server over stdio that lets a
//! coding agent configure Tuna Desktop safely (#1914, docs/agent-tools.md).
//!
//! Its tools are typed and allowlisted: settings go through GSettings and
//! only the schemas docs/settings-map.md documents
//! ([`allowlist::SETTINGS_SCHEMAS`]), each value checked against the key's
//! type and range; extensions are switched through the shell's own
//! `enabled-extensions` key and only when installed; logs and status are
//! read-only. Every write returns the old value and the call that undoes
//! it. The server opens no socket: it speaks only on its stdin and stdout.

pub mod allowlist;
pub mod extensions;
pub mod rpc;
pub mod settings;
pub mod system;
pub mod tools;

#[cfg(test)]
mod tests;

/// The server for this session: installed schemas, dconf, XDG data dirs.
pub fn session_server() -> Result<rpc::Server, String> {
    Ok(rpc::Server {
        toolbox: tools::Toolbox {
            store: settings::Store::system()?,
            extension_dirs: tuna_extension::discovery::default_dirs(),
        },
    })
}
