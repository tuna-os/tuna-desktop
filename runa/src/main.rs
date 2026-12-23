//! Runa Tuna: Tuna Desktop's shell drawn with Rune. See runa/README.md.
//!
//! `tuna-compositor` starts and supervises it like any shell. The session
//! thread ([`core`]) owns all state; the surfaces only draw a [`Session`] and
//! send [`Cmd`]s, so everything here can be tested without a compositor.

mod background;
mod clock;
mod core;
mod overview;
mod panel;
mod popups;
mod session;
mod surfaces;
#[cfg(test)]
mod tests;

fn main() {
    adw::icon::bundle(include!(concat!(env!("OUT_DIR"), "/icons.rs")));
    surfaces::run();
}
