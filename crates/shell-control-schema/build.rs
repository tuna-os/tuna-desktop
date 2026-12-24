//! Generates the module and name list of the named features (`src/features/`).

#[path = "build_features.rs"]
mod features;

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?).join("src/features");
    // A directory: cargo looks at every file in it.
    println!("cargo::rerun-if-changed=src/features");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=build_features.rs");
    let source = features::generate(&dir)?;
    let out = PathBuf::from(std::env::var("OUT_DIR")?).join("features.rs");
    std::fs::write(out, source)?;
    Ok(())
}
