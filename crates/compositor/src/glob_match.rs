//! GLib's `GPatternSpec` glob over the whole string.
//!
//! Shared by the XWayland grab access rules and the scratch
//! overlay-window rules, so it lives outside the `xwayland`-gated
//! modules: both the grab rules and the scratch rules match app ids and
//! titles with the same globs, and the scratch rules must compile when
//! the compositor is built without default features.

/// GLib's `GPatternSpec` over the whole string: `*` matches any run of
/// characters (none included), `?` exactly one character, everything
/// else itself; there is no escape.
pub fn pattern_matches(pattern: &str, string: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let string: Vec<char> = string.chars().collect();
    let (mut p, mut s) = (0, 0);
    // The latest `*` and the string position it currently covers up to.
    let mut star: Option<(usize, usize)> = None;
    while s < string.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, s));
                p += 1;
            }
            Some(&c) if c == '?' || c == string[s] => {
                p += 1;
                s += 1;
            }
            _ => match star {
                // Let the last `*` take one more character and retry.
                Some((star_p, star_s)) => {
                    star = Some((star_p, star_s + 1));
                    p = star_p + 1;
                    s = star_s + 1;
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpatternspec_globs_match_the_whole_string() {
        assert!(pattern_matches("Xephyr", "Xephyr"));
        assert!(!pattern_matches("Xephyr", "xephyr"), "case-sensitive");
        assert!(!pattern_matches("virt", "virt-viewer"), "whole string only");
        assert!(pattern_matches("virt-*", "virt-viewer"));
        assert!(pattern_matches("*viewer", "remote-viewer"));
        assert!(pattern_matches("*", ""));
        assert!(pattern_matches("**", "anything"));
        assert!(pattern_matches("v?ncviewer", "vincviewer"));
        assert!(
            !pattern_matches("v?ncviewer", "vncviewer"),
            "? is one character"
        );
        assert!(pattern_matches("?", "é"), "? is one UTF-8 character");
        assert!(pattern_matches("a*b*c", "aXXbYYbc"));
        assert!(!pattern_matches("a*b*c", "aXXbYYb"));
        assert!(pattern_matches("", ""));
        assert!(!pattern_matches("", "x"));
    }
}
