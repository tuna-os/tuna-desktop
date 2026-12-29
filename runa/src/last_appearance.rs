//! Lets the first frame draw without waiting for the desktop portal's answer.

use std::fs;
use std::path::PathBuf;

use rune::Appearance;

fn file() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(state.join("tuna").join("runa-appearance"))
}

fn encode(appearance: Appearance) -> String {
    let scheme = match appearance.dark {
        Some(true) => "dark",
        Some(false) => "light",
        None => "none",
    };
    format!("{scheme} {}\n", appearance.reduced_motion)
}

fn decode(text: &str) -> Option<Appearance> {
    let (scheme, motion) = text.trim().split_once(' ')?;
    let dark = match scheme {
        "dark" => Some(true),
        "light" => Some(false),
        "none" => None,
        _ => return None,
    };
    Some(Appearance {
        dark,
        reduced_motion: motion.parse().ok()?,
    })
}

fn save(appearance: Appearance) {
    let Some(file) = file() else { return };
    if let Some(folder) = file.parent() {
        let _ = fs::create_dir_all(folder);
    }
    let _ = fs::write(file, encode(appearance));
}

pub fn start() {
    let last = file()
        .and_then(|f| fs::read_to_string(f).ok())
        .and_then(|t| decode(&t));
    rune::last_appearance(last, save);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_appearance_survives_a_round_trip() {
        for dark in [Some(true), Some(false), None] {
            for reduced_motion in [true, false] {
                let appearance = Appearance {
                    dark,
                    reduced_motion,
                };
                assert_eq!(decode(&encode(appearance)), Some(appearance));
            }
        }
    }

    #[test]
    fn a_damaged_file_is_ignored() {
        for text in ["", "dark", "blue true", "dark maybe", "dark true extra"] {
            assert_eq!(decode(text), None, "{text:?}");
        }
    }
}
