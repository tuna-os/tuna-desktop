//! Tuna Desktop's dictation input method (#1915): an IBus engine that
//! records speech with PipeWire and types what an OpenAI-compatible
//! transcription server (local by default) hears. docs/dictation.md.
//!
//! The pure parts (endpoint locality, the multipart request, the answer,
//! the state machine and the IBus values) live here so they are tested
//! without a microphone, a server or an IBus daemon; `main.rs` is the
//! IBus D-Bus glue.

pub mod client;
pub mod config;
pub mod control;
pub mod endpoint;
pub mod feedback;
pub mod handoff;
pub mod recorder;
pub mod state;
pub mod transcription;
pub mod wire;
