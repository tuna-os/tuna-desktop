//! The host's app for attended remote help (ADR 0028 delivery step 5, #1825).
//! It talks only to `org.tunaos.Assist1`, which `tuna-assisted` serves:
//! [`model`] decides what is shown and which method is called, [`client`]
//! carries that over the session bus, and [`ui`] draws it. The packages
//! install it, hidden from the app grid (step 5b). [`decoder`] is the helper's
//! bounded VP8 decoder (step 6b); nothing calls it yet.

pub mod client;
pub mod decoder;
pub mod model;
pub mod ui;
