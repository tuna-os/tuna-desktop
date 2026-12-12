//! Configurable niri layout options for scroll mode (`org.tuna.shell.strip`, #1671).
//!
//! Mirrors niri 26.04's `layout { ... }` and `focus-follows-mouse
//! max-scroll-amount` options:
//! - `center-focused-column` (`never`, `always`, `on-overflow`) and
//!   `always-center-single-column`
//! - `preset-column-widths` and `default-column-width` (including `{}` /
//!   `auto`, where the client chooses its own width)
//! - `gaps` (default 16 logical pixels)
//! - `focus-follows-mouse-max-scroll-amount` (percentage of the work-area
//!   width, or unlimited when empty)

/// Default gap between strip columns, tiles, and screen edges (logical pixels).
pub const DEFAULT_STRIP_GAP: i32 = 16;
/// Maximum allowed `gaps` value (matches `org.tuna.shell.strip gaps` range).
pub const MAX_STRIP_GAP: i32 = 200;
/// Default column width presets as work-area proportions (niri defaults).
pub const DEFAULT_PRESET_PROPORTIONS: [f64; 3] = [1.0 / 3.0, 0.5, 2.0 / 3.0];

/// When scroll mode centers the focused column (`org.tuna.shell.strip
/// center-focused-column`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CenterFocusedColumn {
    /// Scroll only as far as needed to show the focused column whole (default).
    #[default]
    Never,
    /// Always center the focused column horizontally in the work area.
    Always,
    /// Center the focused column only when it does not fit together with
    /// the previously focused column.
    OnOverflow,
}

impl CenterFocusedColumn {
    /// Parse a GSettings enum nick; unknown values fall back to `Never`.
    pub fn from_nick(nick: &str) -> Self {
        match nick {
            "always" => Self::Always,
            "on-overflow" => Self::OnOverflow,
            _ => Self::Never,
        }
    }

    /// Canonical GSettings nick.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Always => "always",
            Self::OnOverflow => "on-overflow",
        }
    }
}

/// One column width specification (`proportion` of work area or `fixed` pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WidthSpec {
    /// Fraction of the work area width using niri's gaps-twice formula.
    Proportion(f64),
    /// Fixed width in logical pixels.
    Fixed(i32),
}

impl WidthSpec {
    /// Parse a single width string (`"proportion 0.5"`, `"0.5"`, `"1/3"`,
    /// `"50%"`, `"fixed 800"`, `"800px"`).
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        let lower = s.to_ascii_lowercase();
        if let Some(rest) = strip_keyword(&lower, "proportion") {
            return parse_proportion(rest).map(Self::Proportion);
        }
        if let Some(rest) = strip_keyword(&lower, "fixed") {
            let num = rest.strip_suffix("px").unwrap_or(rest).trim();
            return parse_fixed_px(num).map(Self::Fixed);
        }
        if let Some(num) = lower.strip_suffix("px") {
            return parse_fixed_px(num.trim()).map(Self::Fixed);
        }
        parse_proportion(&lower).map(Self::Proportion)
    }

    /// Resolve to logical pixels for `work_w` and `gap`.
    pub fn resolve(self, work_w: i32, gap: i32) -> i32 {
        match self {
            Self::Proportion(proportion) => {
                (((work_w - gap) as f64 * proportion) as i32 - gap).max(1)
            }
            Self::Fixed(px) => px.clamp(1, work_w.saturating_mul(4).max(1)),
        }
    }

    /// Canonical string representation for diagnostics/state snapshots.
    pub fn describe(self) -> String {
        match self {
            Self::Proportion(p) => format!("proportion {p}"),
            Self::Fixed(px) => format!("fixed {px}"),
        }
    }
}

/// Default width of a newly opened column (`org.tuna.shell.strip default-column-width`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DefaultColumnWidth {
    /// Explicit proportion or fixed width (default: `proportion 0.5`).
    Width(WidthSpec),
    /// `{}` in niri: let the client choose its own width (`configure(0, h)`).
    Auto,
}

impl Default for DefaultColumnWidth {
    fn default() -> Self {
        Self::Width(WidthSpec::Proportion(0.5))
    }
}

impl DefaultColumnWidth {
    /// Parse `default-column-width` (`""`, `"{}"`, `"auto"`, `"window"`, or a [`WidthSpec`]).
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.is_empty()
            || s == "{}"
            || s.eq_ignore_ascii_case("auto")
            || s.eq_ignore_ascii_case("window")
        {
            return Some(Self::Auto);
        }
        WidthSpec::parse(s).map(Self::Width)
    }

    /// Canonical string representation for diagnostics/state snapshots.
    pub fn describe(self) -> String {
        match self {
            Self::Width(spec) => spec.describe(),
            Self::Auto => "auto".to_owned(),
        }
    }
}

/// Default width presets (`1/3`, `1/2`, `2/3`).
pub fn default_preset_widths() -> Vec<WidthSpec> {
    DEFAULT_PRESET_PROPORTIONS
        .into_iter()
        .map(WidthSpec::Proportion)
        .collect()
}

/// Parse `preset-column-widths`, skipping invalid entries and falling back to
/// the defaults when none are valid.
pub fn parse_preset_widths(entries: &[String]) -> Vec<WidthSpec> {
    let parsed: Vec<WidthSpec> = entries.iter().filter_map(|s| WidthSpec::parse(s)).collect();
    if parsed.is_empty() {
        default_preset_widths()
    } else {
        parsed
    }
}

/// Parse `focus-follows-mouse-max-scroll-amount`:
/// - `""`, `"none"`, `"unlimited"` -> `Some(None)` (no scroll limit)
/// - `"0%"`..=`"100%"` or `"0"`..=`"100"` -> `Some(Some(percent))`
/// - anything else -> `None` (invalid)
pub fn parse_max_scroll_amount(raw: &str) -> Option<Option<f64>> {
    let s = raw.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("unlimited") {
        return Some(None);
    }
    let num = s.strip_suffix('%').unwrap_or(s).trim();
    let pct: f64 = num.parse().ok()?;
    if pct.is_finite() && (0.0..=100.0).contains(&pct) {
        Some(Some(pct))
    } else {
        None
    }
}

/// Complete live layout configuration for scroll mode.
#[derive(Debug, Clone, PartialEq)]
pub struct StripLayoutConfig {
    pub center_focused_column: CenterFocusedColumn,
    pub always_center_single_column: bool,
    pub preset_widths: Vec<WidthSpec>,
    pub default_width: DefaultColumnWidth,
    pub gaps: i32,
    /// `None` means no scroll limit; `Some(pct)` limits pointer-hover focus
    /// changes to scrolls of at most `pct`% of the work-area width.
    pub focus_follows_mouse_max_scroll_percent: Option<f64>,
}

impl Default for StripLayoutConfig {
    fn default() -> Self {
        Self {
            center_focused_column: CenterFocusedColumn::Never,
            always_center_single_column: false,
            preset_widths: default_preset_widths(),
            default_width: DefaultColumnWidth::default(),
            gaps: DEFAULT_STRIP_GAP,
            focus_follows_mouse_max_scroll_percent: None,
        }
    }
}

impl StripLayoutConfig {
    /// Build from a completed `org.tuna.shell.strip` read, falling back to
    /// niri defaults for any key absent in an older schema or unparsable.
    pub(crate) fn from_raw(raw: &crate::wm_preferences::RawStripSettings) -> Self {
        Self {
            center_focused_column: raw
                .center_focused_column
                .as_deref()
                .map(CenterFocusedColumn::from_nick)
                .unwrap_or_default(),
            always_center_single_column: raw.always_center_single_column.unwrap_or(false),
            preset_widths: raw
                .preset_column_widths
                .as_deref()
                .map(parse_preset_widths)
                .unwrap_or_else(default_preset_widths),
            default_width: raw
                .default_column_width
                .as_deref()
                .and_then(DefaultColumnWidth::parse)
                .unwrap_or_default(),
            gaps: raw
                .gaps
                .unwrap_or(DEFAULT_STRIP_GAP)
                .clamp(0, MAX_STRIP_GAP),
            focus_follows_mouse_max_scroll_percent: raw
                .focus_follows_mouse_max_scroll_amount
                .as_deref()
                .and_then(parse_max_scroll_amount)
                .flatten(),
        }
    }
}

fn strip_keyword<'a>(s: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(keyword)?;
    let first = rest.chars().next()?;
    if first.is_whitespace() {
        Some(rest.trim())
    } else {
        None
    }
}

fn parse_fixed_px(s: &str) -> Option<i32> {
    let px: i32 = s.parse().ok()?;
    (1..=100_000).contains(&px).then_some(px)
}

fn parse_proportion(s: &str) -> Option<f64> {
    let s = s.trim();
    let val = if let Some(pct) = s.strip_suffix('%') {
        pct.trim().parse::<f64>().ok()? / 100.0
    } else if let Some((num, den)) = s.split_once('/') {
        let n = num.trim().parse::<f64>().ok()?;
        let d = den.trim().parse::<f64>().ok()?;
        if !n.is_finite() || !d.is_finite() || n <= 0.0 || d <= 0.0 {
            return None;
        }
        n / d
    } else {
        s.parse::<f64>().ok()?
    };
    if val.is_finite() && val > 0.0 && val <= 4.0 {
        Some(val)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_spec_parses_proportions_fractions_percentages_and_fixed() {
        assert_eq!(
            WidthSpec::parse("proportion 0.5"),
            Some(WidthSpec::Proportion(0.5))
        );
        assert_eq!(WidthSpec::parse("0.25"), Some(WidthSpec::Proportion(0.25)));
        assert_eq!(WidthSpec::parse("50%"), Some(WidthSpec::Proportion(0.5)));
        assert_eq!(
            WidthSpec::parse("1/3"),
            Some(WidthSpec::Proportion(1.0 / 3.0))
        );
        assert_eq!(WidthSpec::parse("fixed 800"), Some(WidthSpec::Fixed(800)));
        assert_eq!(WidthSpec::parse("900px"), Some(WidthSpec::Fixed(900)));
        assert_eq!(WidthSpec::parse("fixed 640px"), Some(WidthSpec::Fixed(640)));
        // Invalid values are rejected.
        assert_eq!(WidthSpec::parse(""), None);
        assert_eq!(WidthSpec::parse("0"), None);
        assert_eq!(WidthSpec::parse("-0.5"), None);
        assert_eq!(WidthSpec::parse("NaN"), None);
        assert_eq!(WidthSpec::parse("fixed 0"), None);
        assert_eq!(WidthSpec::parse("1/0"), None);
        assert_eq!(WidthSpec::parse("proportionbogus"), None);
    }

    #[test]
    fn default_column_width_parses_auto_and_explicit_specs() {
        assert_eq!(
            DefaultColumnWidth::parse(""),
            Some(DefaultColumnWidth::Auto)
        );
        assert_eq!(
            DefaultColumnWidth::parse("{}"),
            Some(DefaultColumnWidth::Auto)
        );
        assert_eq!(
            DefaultColumnWidth::parse("auto"),
            Some(DefaultColumnWidth::Auto)
        );
        assert_eq!(
            DefaultColumnWidth::parse("window"),
            Some(DefaultColumnWidth::Auto)
        );
        assert_eq!(
            DefaultColumnWidth::parse("proportion 0.666667"),
            Some(DefaultColumnWidth::Width(WidthSpec::Proportion(0.666667)))
        );
        assert_eq!(
            DefaultColumnWidth::parse("fixed 500"),
            Some(DefaultColumnWidth::Width(WidthSpec::Fixed(500)))
        );
        assert_eq!(DefaultColumnWidth::parse("not-a-width"), None);
    }

    #[test]
    fn preset_widths_skip_invalid_and_fallback_when_empty() {
        let parsed = parse_preset_widths(&[
            "proportion 0.25".to_owned(),
            "bogus".to_owned(),
            "fixed 700".to_owned(),
        ]);
        assert_eq!(
            parsed,
            vec![WidthSpec::Proportion(0.25), WidthSpec::Fixed(700)]
        );
        assert_eq!(parse_preset_widths(&[]), default_preset_widths());
        assert_eq!(
            parse_preset_widths(&["bad".to_owned()]),
            default_preset_widths()
        );
    }

    #[test]
    fn max_scroll_amount_parses_unlimited_and_percentages() {
        assert_eq!(parse_max_scroll_amount(""), Some(None));
        assert_eq!(parse_max_scroll_amount("unlimited"), Some(None));
        assert_eq!(parse_max_scroll_amount("none"), Some(None));
        assert_eq!(parse_max_scroll_amount("0%"), Some(Some(0.0)));
        assert_eq!(parse_max_scroll_amount("10%"), Some(Some(10.0)));
        assert_eq!(parse_max_scroll_amount("45.5%"), Some(Some(45.5)));
        assert_eq!(parse_max_scroll_amount("100"), Some(Some(100.0)));
        assert_eq!(parse_max_scroll_amount("-1%"), None);
        assert_eq!(parse_max_scroll_amount("120%"), None);
        assert_eq!(parse_max_scroll_amount("bogus"), None);
    }

    #[test]
    fn width_spec_resolve_matches_niri_gaps_twice_formula() {
        assert_eq!(WidthSpec::Proportion(0.5).resolve(1280, 16), 616);
        assert_eq!(WidthSpec::Proportion(0.5).resolve(1280, 8), 628);
        assert_eq!(WidthSpec::Fixed(500).resolve(1280, 16), 500);
    }
}
