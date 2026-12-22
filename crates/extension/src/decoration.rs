//! Decorating shell-owned controls (`decorate-shell`).
//!
//! An extension may add a *tone* and a *badge* to a control the shell
//! owns and draws, and nothing else: it cannot change the control's
//! label, icon, action or accessible name. The shell renders the
//! decoration and appends the extension's name to the control's
//! accessible description ("marked by Power Status").
//!
//! The anchors are a short, shell-owned allowlist ([`Anchor::ALL`]).
//! Adding one needs its own issue and a `docs/security-model.md` entry
//! approved by a maintainer. There is one decoration per anchor: the
//! most recently enabled extension wins ([`resolve`]). Decorations are
//! never drawn on the lock screen or the greeter, which do not host
//! these controls.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// A shell-owned control an extension may decorate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Anchor {
    /// The battery/power button leading the Quick Settings system row.
    QuickSettingsPower,
}

impl Anchor {
    pub const ALL: [Anchor; 1] = [Anchor::QuickSettingsPower];

    pub fn as_str(self) -> &'static str {
        match self {
            Anchor::QuickSettingsPower => "quick-settings-power",
        }
    }

    /// What the control is called, for the enable-time prompt and the
    /// Extensions window.
    pub fn label(self) -> &'static str {
        match self {
            Anchor::QuickSettingsPower => "Quick Settings power button",
        }
    }

    pub fn parse(name: &str) -> Option<Anchor> {
        Anchor::ALL.into_iter().find(|a| a.as_str() == name)
    }
}

impl fmt::Display for Anchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The tones the shell offers (accent, warning, error). An extension
/// chooses a name; the shell chooses the colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tone {
    Accent,
    Warning,
    Error,
}

impl Tone {
    pub const ALL: [Tone; 3] = [Tone::Accent, Tone::Warning, Tone::Error];

    pub fn as_str(self) -> &'static str {
        match self {
            Tone::Accent => "accent",
            Tone::Warning => "warning",
            Tone::Error => "error",
        }
    }

    pub fn parse(name: &str) -> Option<Tone> {
        Tone::ALL.into_iter().find(|t| t.as_str() == name)
    }
}

/// The largest count a badge shows: two digits.
pub const MAX_BADGE_COUNT: u8 = 99;

/// A dot, or a count of one or two digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Badge {
    Dot,
    Count(u8),
}

impl Badge {
    /// Read the wire value: the string `"dot"` or an integer 1..=99.
    pub fn from_wire(value: &serde_json::Value) -> Result<Badge, String> {
        match value {
            serde_json::Value::String(s) if s == "dot" => Ok(Badge::Dot),
            serde_json::Value::Number(n) => match n.as_u64() {
                Some(n @ 1..=99) => Ok(Badge::Count(n as u8)),
                _ => Err(format!("a badge count is 1 to {MAX_BADGE_COUNT}")),
            },
            _ => Err("badge must be \"dot\" or a count".into()),
        }
    }

    /// The text drawn in the badge; empty for a dot.
    pub fn text(self) -> String {
        match self {
            Badge::Dot => String::new(),
            Badge::Count(n) => n.to_string(),
        }
    }
}

/// One extension's claim on an anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub extension_id: String,
    /// The manifest's display name, shown to the user.
    pub extension_name: String,
    /// Orders enabling: a larger number was enabled later.
    pub enabled_seq: u64,
    pub tone: Tone,
    pub badge: Option<Badge>,
}

impl Claim {
    /// The control's accessible description: always names the extension.
    pub fn description(&self) -> String {
        match self.badge {
            Some(Badge::Count(n)) => {
                format!("marked by {}, count {n}", self.extension_name)
            }
            _ => format!("marked by {}", self.extension_name),
        }
    }
}

/// One decoration per anchor: the most recently enabled extension
/// wins. `claims` pairs each anchor with a claim; ties on the enable
/// order (which the shell never makes) break toward the larger id so
/// the answer never depends on iteration order.
pub fn resolve(claims: impl IntoIterator<Item = (Anchor, Claim)>) -> BTreeMap<Anchor, Claim> {
    let mut owners: BTreeMap<Anchor, Claim> = BTreeMap::new();
    for (anchor, claim) in claims {
        let wins = match owners.get(&anchor) {
            None => true,
            Some(cur) => {
                (claim.enabled_seq, &claim.extension_id) > (cur.enabled_seq, &cur.extension_id)
            }
        };
        if wins {
            owners.insert(anchor, claim);
        }
    }
    owners
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claim(id: &str, seq: u64, tone: Tone) -> Claim {
        Claim {
            extension_id: id.into(),
            extension_name: format!("Ext {id}"),
            enabled_seq: seq,
            tone,
            badge: None,
        }
    }

    #[test]
    fn the_allowlist_is_one_anchor_and_clock_is_not_on_it() {
        assert_eq!(Anchor::ALL, [Anchor::QuickSettingsPower]);
        assert_eq!(
            Anchor::parse("quick-settings-power"),
            Some(Anchor::QuickSettingsPower)
        );
        for name in [
            "clock",
            "lock-screen",
            "greeter",
            "",
            "Quick-Settings-Power",
        ] {
            assert_eq!(Anchor::parse(name), None, "{name}");
        }
    }

    #[test]
    fn tones_are_accent_warning_error_only() {
        for t in Tone::ALL {
            assert_eq!(Tone::parse(t.as_str()), Some(t));
        }
        for name in ["red", "success", "#ff0000", ""] {
            assert_eq!(Tone::parse(name), None, "{name}");
        }
    }

    #[test]
    fn badges_are_a_dot_or_at_most_two_digits() {
        assert_eq!(Badge::from_wire(&json!("dot")), Ok(Badge::Dot));
        assert_eq!(Badge::from_wire(&json!(7)), Ok(Badge::Count(7)));
        assert_eq!(Badge::from_wire(&json!(99)), Ok(Badge::Count(99)));
        for bad in [
            json!(0),
            json!(100),
            json!(-1),
            json!(1.5),
            json!("12"),
            json!("many"),
            json!(null),
            json!([1]),
        ] {
            assert!(Badge::from_wire(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_description_always_names_the_extension() {
        let mut c = claim("a", 1, Tone::Accent);
        assert_eq!(c.description(), "marked by Ext a");
        c.badge = Some(Badge::Dot);
        assert_eq!(c.description(), "marked by Ext a");
        c.badge = Some(Badge::Count(3));
        assert_eq!(c.description(), "marked by Ext a, count 3");
    }

    #[test]
    fn the_most_recently_enabled_extension_owns_the_anchor() {
        let a = Anchor::QuickSettingsPower;
        for order in [[("x", 1), ("y", 2)], [("y", 2), ("x", 1)]] {
            let owners = resolve(order.map(|(id, seq)| (a, claim(id, seq, Tone::Warning))));
            assert_eq!(owners[&a].extension_id, "y");
        }
        // Dropping the winner hands the anchor back.
        let owners = resolve([(a, claim("x", 1, Tone::Error))]);
        assert_eq!(owners[&a].extension_id, "x");
        assert!(resolve([]).is_empty());
    }
}
