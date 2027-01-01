//! The app that carries a person's apps and settings to a new computer in a
//! file ([ADR 0036], #3569). `tuna-transfer-list` has the format and every
//! check; [`system`] reads and changes this computer, [`file`] reads and
//! writes the list, [`ui`] is the window, and [`restore`] is what of it comes
//! back after a logout.
//!
//! Nothing is changed before the person has seen the list and pressed Apply.
//!
//! [ADR 0036]: ../../../docs/adr/0036-new-device-setup-threat-model.md

pub mod file;
pub mod restore;
pub mod sandbox;
pub mod system;
pub mod ui;
