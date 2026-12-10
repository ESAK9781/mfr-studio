//! Small text helpers shared by the rule modules (no external crates).

/// Returns `true` when `needle` occurs in `hay` delimited by non-alphanumeric characters
/// (or the string edges). Both strings must already be lower-cased by the caller.
pub(crate) fn contains_phrase(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(pos) = hay[from..].find(needle) {
        let start = from + pos;
        let end = start + needle.len();
        let before_ok = hay[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after_ok = hay[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        // Advance by one char so overlapping candidates are still examined.
        from = start + hay[start..].chars().next().map_or(1, char::len_utf8);
        if from >= hay.len() {
            break;
        }
    }
    false
}

/// Byte spans `(start, end)` of whitespace-separated tokens with surrounding
/// non-alphanumeric punctuation trimmed off. Empty tokens are skipped.
pub(crate) fn trimmed_token_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut tok_start: Option<usize> = None;
    let mut push = |start: usize, end: usize| {
        let raw = &text[start..end];
        let lead = raw.len() - raw.trim_start_matches(|c: char| !c.is_alphanumeric()).len();
        let trimmed = raw.trim_matches(|c: char| !c.is_alphanumeric());
        if !trimmed.is_empty() {
            spans.push((start + lead, start + lead + trimmed.len()));
        }
    };
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            if let Some(s) = tok_start.take() {
                push(s, i);
            }
        } else if tok_start.is_none() {
            tok_start = Some(i);
        }
    }
    if let Some(s) = tok_start {
        push(s, text.len());
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_respects_word_boundaries() {
        assert!(contains_phrase("see a/s for details", "a/s"));
        assert!(contains_phrase("a/s", "a/s"));
        assert!(!contains_phrase("data/sheet", "a/s"));
        assert!(contains_phrase("as stated.", "as stated"));
        assert!(!contains_phrase("has stated", "as stated"));
        assert!(!contains_phrase("anything", ""));
    }

    #[test]
    fn token_spans_trim_punctuation() {
        let text = "(15 Oct, 2026).";
        let toks: Vec<&str> = trimmed_token_spans(text)
            .into_iter()
            .map(|(s, e)| &text[s..e])
            .collect();
        assert_eq!(toks, vec!["15", "Oct", "2026"]);
    }
}
