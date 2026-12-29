pub const MAX_TEXT_CHARS: usize = 20_000;

pub fn first_text(sources: &[&dyn Fn() -> Option<String>]) -> Option<String> {
    sources.iter().find_map(|source| clean(source()?))
}

pub fn clean(text: String) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_TEXT_CHARS).collect())
}

pub fn join_paragraphs(parts: impl IntoIterator<Item = String>) -> Option<String> {
    let mut seen = Vec::new();
    for part in parts {
        let part = part.trim().to_owned();
        if !part.is_empty() && !seen.contains(&part) {
            seen.push(part);
        }
    }
    clean(seen.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn the_selection_wins_and_the_focused_text_is_not_asked() {
        let asked = Cell::new(false);
        let focused = || {
            asked.set(true);
            Some("focused".to_owned())
        };
        let selected = || Some("  picked  ".to_owned());
        assert_eq!(
            first_text(&[&selected, &focused]).as_deref(),
            Some("picked")
        );
        assert!(!asked.get());
    }

    #[test]
    fn blank_or_missing_selections_fall_back_to_the_focused_text() {
        let blank = || Some(" \n".to_owned());
        let none = || None;
        let focused = || Some("focused".to_owned());
        assert_eq!(
            first_text(&[&blank, &none, &focused]).as_deref(),
            Some("focused")
        );
        assert_eq!(first_text(&[&blank, &none]), None);
    }

    #[test]
    fn window_text_drops_blanks_and_repeats_and_is_capped() {
        let parts = ["Title", "", "Body", "Title"].map(String::from);
        assert_eq!(join_paragraphs(parts).as_deref(), Some("Title\n\nBody"));
        let long = "a".repeat(MAX_TEXT_CHARS + 10);
        assert_eq!(clean(long).unwrap().chars().count(), MAX_TEXT_CHARS);
    }
}
