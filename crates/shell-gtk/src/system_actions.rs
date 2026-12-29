//! GNOME 51's system actions in the overview's search (js/misc/systemActions.js): their names,
//! icons and keywords, and which of them a query finds. What is available, and what each does, is
//! the shell's own, as for the power menu.

const DOMAIN: &str = "gnome-shell";
const CONTEXT: &str = "search-result";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemAction {
    PowerOff,
    Restart,
    LockScreen,
    LogOut,
    Suspend,
    SwitchUser,
    LockOrientation,
    Screenshot,
}

/// GNOME's order, which results keep.
pub const ALL: [SystemAction; 8] = [
    SystemAction::PowerOff,
    SystemAction::Restart,
    SystemAction::LockScreen,
    SystemAction::LogOut,
    SystemAction::Suspend,
    SystemAction::SwitchUser,
    SystemAction::LockOrientation,
    SystemAction::Screenshot,
];

fn named(msgid: &str) -> String {
    glib::dpgettext2(Some(DOMAIN), CONTEXT, msgid).into()
}

impl SystemAction {
    /// What the result says; Lock Orientation says what pressing it does now.
    pub fn title(self, orientation_locked: bool) -> String {
        match self {
            Self::PowerOff => named("Power Off"),
            Self::Restart => named("Restart"),
            Self::LockScreen => named("Lock Screen"),
            Self::LogOut => named("Log Out"),
            Self::Suspend => named("Suspend"),
            Self::SwitchUser => named("Switch User"),
            Self::LockOrientation if orientation_locked => named("Unlock Screen Rotation"),
            Self::LockOrientation => named("Lock Screen Rotation"),
            Self::Screenshot => named("Take a Screenshot"),
        }
    }

    pub fn icon(self, orientation_locked: bool) -> &'static str {
        match self {
            Self::PowerOff => "system-shutdown-symbolic",
            Self::Restart => "system-reboot-symbolic",
            Self::LockScreen => "system-lock-screen-symbolic",
            Self::LogOut => "system-log-out-symbolic",
            Self::Suspend => "media-playback-pause-symbolic",
            Self::SwitchUser => "system-switch-user-symbolic",
            Self::LockOrientation if orientation_locked => "rotation-locked-symbolic",
            Self::LockOrientation => "rotation-allowed-symbolic",
            Self::Screenshot => "record-screen-symbolic",
        }
    }

    fn keywords_msgid(self) -> &'static str {
        match self {
            Self::PowerOff => "power off;poweroff;shutdown;halt;stop",
            Self::Restart => "reboot;restart;",
            Self::LockScreen => "lock screen",
            Self::LogOut => "logout;log out;sign off",
            Self::Suspend => "suspend;sleep",
            Self::SwitchUser => "switch user",
            Self::LockOrientation => "lock orientation;unlock orientation;screen;rotation",
            Self::Screenshot => "screenshot;screencast;snip;capture;record",
        }
    }

    fn keywords(self) -> Vec<String> {
        let words = glib::dgettext(Some(DOMAIN), self.keywords_msgid());
        words.split(';').flat_map(folded_with_alternates).collect()
    }
}

/// `g_str_tokenize_and_fold`: the words, case-folded, and their ASCII forms where those differ.
fn tokenize_and_fold(text: &str) -> (Vec<String>, Vec<String>) {
    let tokens: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| glib::casefold(word).to_string())
        .collect();
    let alternates = tokens
        .iter()
        .map(|token| ascii_form(token))
        .filter(|ascii| !ascii.is_empty() && !tokens.contains(ascii))
        .collect();
    (tokens, alternates)
}

fn ascii_form(token: &str) -> String {
    glib::normalize(token, glib::NormalizeMode::All)
        .chars()
        .filter(char::is_ascii)
        .collect()
}

fn folded_with_alternates(text: &str) -> Vec<String> {
    let (tokens, alternates) = tokenize_and_fold(text);
    tokens.into_iter().chain(alternates).collect()
}

/// The words of a query as GNOME folds them for matching.
pub fn terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .flat_map(|term| tokenize_and_fold(term).0)
        .collect()
}

/// The available actions that have, for each term, a keyword starting with it.
pub fn matching(query: &str, available: impl Fn(SystemAction) -> bool) -> Vec<SystemAction> {
    let terms = terms(query);
    if terms.is_empty() {
        return Vec::new();
    }
    ALL.into_iter()
        .filter(|action| available(*action))
        .filter(|action| {
            let keywords = action.keywords();
            terms
                .iter()
                .all(|term| keywords.iter().any(|keyword| keyword.starts_with(term)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use SystemAction::*;

    fn found(query: &str) -> Vec<SystemAction> {
        matching(query, |_| true)
    }

    #[test]
    fn keywords_find_the_actions_gnome_does() {
        for (query, actions) in [
            ("screenshot", vec![Screenshot]),
            ("SNIP", vec![Screenshot]),
            ("shut", vec![PowerOff]),
            ("power off", vec![PowerOff]),
            ("reboot", vec![Restart]),
            ("sleep", vec![Suspend]),
            ("log out", vec![LogOut]),
            ("sign", vec![LogOut]),
            ("switch", vec![SwitchUser]),
            ("lock", vec![LockScreen, LockOrientation]),
            ("lock screen", vec![LockScreen, LockOrientation]),
            ("rotation", vec![LockOrientation]),
            ("screen", vec![LockScreen, LockOrientation, Screenshot]),
            ("record", vec![Screenshot]),
            ("firefox", vec![]),
            ("  ", vec![]),
        ] {
            assert_eq!(found(query), actions, "{query}");
        }
    }

    #[test]
    fn an_unavailable_action_is_not_found() {
        let without = |gone: SystemAction| matching("lock", |action| action != gone);
        assert_eq!(without(LockOrientation), vec![LockScreen]);
        assert_eq!(without(LockScreen), vec![LockOrientation]);
        assert_eq!(matching("screenshot", |_| false), vec![]);
    }

    #[test]
    fn accents_and_case_fold_away() {
        assert_eq!(terms("ÉCRAN"), ["écran"]);
        assert_eq!(tokenize_and_fold("écran").1, ["ecran"]);
    }

    #[test]
    fn orientation_lock_says_what_it_does_next() {
        assert_eq!(LockOrientation.title(false), "Lock Screen Rotation");
        assert_eq!(LockOrientation.title(true), "Unlock Screen Rotation");
        assert_eq!(LockOrientation.icon(true), "rotation-locked-symbolic");
        assert_eq!(LockOrientation.icon(false), "rotation-allowed-symbolic");
    }

    #[test]
    fn titles_are_gnomes() {
        let titles: Vec<_> = ALL.iter().map(|a| a.title(false)).collect();
        assert_eq!(
            titles,
            [
                "Power Off",
                "Restart",
                "Lock Screen",
                "Log Out",
                "Suspend",
                "Switch User",
                "Lock Screen Rotation",
                "Take a Screenshot"
            ]
        );
    }
}
