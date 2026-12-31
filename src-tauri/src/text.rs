//! Small text helpers.

/// The first `max` characters of `text`, with an ellipsis when something was left out.
pub(crate) fn truncate(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::truncate;

    #[test]
    fn counts_characters_and_marks_what_was_cut() {
        assert_eq!(truncate("añadir", 6), "añadir");
        assert_eq!(truncate("añadir", 2), "añ…");
        assert_eq!(truncate("", 0), "");
        assert_eq!(truncate("é", 0), "…");
    }
}
