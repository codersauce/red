//! Collect completions in discovery order, preserving each word's first spelling.
use std::collections::HashSet;

use ropey::Rope;

use crate::unicode_utils::is_keyword_char;

pub(super) fn find(
    buffers: impl Iterator<Item = Rope>,
    prefix: &str,
    limit: usize,
    mut remaining: usize,
) -> Vec<String> {
    let mut words = Vec::new();
    if limit == 0 {
        return words;
    }
    let lower = prefix.to_lowercase();
    let Some(first) = lower.chars().next() else {
        return words;
    };
    let length = prefix.chars().count();
    let mut seen = HashSet::new();
    let mut new_match = |word: &str, ascii_span: bool| {
        if word.len() <= length {
            return false;
        }
        if ascii_span || word.is_ascii() {
            return word
                .get(..lower.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(&lower))
                && !seen.contains(word)
                && seen.insert(word.to_ascii_lowercase());
        }
        if word.chars().next().and_then(|c| c.to_lowercase().next()) != Some(first)
            || word.chars().nth(length).is_none()
        {
            return false;
        }
        let normalized = word.to_lowercase();
        normalized.starts_with(&lower) && seen.insert(normalized)
    };

    let separator = |c| !is_keyword_char(c);
    let mut carry = String::new();
    for buffer in buffers {
        let count = buffer.len_chars().min(remaining);
        // Scan through the last word boundary. Carry the unfinished word
        // into the next chunk and flush it with a final separator.
        for chunk in buffer.slice(..count).chunks().chain([" "]) {
            let Some((body, tail)) = chunk.rsplit_once(separator) else {
                carry.push_str(chunk);
                continue;
            };
            // Join only the boundary word. Borrow the rest from the rope.
            let (head, interior) = body.split_once(separator).unwrap_or((body, ""));
            carry.push_str(head);
            for span in [carry.as_str(), interior] {
                // Only skip ASCII spans. A non-ASCII initial like K can fold to k.
                let ascii = span.is_ascii();
                if ascii && !span.contains(first) && !span.contains(first.to_ascii_uppercase()) {
                    continue;
                }
                for word in span.split(separator).filter(|w| new_match(w, ascii)) {
                    words.push(word.to_owned());
                    if words.len() == limit {
                        return words;
                    }
                }
            }
            carry.clear();
            carry.push_str(tail);
        }
        remaining -= count;
        if remaining == 0 {
            break;
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_words_keep_their_spelling_and_order_across_rope_chunks() {
        let long = format!("Kelvin_{}終", "x".repeat(4_096));
        let source = Rope::from_str(&format!("ignored {long} KelvinKey kELVINkey \nKE_1"));
        assert!(source.chunks().count() > 2);
        let other = Rope::from_str("kelvinKey KE_second");
        assert_eq!(
            find([source, other].into_iter(), "ke", 4, 10_000),
            [long, "KelvinKey".into(), "KE_1".into(), "KE_second".into()]
        );
    }

    #[test]
    fn scan_budget_counts_scalars_and_stops_at_the_last_partial_word() {
        let buffers = ["界🙂 kelvin", "keypad keycap"].map(Rope::from_str);
        assert_eq!(find(buffers.into_iter(), "Ke", 10, 12), ["kelvin", "key"]);
    }

    #[test]
    fn limit_stops_before_reading_another_buffer() {
        let buffers = std::iter::once(Rope::from_str("ab abC ABC abcd"))
            .chain(std::iter::from_fn(|| panic!("word limit already reached")));
        assert_eq!(find(buffers, "ab", 2, 100), ["abC", "abcd"]);
    }
}
