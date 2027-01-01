//! Tuna Desktop's dictation input method (#1915): an IBus engine that types
//! what Hex hears. docs/dictation.md.
//!
//! The pure parts (the state machine and the IBus values) live here so they
//! are tested without Hex or an IBus daemon; `main.rs` is the IBus D-Bus glue.

pub mod config;
pub mod control;
pub mod feedback;
pub mod handoff;
pub mod hex;
pub mod state;
pub mod wire;
