//! Per-app window rules (`org.tuna.shell.strip window-rules`, #2007):
//! niri's `window-rule` and PaperWM's `winprops`.
//!
//! Each rule is one dictionary: what it matches (`app-id`, `title`) and
//! what it sets (`default-column-width`, `open-maximized`,
//! `open-fullscreen`, `open-floating`, `open-on-workspace`,
//! `open-on-output`). As in PaperWM, a
//! matcher is the exact text, or a regular expression when written between
//! slashes; every matcher given must match. As in niri, each setting comes
//! from the last matching rule that sets it. A rule that is not valid is
//! skipped and reported, never guessed at.

use gio::glib::Variant;
use regex::Regex;
use std::collections::HashMap;

/// One rule as GSettings stores it (`a{sv}`).
pub type RawRule = HashMap<String, Variant>;

const APP_ID: &str = "app-id";
const TITLE: &str = "title";
const DEFAULT_COLUMN_WIDTH: &str = "default-column-width";
const OPEN_MAXIMIZED: &str = "open-maximized";
const OPEN_FULLSCREEN: &str = "open-fullscreen";
const OPEN_FLOATING: &str = "open-floating";
const OPEN_ON_WORKSPACE: &str = "open-on-workspace";
const OPEN_ON_OUTPUT: &str = "open-on-output";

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
    default_column_width: Option<f64>,
    open_maximized: Option<bool>,
    open_fullscreen: Option<bool>,
    open_floating: Option<bool>,
    /// A workspace name, never blank.
    open_on_workspace: Option<String>,
    /// An output's connector name, never blank.
    open_on_output: Option<String>,
}

impl WindowRule {
    fn parse(raw: &RawRule) -> Result<Self, String> {
        let known = [
            APP_ID,
            TITLE,
            DEFAULT_COLUMN_WIDTH,
            OPEN_MAXIMIZED,
            OPEN_FULLSCREEN,
            OPEN_FLOATING,
            OPEN_ON_WORKSPACE,
            OPEN_ON_OUTPUT,
        ];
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
        let default_column_width = raw
            .get(DEFAULT_COLUMN_WIDTH)
            .map(|width| {
                // `<1>` is an integer in GVariant text, and reads as one here.
                width
                    .get::<f64>()
                    .or_else(|| width.get::<i32>().map(f64::from))
                    .filter(|width| (0.0..=1.0).contains(width))
                    .ok_or_else(|| format!("{DEFAULT_COLUMN_WIDTH} is not a number from 0 to 1"))
            })
            .transpose()?;
        let flag = |key: &str| {
            raw.get(key)
                .map(|value| {
                    value
                        .get::<bool>()
                        .ok_or_else(|| format!("{key} is not a boolean"))
                })
                .transpose()
        };
        let (open_maximized, open_fullscreen) = (flag(OPEN_MAXIMIZED)?, flag(OPEN_FULLSCREEN)?);
        let open_floating = flag(OPEN_FLOATING)?;
        let open_on_workspace = raw
            .get(OPEN_ON_WORKSPACE)
            .map(|name| {
                name.str()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{OPEN_ON_WORKSPACE} is not a workspace name"))
            })
            .transpose()?;
        let open_on_output = raw
            .get(OPEN_ON_OUTPUT)
            .map(|name| {
                name.str()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{OPEN_ON_OUTPUT} is not an output name"))
            })
            .transpose()?;
        if default_column_width.is_none()
            && open_maximized.is_none()
            && open_fullscreen.is_none()
            && open_floating.is_none()
            && open_on_workspace.is_none()
            && open_on_output.is_none()
        {
            return Err(format!(
                "none of {DEFAULT_COLUMN_WIDTH}, {OPEN_MAXIMIZED}, {OPEN_FULLSCREEN}, \
                 {OPEN_FLOATING}, {OPEN_ON_WORKSPACE} and {OPEN_ON_OUTPUT} is given"
            ));
        }
        Ok(Self {
            app_id,
            title,
            default_column_width,
            open_maximized,
            open_fullscreen,
            open_floating,
            open_on_workspace,
            open_on_output,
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
        self.last_set(app_id, title, |rule| rule.default_column_width)
    }

    /// Whether this window opens as a full-width column.
    pub fn open_maximized(&self, app_id: Option<&str>, title: &str) -> bool {
        self.last_set(app_id, title, |rule| rule.open_maximized)
            .unwrap_or(false)
    }

    /// Whether this window opens covering the output.
    pub fn open_fullscreen(&self, app_id: Option<&str>, title: &str) -> bool {
        self.last_set(app_id, title, |rule| rule.open_fullscreen)
            .unwrap_or(false)
    }

    /// Whether this window opens in the floating layer above the strip.
    pub fn open_floating(&self, app_id: Option<&str>, title: &str) -> bool {
        self.last_set(app_id, title, |rule| rule.open_floating)
            .unwrap_or(false)
    }

    /// The name of the workspace this window opens on, if a rule sets one.
    pub fn open_on_workspace(&self, app_id: Option<&str>, title: &str) -> Option<&str> {
        self.last_set(app_id, title, |rule| rule.open_on_workspace.as_deref())
    }

    /// The connector name of the output this window opens on, if a rule
    /// sets one.
    pub fn open_on_output(&self, app_id: Option<&str>, title: &str) -> Option<&str> {
        self.last_set(app_id, title, |rule| rule.open_on_output.as_deref())
    }

    /// One setting, from the last matching rule that sets it.
    fn last_set<'a, T>(
        &'a self,
        app_id: Option<&str>,
        title: &str,
        setting: impl Fn(&'a WindowRule) -> Option<T>,
    ) -> Option<T> {
        self.0
            .iter()
            .rev()
            .filter(|rule| rule.matches(app_id, title))
            .find_map(setting)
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
              {'app-id': <'a'>, 'open-maximized': <'true'>},
              {'app-id': <'a'>, 'default-column-width': <0.5>, 'open-fullscreen': <1>},
              {'app-id': <'a'>, 'open-on-workspace': <2>},
              {'app-id': <'a'>, 'open-on-workspace': <' '>},
              {'app-id': <'a'>, 'open-floating': <'yes'>},
              {'app-id': <'a'>, 'open-on-output': <3>},
              {'app-id': <'a'>, 'open-on-output': <'  '>},
              {'app-id': <'a'>, 'default-column-width': <0.25>}]",
        );
        assert_eq!(
            skipped,
            [
                "rule 1: /(/ is not a valid regular expression",
                "rule 2: unknown key app_id",
                "rule 3: app-id is not a string",
                "rule 4: neither app-id nor title is given",
                "rule 5: none of default-column-width, open-maximized, open-fullscreen, \
                 open-floating, open-on-workspace and open-on-output is given",
                "rule 6: default-column-width is not a number from 0 to 1",
                "rule 7: default-column-width is not a number from 0 to 1",
                "rule 8: open-maximized is not a boolean",
                "rule 9: open-fullscreen is not a boolean",
                "rule 10: open-on-workspace is not a workspace name",
                "rule 11: open-on-workspace is not a workspace name",
                "rule 12: open-floating is not a boolean",
                "rule 13: open-on-output is not an output name",
                "rule 14: open-on-output is not an output name",
            ]
        );
        assert_eq!(rules.default_column_width(Some("a"), ""), Some(0.25));
        assert!(!rules.open_maximized(Some("a"), ""));
        assert!(!rules.open_fullscreen(Some("a"), ""));
        assert!(!rules.open_floating(Some("a"), ""));
        assert_eq!(rules.open_on_workspace(Some("a"), ""), None);
        assert_eq!(rules.open_on_output(Some("a"), ""), None);
    }

    #[test]
    fn window_rules_resolve_each_setting_from_the_last_rule_that_sets_it() {
        let rules = valid(
            "[{'title': <'/./'>, 'open-fullscreen': <true>},
              {'app-id': <'term'>, 'default-column-width': <0.25>, 'open-maximized': <false>},
              {'app-id': <'term'>, 'open-maximized': <true>},
              {'title': <'logs'>, 'open-maximized': <false>, 'open-fullscreen': <false>}]",
        );
        let settings = |app_id, title| {
            (
                rules.default_column_width(Some(app_id), title),
                rules.open_maximized(Some(app_id), title),
                rules.open_fullscreen(Some(app_id), title),
            )
        };
        assert_eq!(settings("term", "sh"), (Some(0.25), true, true));
        assert_eq!(settings("term", "logs"), (Some(0.25), false, false));
        assert_eq!(settings("web", "Mail"), (None, false, true));
        assert_eq!(settings("web", ""), (None, false, false));
    }

    #[test]
    fn window_rules_name_a_workspace_independently_of_the_other_settings() {
        let rules = valid(
            "[{'title': <'/Inbox/'>, 'open-on-workspace': <' Mail '>, 'open-maximized': <true>},
              {'app-id': <'web'>, 'open-on-workspace': <'Web'>},
              {'app-id': <'web'>, 'default-column-width': <0.5>, 'open-maximized': <false>}]",
        );
        let workspace = |app_id, title| rules.open_on_workspace(app_id, title);
        assert_eq!(workspace(None, "Inbox (3)"), Some("Mail"), "trimmed");
        assert_eq!(workspace(Some("web"), "Inbox"), Some("Web"));
        assert_eq!(workspace(Some("term"), "sh"), None);
        assert!(rules.open_maximized(Some("term"), "Inbox"));
        assert!(!rules.open_maximized(Some("web"), "Inbox"));
        assert_eq!(rules.default_column_width(Some("web"), "Inbox"), Some(0.5));
    }

    #[test]
    fn window_rules_name_an_output_independently_of_the_other_settings() {
        let rules = valid(
            "[{'title': <'/Inbox/'>, 'open-on-output': <' DP-2 '>, 'open-maximized': <true>},
              {'app-id': <'web'>, 'open-on-output': <'HDMI-A-1'>},
              {'app-id': <'web'>, 'default-column-width': <0.5>, 'open-maximized': <false>}]",
        );
        let output = |app_id, title| rules.open_on_output(app_id, title);
        assert_eq!(output(None, "Inbox (3)"), Some("DP-2"), "trimmed");
        assert_eq!(output(Some("web"), "Inbox"), Some("HDMI-A-1"), "last match");
        assert_eq!(output(Some("term"), "sh"), None);
        assert!(rules.open_maximized(Some("term"), "Inbox"));
        assert!(!rules.open_maximized(Some("web"), "Inbox"));
        assert_eq!(rules.default_column_width(Some("web"), "Inbox"), Some(0.5));
        assert_eq!(rules.open_on_workspace(Some("web"), "Inbox"), None);
    }

    #[test]
    fn window_rules_open_floating_by_the_last_match_independently() {
        let rules = valid(
            "[{'app-id': <'calc'>, 'open-floating': <true>},
              {'title': <'/History/'>, 'open-floating': <false>, 'open-maximized': <true>},
              {'app-id': <'calc'>, 'default-column-width': <0.25>}]",
        );
        assert!(rules.open_floating(Some("calc"), "Calculator"));
        assert!(!rules.open_floating(Some("calc"), "History"));
        assert!(!rules.open_floating(Some("web"), "Calculator"));
        assert!(!rules.open_floating(None, ""));
        assert!(!rules.open_maximized(Some("calc"), "Calculator"));
        assert!(rules.open_maximized(Some("calc"), "History"));
        assert!(!rules.open_fullscreen(Some("calc"), "Calculator"));
        assert_eq!(rules.open_on_workspace(Some("calc"), ""), None);
        let width = rules.default_column_width(Some("calc"), "Calculator");
        assert_eq!(width, Some(0.25));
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
