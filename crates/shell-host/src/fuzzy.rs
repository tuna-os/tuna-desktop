//! Fuzzy application search scoring.
//!
//! Ported from the Fuzzy Application Search GNOME Shell extension
//! (`fuzzy-application-search@mkhl.codeberg.page`, v3, `scoring.js`,
//! <https://codeberg.org/mkhl/gnome-shell-extension-fuzzy-application-search>,
//! licence 0BSD), which Bluefin Dakota enables by default; see
//! docs/extension-ports.md. That scorer is itself inspired by the
//! TextMate ranker (`Frameworks/text/src/ranker.cc`).
//!
//! [`score`] is 1 for an exact match, 0 when the query's characters do
//! not all appear in order, and otherwise rewards few, long runs that
//! start words or capitals and sit early in the text. [`app_score`]
//! weighs the app's name at 1.0 and each keyword at 0.9, as the
//! extension does.

use std::collections::BTreeSet;

/// The extension's weight for a match on the app's name.
pub const NAME_WEIGHT: f64 = 1.0;
/// The extension's weight for a match on one of the app's keywords.
pub const KEYWORD_WEIGHT: f64 = 0.9;

/// The best weighted score of `query` against `name` and `keywords`.
pub fn app_score(query: &str, name: &str, keywords: &[String]) -> f64 {
    keywords
        .iter()
        .map(|k| score(query, k) * KEYWORD_WEIGHT)
        .fold(score(query, name) * NAME_WEIGHT, f64::max)
}

/// The score of `query` against `text`, in `[0, 1]`.
pub fn score(query: &str, text: &str) -> f64 {
    if query == text {
        return 1.0;
    }
    let q: Vec<char> = query.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (n, m) = (q.len(), t.len());
    if n == 0 || n > m {
        return 0.0;
    }
    // Roughly approximate the score for huge arguments.
    if n > 255 || m > 255 || n * m > 255 * 30 {
        return if is_subset(&q, &t) {
            n as f64 / m as f64
        } else {
            0.0
        };
    }
    score_matrix(&q, &t)
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Whether `text` contains all of `query`, in order, ignoring case.
fn is_subset(query: &[char], text: &[char]) -> bool {
    let mut rest = text.iter().map(|c| lower(*c));
    query.iter().all(|q| rest.by_ref().any(|t| t == lower(*q)))
}

/// Characters that count as part of a word: letters, numbers and
/// connector punctuation.
fn letter_like(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(
            c,
            '_' | '\u{203F}' | '\u{2040}' | '\u{2054}' | '\u{FE33}' | '\u{FE34}' | '\u{FE4D}'
                ..='\u{FE4F}' | '\u{FF3F}'
        )
}

/// Indices of word starts and capital letters.
fn capital_indexes(text: &[char]) -> BTreeSet<usize> {
    let mut indexes = BTreeSet::new();
    let mut new_word = true;
    for (i, c) in text.iter().enumerate() {
        if (new_word && letter_like(*c)) || c.is_uppercase() {
            indexes.insert(i);
        }
        new_word = !letter_like(*c);
    }
    indexes
}

fn score_matrix(query: &[char], text: &[char]) -> f64 {
    let (n, m) = (query.len(), text.len());
    let nq: Vec<char> = query.iter().map(|c| lower(*c)).collect();
    let nt: Vec<char> = text.iter().map(|c| lower(*c)).collect();
    let mut matrix = vec![vec![0u16; m]; n];
    let mut first = vec![m; n];
    let mut last = vec![0usize; n];
    let capitals = capital_indexes(text);

    // Fill matches.
    for i in 0..n {
        let mut found = false;
        let start = if i == 0 { 0 } else { first[i - 1] + 1 };
        for j in start..m {
            if nq[i] == nt[j] {
                matrix[i][j] = 1;
                if !found {
                    first[i] = j;
                }
                last[i] = j + 1;
                found = true;
            }
        }
        if !found {
            return 0.0;
        }
    }

    // Restrict last matches.
    for i in (1..n).rev() {
        let mut bound = last[i] - 1;
        if bound < last[i - 1] {
            while bound >= 1 && matrix[i - 1][bound - 1] == 0 {
                bound -= 1;
            }
            last[i - 1] = bound;
        }
    }

    // Fill match lengths.
    for i in (1..n).rev() {
        for j in first[i]..last[i] {
            if j >= 1 && matrix[i][j] != 0 && matrix[i - 1][j - 1] != 0 {
                matrix[i - 1][j - 1] = matrix[i][j] + 1;
            }
        }
    }

    // Greedy walk.
    let mut capitals_touched = 0usize;
    let mut substrings = 0usize;
    let mut prefix_length = 0usize;
    let mut i = 0;
    while i < n {
        let mut best_j = 0usize;
        let mut best_len = 0u16;
        let row = &matrix[i];
        for (j, &run) in row.iter().enumerate().take(last[i]).skip(first[i]) {
            if run != 0 && capitals.contains(&j) {
                best_j = j;
                best_len = run;
                for k in j..j + best_len as usize {
                    if capitals.contains(&k) {
                        capitals_touched += 1;
                    }
                }
            } else if best_len < run {
                best_j = j;
                best_len = run;
            }
        }
        if i == 0 {
            prefix_length = best_j;
        }
        let mut length = 0u16;
        let mut found_capital = false;
        while length < best_len && !found_capital {
            i += 1;
            length += 1;
            if i == n {
                break;
            }
            first[i] = first[i].max(best_j + length as usize);
            if length < best_len && n < 4 {
                if capitals.contains(&first[i]) {
                    continue;
                }
                found_capital |=
                    (first[i]..last[i]).any(|j| matrix[i][j] != 0 && capitals.contains(&j));
            }
        }
        if best_len == 0 {
            // Unreachable for a complete match matrix; never loop.
            i += 1;
        }
        substrings += 1;
    }

    // Calculate the score.
    let (nf, mf) = (n as f64, m as f64);
    let denom = nf * (nf + 1.0) + 1.0;
    let subtract = if n == capitals_touched {
        1.0
    } else {
        substrings as f64 * nf + (nf - capitals_touched as f64)
    };
    let mut score = (denom - subtract) / denom;
    score += (mf - prefix_length as f64) / mf / (2.0 * denom);
    if !capitals.is_empty() {
        score += capitals_touched as f64 / capitals.len() as f64 / (4.0 * denom);
    }
    score += nf / mf / (8.0 * denom);
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_missing() {
        assert_eq!(score("firefox", "firefox"), 1.0);
        assert_eq!(score("xyz", "Firefox"), 0.0);
        assert_eq!(score("firefoxes", "Firefox"), 0.0);
        assert_eq!(score("", "Firefox"), 0.0);
    }

    #[test]
    fn subsequences_match_in_order_only() {
        assert!(score("fx", "Firefox") > 0.0);
        assert!(score("gnmset", "GNOME Settings") > 0.0);
        assert_eq!(score("xf", "Firefox"), 0.0);
    }

    #[test]
    fn word_starts_and_prefixes_score_higher() {
        // "ts" on Text Settings' word starts beats a mid-word "ts".
        assert!(score("ts", "Text Settings") > score("ts", "Cuts"));
        // A prefix beats the same letters later on.
        assert!(score("fire", "Firefox") > score("fire", "Campfire"));
        // One contiguous run beats a scattered one.
        assert!(score("term", "Terminal") > score("term", "The Rhythm"));
    }

    #[test]
    fn scores_stay_in_range() {
        for (q, t) in [
            ("a", "a"),
            ("ab", "aXb"),
            ("ff", "Firefox"),
            ("set", "Settings"),
            ("ü", "Über"),
            ("-", "--"),
        ] {
            let s = score(q, t);
            assert!((0.0..=1.0).contains(&s), "{q} {t} {s}");
        }
    }

    #[test]
    fn huge_inputs_use_the_subset_approximation() {
        let text = "a".repeat(300) + "z";
        assert!((score("az", &text) - 2.0 / 301.0).abs() < 1e-9);
        assert_eq!(score("za", &text), 0.0);
    }

    #[test]
    fn keywords_weigh_less_than_names() {
        // The same text scores 0.9 times as much as a keyword.
        let on_name = app_score("brw", "Browser", &[]);
        let on_keyword = app_score("brw", "Other", &["Browser".to_string()]);
        assert!(on_name > on_keyword && on_keyword > 0.0);
        assert!((on_keyword - 0.9 * on_name).abs() < 1e-12);
        assert_eq!(app_score("zzz", "Firefox", &["web".to_string()]), 0.0);
    }
}
