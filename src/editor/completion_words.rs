//! Buffer word completion scans a bounded prefix of the open documents.
//! Borrow words directly from the rope unless they straddle a chunk boundary.
use std::{collections::HashSet, ops::ControlFlow};

use ropey::{Rope, RopeSlice};

use crate::unicode_utils::is_keyword_char;

/// Preserve the first spelling and discovery order across open documents.
pub(super) fn find(
    buffers: impl Iterator<Item = Rope>,
    prefix: &str,
    limit: usize,
    mut remaining: usize,
) -> Vec<String> {
    let mut words = Vec::new();
    let mut seen = HashSet::new();
    let lower = prefix.to_lowercase();
    let Some(initial) = lower.chars().next() else {
        return words;
    };
    let length = prefix.chars().count();
    let ascii = prefix.is_ascii();
    if limit == 0 {
        return words;
    }

    let mut consider = |word: &str| {
        if word.len() <= length {
            return ControlFlow::Continue(());
        }
        let normalized = if ascii && word.is_ascii() {
            // Common lowercase identifiers are already stored verbatim.
            if !word[..length].eq_ignore_ascii_case(prefix) || seen.contains(word) {
                return ControlFlow::Continue(());
            }
            word.to_ascii_lowercase()
        } else {
            // Check the first scalar before allocating a lowercase copy of
            // a Unicode word. The complete comparison still uses str casing.
            if word.chars().next().and_then(|c| c.to_lowercase().next()) != Some(initial)
                || word.chars().count() <= length
            {
                return ControlFlow::Continue(());
            }
            let normalized = word.to_lowercase();
            if !normalized.starts_with(&lower) {
                return ControlFlow::Continue(());
            }
            normalized
        };
        if seen.insert(normalized) {
            words.push(word.to_owned());
            if words.len() == limit {
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    };

    for buffer in buffers {
        let count = buffer.len_chars().min(remaining);
        if visit_candidates(buffer.slice(..count), initial, &mut consider).is_break() {
            break;
        }
        remaining -= count;
        if remaining == 0 {
            break;
        }
    }
    words
}

fn visit_candidates(
    text: RopeSlice<'_>,
    first: char,
    mut visit: impl FnMut(&str) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let separator = |c: char| !is_keyword_char(c);
    let mut pending = String::new();
    for mut chunk in text.chunks() {
        if !pending.is_empty() {
            let Some((end, rest)) = chunk.split_once(separator) else {
                pending.push_str(chunk);
                continue;
            };
            pending.push_str(end);
            visit(&pending)?;
            pending.clear();
            chunk = rest;
        }

        let Some((body, tail)) = chunk.rsplit_once(separator) else {
            pending.push_str(chunk);
            continue;
        };
        pending.push_str(tail);

        // A Unicode word can start with a character such as K that folds
        // to ASCII. Only rule out complete words in an all-ASCII span.
        if first.is_ascii()
            && body.is_ascii()
            && !body.contains(first)
            && !body.contains(first.to_ascii_uppercase())
        {
            continue;
        }
        for word in body.split(separator) {
            if !word.is_empty() {
                visit(word)?;
            }
        }
    }
    if !pending.is_empty() {
        visit(&pending)?;
    }
    ControlFlow::Continue(())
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
