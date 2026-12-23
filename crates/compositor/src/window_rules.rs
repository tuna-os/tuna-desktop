//! Per-app window rules (`org.tuna.shell.strip window-rules`, #2007):
//! niri's `window-rule` and PaperWM's `winprops`.
//!
//! Each rule is one dictionary: what it matches (`app-id`, `title`) and
//! what it sets (`default-column-width`). As in PaperWM, a matcher is the
//! exact text, or a regular expression when written between slashes; every
//! matcher given must match. As in niri, a later rule wins over an earlier
//! one. A rule that is not valid is skipped and reported, never guessed at.

use gio::glib::Variant;
use regex::Regex;
use std::collections::HashMap;

/// One rule as GSettings stores it (`a{sv}`).
pub type RawRule = HashMap<String, Variant>;

const APP_ID: &str = "app-id";
const TITLE: &str = "title";
const DEFAULT_COLUMN_WIDTH: &str = "default-column-width";

/// How a rule recognises an app id or a title.
#[derive(Debug, Clone)]
enum Matcher {
    Exact(String),
    /// Unanchored, and linear-time: clients choose the text it runs on.
    Regex(Regex),
}

impl Matcher {
    fn parse(text: &str) -> Result<Self, String> {
        match text
            .strip_prefix('/')
            .and_then(|rest| rest.strip_suffix('/'))
        {
            Some(pattern) => Regex::new(pattern)
                .map(Self::Regex)
                .map_err(|_| format!("{text} is not a valid regular expression")),
            None => Ok(Self::Exact(text.to_owned())),
        }
    }

    fn matches(&self, text: &str) -> bool {
        match self {
            Self::Exact(exact) => exact == text,
            Self::Regex(regex) => regex.is_match(text),
        }
    }
}

#[derive(Debug, Clone)]
struct WindowRule {
    app_id: Option<Matcher>,
    title: Option<Matcher>,
    /// Work-area fraction, or 0 for the width the window chooses.
    default_column_width: f64,
}

impl WindowRule {
    fn parse(raw: &RawRule) -> Result<Self, String> {
        let known = [APP_ID, TITLE, DEFAULT_COLUMN_WIDTH];
        if let Some(key) = raw.keys().find(|key| !known.contains(&key.as_str())) {
            return Err(format!("unknown key {key}"));
        }
        let matcher = |key: &str| {
            raw.get(key)
                .map(|value| {
                    let text = value
                        .str()
                        .ok_or_else(|| format!("{key} is not a string"))?;
                    Matcher::parse(text)
                })
                .transpose()
        };
        let (app_id, title) = (matcher(APP_ID)?, matcher(TITLE)?);
        if app_id.is_none() && title.is_none() {
            return Err(format!("neither {APP_ID} nor {TITLE} is given"));
        }
        let width = raw
            .get(DEFAULT_COLUMN_WIDTH)
            .ok_or_else(|| format!("{DEFAULT_COLUMN_WIDTH} is not given"))?;
        // `<1>` is an integer in GVariant text, and reads as one here.
        let default_column_width = width
            .get::<f64>()
            .or_else(|| width.get::<i32>().map(f64::from))
            .filter(|width| (0.0..=1.0).contains(width))
            .ok_or_else(|| format!("{DEFAULT_COLUMN_WIDTH} is not a number from 0 to 1"))?;
        Ok(Self {
            app_id,
            title,
            default_column_width,
        })
    }

    fn matches(&self, app_id: Option<&str>, title: &str) -> bool {
        self.app_id
            .as_ref()
            .is_none_or(|matcher| app_id.is_some_and(|app_id| matcher.matches(app_id)))
            && self
                .title
                .as_ref()
                .is_none_or(|matcher| matcher.matches(title))
    }
}

/// The window rules in force, in the order they were written.
#[derive(Debug, Clone, Default)]
pub struct WindowRules(Vec<WindowRule>);

impl WindowRules {
    /// The valid rules, and one message for each that was skipped.
    pub fn from_raw(raw: &[RawRule]) -> (Self, Vec<String>) {
        let mut rules = Vec::new();
        let mut skipped = Vec::new();
        for (index, raw) in raw.iter().enumerate() {
            match WindowRule::parse(raw) {
                Ok(rule) => rules.push(rule),
                Err(reason) => skipped.push(format!("rule {}: {reason}", index + 1)),
            }
        }
        (Self(rules), skipped)
    }

    /// The width a new column of this window opens with, as
    /// `default-column-width` is written; `None` leaves the default.
    pub fn default_column_width(&self, app_id: Option<&str>, title: &str) -> Option<f64> {
        self.0
            .iter()
            .rev()
            .find(|rule| rule.matches(app_id, title))
            .map(|rule| rule.default_column_width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> (WindowRules, Vec<String>) {
        let value = Variant::parse(None, text).unwrap();
        WindowRules::from_raw(&value.get::<Vec<RawRule>>().unwrap())
    }

    fn valid(text: &str) -> WindowRules {
        let (rules, skipped) = rules(text);
        assert_eq!(skipped, Vec::<String>::new());
        rules
    }

    #[test]
    fn window_rules_match_the_exact_app_id_or_a_regex_between_slashes() {
        let rules = valid(
            "[{'app-id': <'org.gnome.Nautilus'>, 'default-column-width': <0.25>},
              {'app-id': <'/^org\\\\.mozilla\\\\./'>, 'default-column-width': <0.75>}]",
        );
        let width = |app_id| rules.default_column_width(app_id, "Home");
        assert_eq!(width(Some("org.gnome.Nautilus")), Some(0.25));
        assert_eq!(width(Some("org.gnome.NautilusPreviewer")), None);
        assert_eq!(width(Some("orgxgnome.Nautilus")), None);
        assert_eq!(width(Some("org.mozilla.firefox")), Some(0.75));
        assert_eq!(width(Some("not.org.mozilla.firefox")), None);
        assert_eq!(width(None), None, "a window without an app id");
    }

    #[test]
    fn window_rules_need_every_matcher_and_the_last_match_wins() {
        let rules = valid(
            "[{'app-id': <'term'>, 'default-column-width': <0.5>},
              {'app-id': <'term'>, 'title': <'/(?i)LOGS/'>, 'default-column-width': <1>},
              {'title': <'Mail'>, 'default-column-width': <0.0>}]",
        );
        assert_eq!(rules.default_column_width(Some("term"), "sh"), Some(0.5));
        assert_eq!(
            rules.default_column_width(Some("term"), "server logs"),
            Some(1.0)
        );
        assert_eq!(rules.default_column_width(Some("web"), "server logs"), None);
        assert_eq!(rules.default_column_width(Some("term"), "Mail"), Some(0.0));
        assert_eq!(rules.default_column_width(None, "Mail"), Some(0.0));
    }

    #[test]
    fn window_rules_skip_and_report_each_invalid_rule() {
        let (rules, skipped) = rules(
            "[{'app-id': <'/(/'>, 'default-column-width': <0.5>},
              {'app_id': <'a'>, 'default-column-width': <0.5>},
              {'app-id': <3>, 'default-column-width': <0.5>},
              {'default-column-width': <0.5>},
              {'app-id': <'a'>},
              {'app-id': <'a'>, 'default-column-width': <1.5>},
              {'app-id': <'a'>, 'default-column-width': <'0.5'>},
              {'app-id': <'a'>, 'default-column-width': <0.25>}]",
        );
        assert_eq!(
            skipped,
            [
                "rule 1: /(/ is not a valid regular expression",
                "rule 2: unknown key app_id",
                "rule 3: app-id is not a string",
                "rule 4: neither app-id nor title is given",
                "rule 5: default-column-width is not given",
                "rule 6: default-column-width is not a number from 0 to 1",
                "rule 7: default-column-width is not a number from 0 to 1",
            ]
        );
        assert_eq!(rules.default_column_width(Some("a"), ""), Some(0.25));
    }

    /// Runs the guide's command through a shell, as a reader pastes it: its
    /// quoting must leave the regular expression it shows.
    #[test]
    fn window_rules_documented_command_survives_the_shell() {
        let guide = include_str!("../../../docs/niri-parity.md");
        let command = guide
            .split("```sh\n")
            .skip(1)
            .filter_map(|block| block.split("```").next())
            .find(|block| block.contains("org.tuna.shell.strip window-rules"))
            .unwrap();
        // Stands in for the real command and prints the value it is given.
        let script = format!("gsettings() {{ printf %s \"$4\"; }}\n{command}");
        let output = std::process::Command::new("sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let rules = valid(&String::from_utf8(output.stdout).unwrap());
        let width = |app_id, title| rules.default_column_width(Some(app_id), title);
        let player = "Picture-in-Picture";
        assert_eq!(width("org.gnome.Nautilus", "Home"), Some(0.33));
        assert_eq!(width("org.mozilla.firefox", player), Some(0.25));
        assert_eq!(width("org.mozilla.firefox", "Mozilla Firefox"), None);
        assert_eq!(width("orgxmozilla.firefox", player), None, "a literal dot");
        assert_eq!(width("org.mozillax", player), None, "a literal dot");
    }
}
