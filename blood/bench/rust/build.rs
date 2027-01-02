//! Generates the Rust types for the varlink comparison from the same interface Blood serves.
fn main() {
    varlink_generator::cargo_build("src/org.tuna.blood.varlink");
}
