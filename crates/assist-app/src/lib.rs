//! The host's app for attended remote help (ADR 0028 delivery step 5, #1825).
//! It talks only to `org.tunaos.Assist1`, which `tuna-assisted` serves:
//! [`model`] decides what is shown and which method is called, [`client`]
//! carries that over the session bus, and [`ui`] draws it. The packages
//! install it, hidden from the app grid (step 5b).

pub mod client;
pub mod model;
pub mod ui;
