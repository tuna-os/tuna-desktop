//! The battery in quick settings and the panel, as GNOME Shell 51's
//! `status/system.js` shows UPower's DisplayDevice:
//!
//! - `PowerToggle` is a pill at the start of the system row with the
//!   battery icon and the percentage as its title (`Intl.NumberFormat`,
//!   style `percent`), and nothing else: no status or time line;
//! - the panel's `Indicator` shows the same icon, with the same title
//!   beside it under `show-battery-percentage`, or `system-shutdown-symbolic`
//!   when there is no battery.
//!
//! The status and the time left, which GNOME Shell leaves to the Power
//! panel, follow the percentage in the panel battery's tooltip and
//! accessible name, worded as GNOME Settings 51's battery row
//! (`cc-battery-row.c`) words them.

use crate::i18n;

/// `UpDeviceState`.
#[cfg(test)]
const UNKNOWN: u32 = 0;
pub const CHARGING: u32 = 1;
pub const DISCHARGING: u32 = 2;
pub const EMPTY: u32 = 3;
pub const FULLY_CHARGED: u32 = 4;
pub const PENDING_CHARGE: u32 = 5;
pub const PENDING_DISCHARGE: u32 = 6;

/// GNOME Settings' gettext domain, for the battery row's wording.
const SETTINGS_DOMAIN: &str = "gnome-control-center-2.0";

/// The DisplayDevice properties the shell shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Battery {
    pub percentage: f64,
    pub state: u32,
    pub time_to_empty: i64,
    pub time_to_full: i64,
    /// `ChargeThresholdEnabled`: charging stops short of full on purpose
    /// (an IdeaPad's conservation mode, a ThinkPad's charge thresholds).
    pub charge_threshold: bool,
}

impl Battery {
    /// PowerToggle's icon: the fill level rounded down to ten,
    /// `-charging` while charging and `-plugged-in` while a charge
    /// threshold holds it; a full battery is `-charged`.
    pub fn icon(&self) -> String {
        let fill = (10.0 * (self.percentage.clamp(0.0, 100.0) / 10.0).floor()) as u32;
        let charging = match self.state {
            CHARGING => "-charging",
            PENDING_CHARGE if self.charge_threshold => "-plugged-in",
            _ => "",
        };
        if self.state == FULLY_CHARGED || (self.state == CHARGING && fill == 100) {
            "battery-level-100-charged-symbolic".to_owned()
        } else {
            format!("battery-level-{fill}{charging}-symbolic")
        }
    }

    /// PowerToggle's title, which the panel label shows too.
    pub fn title(&self) -> String {
        percent(self.percentage, &numeric_locale())
    }

    /// The seconds UPower estimates for this state, if it applies.
    fn estimate(&self) -> i64 {
        match self.state {
            CHARGING => self.time_to_full,
            DISCHARGING | PENDING_DISCHARGE => self.time_to_empty,
            _ => 0,
        }
    }

    /// GNOME Settings' battery row details: the time left while charging
    /// or discharging, else the state.
    pub fn details(&self) -> String {
        let seconds = self.estimate();
        if seconds > 0 {
            let time = time_string(seconds);
            return match self.state {
                CHARGING => fill(&tr("%s until fully charged"), &[Arg::S(&time)]),
                _ if self.percentage < 20.0 => fill(&tr("Caution: %s remaining"), &[Arg::S(&time)]),
                _ => fill(&tr("%s remaining"), &[Arg::S(&time)]),
            };
        }
        match self.state {
            CHARGING => tr("Charging"),
            DISCHARGING | PENDING_DISCHARGE => tr("Discharging"),
            FULLY_CHARGED => tr("Fully charged"),
            PENDING_CHARGE => tr("Not charging"),
            EMPTY => tr("Empty"),
            // UPower has no estimate yet; GNOME Settings prints its error.
            _ => "Estimating…".to_owned(),
        }
    }

    /// The panel indicator's tooltip and accessible name: the panel may
    /// hide the percentage, so it leads.
    pub fn summary(&self) -> String {
        format!("{} · {}", self.title(), self.details())
    }
}

fn tr(msgid: &str) -> String {
    i18n::dtr(SETTINGS_DOMAIN, msgid)
}

fn ntr(singular: &str, plural: &str, n: u32) -> String {
    i18n::dntr(SETTINGS_DOMAIN, singular, plural, n)
}

/// `get_timestring`: minutes rounded to the nearest, then hours and
/// minutes, each counted in words.
pub fn time_string(seconds: i64) -> String {
    let minutes = ((seconds.max(0) as f64 / 60.0) + 0.5) as u32;
    if minutes == 0 {
        return tr("Unknown time");
    }
    if minutes < 60 {
        return fill(&ntr("%i minute", "%i minutes", minutes), &[Arg::I(minutes)]);
    }
    let (hours, minutes) = (minutes / 60, minutes % 60);
    if minutes == 0 {
        return fill(&ntr("%i hour", "%i hours", hours), &[Arg::I(hours)]);
    }
    fill(
        &tr("%i %s %i %s"),
        &[
            Arg::I(hours),
            Arg::S(&ntr("hour", "hours", hours)),
            Arg::I(minutes),
            Arg::S(&ntr("minute", "minutes", minutes)),
        ],
    )
}

pub enum Arg<'a> {
    I(u32),
    S(&'a str),
}

/// `printf` for the battery row's templates: `%i`, `%d` and `%s` in
/// order, `%N$i`/`%N$s` by position (translations reorder), `%%`.
pub fn fill(template: &str, args: &[Arg]) -> String {
    let mut out = String::new();
    let mut next = 0;
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut digits = String::new();
        while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
            digits.push(*d);
            chars.next();
        }
        let index = if !digits.is_empty() && chars.peek() == Some(&'$') {
            chars.next();
            digits.parse::<usize>().ok().and_then(|n| n.checked_sub(1))
        } else if digits.is_empty() {
            next += 1;
            Some(next - 1)
        } else {
            None
        };
        match chars.next() {
            Some('%') => out.push('%'),
            Some('i' | 'd' | 's') => match index.and_then(|i| args.get(i)) {
                Some(Arg::I(n)) => out.push_str(&n.to_string()),
                Some(Arg::S(s)) => out.push_str(s),
                None => {}
            },
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
}

/// The locale numbers format in: LC_ALL, then LC_NUMERIC, then LANG.
pub fn numeric_locale() -> String {
    ["LC_ALL", "LC_NUMERIC", "LANG"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

/// `Intl.NumberFormat(locale, {style: 'percent'})` of a 0–100 value,
/// rounded to a whole percent. CLDR's percent patterns for the locales
/// that space or lead the sign (checked against ICU 76); the rest are
/// `37%`. Native digits (Arabic, Persian, Bengali, …) are not used.
pub fn percent(percentage: f64, locale: &str) -> String {
    let n = percentage.clamp(0.0, 100.0).round() as u32;
    // "fr_FR.UTF-8@euro" → ("fr", "FR").
    let tag = locale.split(['.', '@']).next().unwrap_or("");
    let mut parts = tag.split(['_', '-']);
    let language = parts.next().unwrap_or("").to_ascii_lowercase();
    let region = parts.next().unwrap_or("").to_ascii_uppercase();
    const NBSP: char = '\u{a0}';
    match (language.as_str(), region.as_str()) {
        ("tr", _) => format!("%{n}"),
        ("eu", _) => format!("%{NBSP}{n}"),
        ("oc", _) => format!("{n}\u{202f}%"),
        // Swiss and Liechtenstein German and Swiss French, and Spanish
        // outside Spain and Equatorial Guinea, write it unspaced.
        ("de", "CH" | "LI") | ("fr", "CH") => format!("{n}%"),
        ("es", region) if !matches!(region, "" | "ES" | "GQ") => format!("{n}%"),
        (
            "de" | "fr" | "es" | "ru" | "be" | "sv" | "nb" | "nn" | "no" | "da" | "fi" | "cs"
            | "sk" | "ca" | "gl" | "ro" | "hr" | "sl" | "lt" | "mk" | "br",
            _,
        ) => format!("{n}{NBSP}%"),
        _ => format!("{n}%"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn battery(percentage: f64, state: u32) -> Battery {
        Battery {
            percentage,
            state,
            ..Default::default()
        }
    }

    #[test]
    fn icons_follow_gnome_51_power_toggle() {
        assert_eq!(
            battery(37.0, DISCHARGING).icon(),
            "battery-level-30-symbolic"
        );
        assert_eq!(
            battery(37.0, CHARGING).icon(),
            "battery-level-30-charging-symbolic"
        );
        // The fill level rounds down: 99.6 % is not yet full.
        assert_eq!(
            battery(99.6, CHARGING).icon(),
            "battery-level-90-charging-symbolic"
        );
        assert_eq!(battery(0.0, EMPTY).icon(), "battery-level-0-symbolic");
        assert_eq!(
            battery(100.0, FULLY_CHARGED).icon(),
            "battery-level-100-charged-symbolic"
        );
        // Adwaita ships no battery-level-100-charging-symbolic.
        assert_eq!(
            battery(100.0, CHARGING).icon(),
            "battery-level-100-charged-symbolic"
        );
        // Held by a charge threshold (IdeaPad conservation mode): plugged
        // in, not charging and not charged.
        let held = Battery {
            charge_threshold: true,
            ..battery(60.0, PENDING_CHARGE)
        };
        assert_eq!(held.icon(), "battery-level-60-plugged-in-symbolic");
        assert_eq!(
            Battery {
                charge_threshold: true,
                ..battery(100.0, PENDING_CHARGE)
            }
            .icon(),
            "battery-level-100-plugged-in-symbolic"
        );
        assert_eq!(
            battery(60.0, PENDING_CHARGE).icon(),
            "battery-level-60-symbolic"
        );
        assert_eq!(battery(54.0, UNKNOWN).icon(), "battery-level-50-symbolic");
        assert_eq!(
            battery(140.0, DISCHARGING).icon(),
            "battery-level-100-symbolic"
        );
    }

    #[test]
    fn the_title_is_the_percentage_as_intl_formats_it() {
        assert_eq!(percent(37.0, "en_US.UTF-8"), "37%");
        assert_eq!(percent(37.4, "C"), "37%");
        assert_eq!(percent(37.5, ""), "38%");
        assert_eq!(percent(100.0, "C.UTF-8"), "100%");
        assert_eq!(percent(-3.0, "en_GB"), "0%");
        assert_eq!(percent(37.0, "de_DE.UTF-8"), "37\u{a0}%");
        assert_eq!(percent(37.0, "fr_FR.UTF-8@euro"), "37\u{a0}%");
        assert_eq!(percent(37.0, "fr_CA"), "37\u{a0}%");
        assert_eq!(percent(37.0, "de_CH.UTF-8"), "37%");
        assert_eq!(percent(37.0, "fr_CH"), "37%");
        assert_eq!(percent(37.0, "es_ES.UTF-8"), "37\u{a0}%");
        assert_eq!(percent(37.0, "es_MX.UTF-8"), "37%");
        assert_eq!(percent(37.0, "sv_SE.UTF-8"), "37\u{a0}%");
        assert_eq!(percent(37.0, "tr_TR.UTF-8"), "%37");
        assert_eq!(percent(37.0, "eu_ES.UTF-8"), "%\u{a0}37");
        assert_eq!(percent(37.0, "it_IT.UTF-8"), "37%");
        assert_eq!(percent(37.0, "he_IL.UTF-8"), "37%");
        assert_eq!(percent(37.0, "ja_JP.UTF-8"), "37%");
    }

    #[test]
    fn times_are_counted_in_words_like_gnome_settings() {
        assert_eq!(time_string(0), "Unknown time");
        assert_eq!(time_string(29), "Unknown time");
        assert_eq!(time_string(30), "1 minute");
        assert_eq!(time_string(1800), "30 minutes");
        assert_eq!(time_string(3600), "1 hour");
        assert_eq!(time_string(7170), "2 hours");
        assert_eq!(time_string(5400), "1 hour 30 minutes");
        assert_eq!(time_string(3660), "1 hour 1 minute");
        assert_eq!(time_string(9000), "2 hours 30 minutes");
    }

    #[test]
    fn details_follow_each_upower_state() {
        let with = |percentage, state, empty, full| Battery {
            percentage,
            state,
            time_to_empty: empty,
            time_to_full: full,
            charge_threshold: false,
        };
        // Discharging with an estimate.
        assert_eq!(
            with(37.0, DISCHARGING, 5400, 0).details(),
            "1 hour 30 minutes remaining"
        );
        assert_eq!(
            with(9.0, DISCHARGING, 1260, 0).details(),
            "Caution: 21 minutes remaining"
        );
        assert_eq!(
            with(40.0, PENDING_DISCHARGE, 600, 0).details(),
            "10 minutes remaining"
        );
        // Charging with an estimate; the other direction's is ignored.
        assert_eq!(
            with(82.0, CHARGING, 5400, 1800).details(),
            "30 minutes until fully charged"
        );
        // No estimate yet.
        assert_eq!(with(82.0, CHARGING, 0, 0).details(), "Charging");
        assert_eq!(with(37.0, DISCHARGING, 0, 1800).details(), "Discharging");
        // Full on AC.
        assert_eq!(with(100.0, FULLY_CHARGED, 0, 0).details(), "Fully charged");
        // Held by a charge threshold: never "Charging".
        assert_eq!(
            with(60.0, PENDING_CHARGE, 0, 3600).details(),
            "Not charging"
        );
        assert_eq!(with(0.0, EMPTY, 0, 0).details(), "Empty");
        // UPower still estimating.
        assert_eq!(with(54.0, UNKNOWN, 0, 0).details(), "Estimating…");
        assert_eq!(with(54.0, UNKNOWN, 120, 120).details(), "Estimating…");
    }

    #[test]
    fn the_panel_summary_leads_with_the_title_once() {
        let b = Battery {
            percentage: 37.0,
            state: DISCHARGING,
            time_to_empty: 5400,
            ..Default::default()
        };
        let summary = b.summary();
        assert!(
            summary.ends_with(" · 1 hour 30 minutes remaining"),
            "{summary}"
        );
        assert_eq!(summary.matches('%').count(), 1, "{summary}");
    }

    #[test]
    fn templates_fill_in_order_and_by_position() {
        let args = [Arg::I(2), Arg::S("hours"), Arg::I(5), Arg::S("minutes")];
        assert_eq!(fill("%i %s %i %s", &args), "2 hours 5 minutes");
        assert_eq!(fill("%2$s %1$i, %4$s %3$i", &args), "hours 2, minutes 5");
        assert_eq!(
            fill("%s until fully charged", &[Arg::S("1 hour")]),
            "1 hour until fully charged"
        );
        assert_eq!(fill("100%% %q", &[]), "100% %q");
    }
}
