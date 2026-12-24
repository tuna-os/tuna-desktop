//! Generates the module and name list of the named features (`src/features/`).

#[path = "build/features.rs"]
mod features;

use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("src/features");
    // A directory: cargo looks at every file in it.
    println!("cargo::rerun-if-changed=src/features");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=build/features.rs");
    let source = features::generate(&dir).unwrap_or_else(|error| panic!("{error}"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("features.rs");
    std::fs::write(out, source).unwrap();
}
