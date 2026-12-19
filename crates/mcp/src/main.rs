//! `tuna-mcp`: Tuna Desktop's MCP server for coding agents, over stdio
//! (docs/agent-tools.md). Register it with an agent, e.g.
//! `claude mcp add tuna -- tuna-mcp`; it never registers itself.

use std::process::ExitCode;

const NAME: &str = "tuna-mcp";

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version") => {
            println!("{NAME} {}", tuna_mcp::system::release_version());
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!(
                "Usage: {NAME} [--version]\n\n\
                 Serves Tuna Desktop's settings, extensions, status and logs to a coding\n\
                 agent as a Model Context Protocol server on stdin/stdout. Register it with\n\
                 your agent, e.g. `claude mcp add tuna -- {NAME}`. See docs/agent-tools.md."
            );
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("{NAME}: unknown argument {other:?}");
            return ExitCode::from(2);
        }
    }
    let server = match tuna_mcp::session_server() {
        Ok(server) => server,
        Err(e) => {
            eprintln!("{NAME}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let stdin = std::io::stdin().lock();
    let stdout = std::io::stdout().lock();
    match server.serve(stdin, stdout) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{NAME}: {e}");
            ExitCode::FAILURE
        }
    }
}
