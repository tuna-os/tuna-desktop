//! What of the window comes back after a logout or a crash: the page, and the
//! list under review. Nothing of an apply, running or finished, is kept.

use std::path::PathBuf;

use tuna_restorable::State;

/// The state's keys.
pub const KEYS: &[&str] = &["page", "file"];

/// A page that can be shown again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Place {
    #[default]
    Start,
    /// The choices of a list to save, which come back with their defaults.
    Save,
    /// The review of the list in this file, which is read and checked again.
    Review(PathBuf),
}

impl Place {
    pub fn to_state(&self) -> State {
        let page = |name: &str| ("page".to_owned(), name.to_owned());
        match self {
            Self::Start => [page("start")].into(),
            Self::Save => [page("save")].into(),
            // A name that is no text can't be stored.
            Self::Review(path) => match path.to_str() {
                Some(path) => [page("review"), ("file".to_owned(), path.to_owned())].into(),
                None => Self::Start.to_state(),
            },
        }
    }

    /// The page `state` names; the start page for anything else.
    pub fn from_state(state: &State) -> Self {
        match state.get("page").map(String::as_str) {
            Some("save") => Self::Save,
            Some("review") => state
                .get("file")
                .map_or(Self::Start, |file| Self::Review(file.into())),
            _ => Self::Start,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn a_page_and_its_file_come_back() {
        for place in [
            Place::Start,
            Place::Save,
            Place::Review("/media/stick/list.json".into()),
        ] {
            let state = place.to_state();
            assert!(state.keys().all(|key| KEYS.contains(&key.as_str())));
            assert_eq!(Place::from_state(&state), place);
        }
    }

    #[test]
    fn what_is_unknown_or_incomplete_is_the_start_page() {
        for state in [
            State::new(),
            [("page".to_owned(), "results".to_owned())].into(),
            [("page".to_owned(), "review".to_owned())].into(),
        ] {
            assert_eq!(Place::from_state(&state), Place::Start);
        }
        let unnamed = Place::Review(OsStr::from_bytes(b"/tmp/\xff").into());
        assert_eq!(unnamed.to_state(), Place::Start.to_state());
    }
}
