//! The app for attended remote help, for the host and the helper (ADR 0028
//! delivery steps 5 and 6c, #1825).
//! It talks only to `org.tunaos.Assist1`, which `tuna-assisted` serves:
//! [`model`] decides what is shown and which method is called, [`client`]
//! carries that over the session bus, and [`ui`] draws it. The packages
//! install it (step 5b), and show it in the app grid with the viewer (step
//! 6c). [`decoder`] is the helper's bounded VP8 decoder (step 6b): the client
//! feeds it the pipe of `OpenFrames`, and the window draws its pictures.
//! [`input`] is what the window sends into the pipe of `OpenInput` while the
//! helper has control (ADR 0030 step 4b-ii).

pub mod client;
pub mod decoder;
pub mod input;
pub mod model;
pub mod ui;
