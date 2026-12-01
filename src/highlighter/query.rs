//! Tree-sitter query validation and edits for incremental re-parsing.

use tree_sitter::{InputEdit, Point, Query};

pub(crate) fn validate_indent_query(query: &Query) -> anyhow::Result<()> {
    for name in query.capture_names() {
        anyhow::ensure!(
            matches!(
                *name,
                "indent.begin"
                    | "indent.end"
                    | "indent.branch"
                    | "indent.ignore"
                    | "indent.zero"
                    | "indent.match"
                    | "indent.continuation"
            ),
            "unsupported indentation capture @{name}"
        );
    }
    for pattern in 0..query.pattern_count() {
        anyhow::ensure!(
            query.general_predicates(pattern).is_empty()
                && query.property_predicates(pattern).is_empty(),
            "unsupported indentation predicate in pattern {pattern}"
        );
        for property in query.property_settings(pattern) {
            anyhow::ensure!(
                property.capture_id.is_none()
                    && property.key.as_ref() == "indent.match"
                    && property
                        .value
                        .as_deref()
                        .is_some_and(|value| !value.is_empty()),
                "unsupported indentation property {}",
                property.key
            );
        }
    }
    Ok(())
}

fn point(source: &str, byte: usize) -> Point {
    let prefix = &source[..byte];
    Point::new(
        prefix.bytes().filter(|b| *b == b'\n').count(),
        prefix.rfind('\n').map_or(byte, |i| byte - i - 1),
    )
}

pub(crate) fn replacement_edit(old: &str, new: &str) -> InputEdit {
    let mut start = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let mut suffix = old[start..]
        .bytes()
        .rev()
        .zip(new[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    InputEdit {
        start_byte: start,
        old_end_byte: old_end,
        new_end_byte: new_end,
        start_position: point(old, start),
        old_end_position: point(old, old_end),
        new_end_position: point(new, new_end),
    }
}
