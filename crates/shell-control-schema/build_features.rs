//! Finds the named features in a directory and writes the Rust that declares
//! them. `build.rs` runs it, and `tests/feature_merge_tests.rs` tests it.

use std::fmt::Write;
use std::path::Path;

/// `MAX_FEATURE_NAME_LEN` of the crate, which a build script cannot import.
const MAX_NAME_LEN: usize = 64;

/// The features in `dir`, sorted: one for each `<name>.rs`. Anything else,
/// such as the README, is ignored.
pub fn names(dir: &Path) -> Result<Vec<String>, String> {
    let failed = |error: std::io::Error| format!("{}: {error}", dir.display());
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        if path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|name| is_name(name))
            .ok_or_else(|| {
                format!(
                    "{}: a feature's file name is a lowercase ASCII letter, then \
                     lowercase letters, digits and `_`, at most {MAX_NAME_LEN} in all",
                    path.display()
                )
            })?;
        let source = std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if declared_names(&source) != [name] {
            return Err(format!(
                "{}: must declare one feature, with `const NAME: &'static str = \"{name}\";`",
                path.display()
            ));
        }
        names.push(name.to_owned());
    }
    names.sort();
    Ok(names)
}

/// The module declarations and the `FEATURES` list for the features in `dir`.
pub fn generate(dir: &Path) -> Result<String, String> {
    let names = names(dir)?;
    let mut source = String::new();
    for name in &names {
        // Absolute: the generated file lives in `OUT_DIR`.
        let path = dir.join(format!("{name}.rs"));
        let path = path
            .to_str()
            .ok_or_else(|| format!("{}: not UTF-8", path.display()))?;
        writeln!(source, "#[path = {path:?}]\npub mod {name};").unwrap();
    }
    writeln!(
        source,
        "/// The name of every feature this build understands, sorted.\n\
         pub const FEATURES: &[&str] = &{names:?};"
    )
    .unwrap();
    Ok(source)
}

/// The wire's rule for a name, and a letter first: it is a module's name too.
fn is_name(name: &str) -> bool {
    name.len() <= MAX_NAME_LEN
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The string literal of each `const NAME` in `source`, comments aside.
fn declared_names(source: &str) -> Vec<&str> {
    source
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with("const NAME:"))
        .filter_map(|line| line.split('"').nth(1))
        .collect()
}
