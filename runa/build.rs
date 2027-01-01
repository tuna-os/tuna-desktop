//! Lists GNOME Shell's own icons, which no icon theme has, to go into the program.

use std::fmt::Write as _;
use std::path::Path;

fn main() {
    let mut list = String::from("[\n");
    for context in ["actions", "status"] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/shell-common/icons/scalable")
            .join(context);
        println!("cargo:rerun-if-changed={}", dir.display());
        let files = std::fs::read_dir(&dir).expect("the GTK shell's icons are there");
        let mut files: Vec<_> = files
            .map(|f| f.expect("a readable folder").path())
            .collect();
        files.sort();
        for file in files
            .iter()
            .filter(|f| f.extension().is_some_and(|e| e == "svg"))
        {
            let name = file
                .file_stem()
                .expect("a file with an extension")
                .to_string_lossy();
            writeln!(
                list,
                "    ({name:?}, include_str!({:?})),",
                file.display().to_string()
            )
            .expect("a String takes any text");
        }
    }
    list.push_str("]\n");
    let out = std::env::var_os("OUT_DIR").expect("Cargo sets it");
    std::fs::write(Path::new(&out).join("icons.rs"), list).expect("the build folder is writable");
}
